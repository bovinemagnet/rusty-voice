//! Offline song melody analysis supporting both full mixes and isolated vocals
//! on a common 10 ms timeline (ANA-01, ANA-02, ANA-03, Section 5).

use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};

use rustfft::{FftPlanner, num_complex::Complex};
use rusty_voice_pitch::{YinConfig, YinDetector};
use rusty_voice_scoring::{
    ConfidenceClass, NoteEvent, PitchFrame, RangeSummary, compute_range_summary, hz_to_midi,
    midi_to_hz,
};
use serde::{Deserialize, Serialize};

use crate::segmentation::{SegmentationConfig, segment_contour_to_notes};
use crate::{SeparatedStems, SeparationError, SpectralCenterVocalSeparator, VocalSeparator};

/// Error returned by cancellable song analysis (Plan 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisError {
    Cancelled,
    Separation(SeparationError),
}

impl std::fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "song analysis cancelled"),
            Self::Separation(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for AnalysisError {}

/// Proposed 10 ms analysis hop (PRD Section 5).
pub const ANALYSIS_HOP_SEC: f64 = 0.010;
/// Samples in each analysis window of a full mix.
const MIX_WINDOW: usize = 4096;
/// How loud the sound must be, against the level it soon reaches, for a phrase to
/// have begun: a quarter, or 12 dB below.
const PHRASE_START_LEVEL: f32 = 0.25;
/// How far a sound may be from repeating itself, as a YIN threshold, and still be
/// two voices at once. Hiss and breath are further from it.
const TWO_VOICES_THRESHOLD: f32 = 0.65;
/// How strong the fundamental of one voice is at least, against its strongest
/// harmonic: a twentieth, or 26 dB below.
const FUNDAMENTAL_LEVEL: f32 = 0.05;
/// Analysis algorithm version used for cache invalidation.
pub const ANALYSIS_ALGORITHM_VERSION: &str = "melody-v3";

/// Input mode selected for offline song analysis (ANA-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum AnalysisInputMode {
    /// Standard commercial stereo/mono mix requiring vocal estimation & lead tracking.
    #[default]
    FullMix,
    /// Isolated vocal recording or teacher's guide track.
    IsolatedVocal,
}

/// Separator version of an analysis of an isolated vocal, which is not separated.
const NO_SEPARATOR: &str = "none-isolated";

/// Versions of the code that made an analysis (PRD Section 8).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AnalysisMethod {
    pub algorithm_version: String,
    pub separator_version: String,
}

impl AnalysisMethod {
    /// For a song analysed by this method: the mode to analyse it in again to bring it up
    /// to date with `current`, or `None` when it is up to date.
    #[must_use]
    pub fn redo_mode(&self, current: &Self) -> Option<AnalysisInputMode> {
        let same_algorithm = self.algorithm_version == current.algorithm_version;
        if self.separator_version == NO_SEPARATOR {
            (!same_algorithm).then_some(AnalysisInputMode::IsolatedVocal)
        } else {
            let up_to_date = same_algorithm && self.separator_version == current.separator_version;
            (!up_to_date).then_some(AnalysisInputMode::FullMix)
        }
    }
}

/// Overall quality state of an analysis result (ANA-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AnalysisQualityState {
    Usable,
    ProvisionalNeedsReview,
    InsufficientVocalEvidence,
}

/// Complete offline analysis output on a single common timeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisResult {
    pub sample_rate_hz: u32,
    pub duration_sec: f64,
    pub input_mode: AnalysisInputMode,
    pub algorithm_version: String,
    pub separator_version: String,
    /// Raw 10 ms pitch contour preserved separately from note events (ANA-03).
    pub contour: Vec<PitchFrame>,
    /// Per-frame ambiguity flags matching `contour.len()`.
    pub frame_ambiguous: Vec<bool>,
    /// Automatic simplified target note events.
    pub notes: Vec<NoteEvent>,
    /// Song-level range and confidence summary.
    pub range_summary: RangeSummary,
    /// High-level quality classification.
    pub quality_state: AnalysisQualityState,
    /// True if aligned vocal/accompaniment stems were generated.
    pub has_aligned_stems: bool,
}

impl AnalysisResult {
    #[must_use]
    pub fn made_by(&self) -> AnalysisMethod {
        AnalysisMethod {
            algorithm_version: self.algorithm_version.clone(),
            separator_version: self.separator_version.clone(),
        }
    }
}

/// Multi-candidate pitch peak for one frame.
#[derive(Debug, Clone, Copy)]
struct PitchCandidate {
    midi: f64,
    score: f32,
}

/// Offline song analyzer coordinating separation, multi-candidate F0 tracking,
/// ambiguity detection, and vibrato-aware note segmentation.
pub struct SongAnalyzer {
    separator: Box<dyn VocalSeparator>,
    segmentation: SegmentationConfig,
}

impl Default for SongAnalyzer {
    fn default() -> Self {
        Self::new(
            Box::new(SpectralCenterVocalSeparator),
            SegmentationConfig::default(),
        )
    }
}

impl SongAnalyzer {
    #[must_use]
    pub fn new(separator: Box<dyn VocalSeparator>, segmentation: SegmentationConfig) -> Self {
        Self {
            separator,
            segmentation,
        }
    }

    /// `algorithm_version` of the separation backend used in `FullMix` mode.
    #[must_use]
    pub fn separator_version(&self) -> &str {
        self.separator.algorithm_version()
    }

    /// How this analyser would analyse a full mix.
    #[must_use]
    pub fn method(&self) -> AnalysisMethod {
        AnalysisMethod {
            algorithm_version: ANALYSIS_ALGORITHM_VERSION.to_string(),
            separator_version: self.separator_version().to_string(),
        }
    }

    /// Analyses interleaved stereo PCM (`[L0, R0, ...]`) in either `FullMix` or `IsolatedVocal` mode.
    /// Returns both the `AnalysisResult` and optional aligned `SeparatedStems` (for `FullMix`).
    ///
    /// # Panics
    ///
    /// Panics on any separator error in `FullMix` mode (for example a model
    /// backend's inference, shape or non-finite output error, or an
    /// unsupported sample rate), and on an odd-length `stereo_interleaved` in
    /// either mode. Use [`Self::analyze_stereo_cancellable`] to receive these
    /// as errors.
    pub fn analyze_stereo<F>(
        &self,
        stereo_interleaved: &[f32],
        sample_rate_hz: u32,
        mode: AnalysisInputMode,
        on_progress: F,
    ) -> (AnalysisResult, Option<SeparatedStems>)
    where
        F: FnMut(f32),
    {
        let never = AtomicBool::new(false);
        self.analyze_stereo_cancellable(
            stereo_interleaved,
            sample_rate_hz,
            mode,
            &never,
            on_progress,
        )
        .expect("analysis failed on a separator error (any separator error, including an odd-length (invalid) interleaved stereo buffer)")
    }

    /// Cancellable variant of [`Self::analyze_stereo`] checking `cancel_flag`
    /// cooperatively at chunk boundaries inside separation and pitch tracking (Plan 3).
    ///
    /// # Errors
    ///
    /// Returns [`AnalysisError::Cancelled`] when `cancel_flag` is set, and
    /// [`AnalysisError::Separation`] with [`SeparationError::InvalidInput`]
    /// for an odd-length `stereo_interleaved`. In `FullMix` mode any other
    /// separator error is returned as [`AnalysisError::Separation`].
    pub fn analyze_stereo_cancellable<F>(
        &self,
        stereo_interleaved: &[f32],
        sample_rate_hz: u32,
        mode: AnalysisInputMode,
        cancel_flag: &AtomicBool,
        mut on_progress: F,
    ) -> Result<(AnalysisResult, Option<SeparatedStems>), AnalysisError>
    where
        F: FnMut(f32),
    {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(AnalysisError::Cancelled);
        }
        if !stereo_interleaved.len().is_multiple_of(2) {
            return Err(AnalysisError::Separation(SeparationError::InvalidInput(
                format!(
                    "interleaved stereo must have an even sample count, got {}",
                    stereo_interleaved.len()
                ),
            )));
        }
        let total_frames = stereo_interleaved.len() / 2;
        let duration_sec = if sample_rate_hz > 0 {
            total_frames as f64 / f64::from(sample_rate_hz)
        } else {
            0.0
        };

        on_progress(0.05);

        let (mono_target, stems_opt, sep_version) = match mode {
            AnalysisInputMode::IsolatedVocal => {
                let mut mono = Vec::with_capacity(total_frames);
                for i in 0..total_frames {
                    mono.push(0.5 * (stereo_interleaved[i * 2] + stereo_interleaved[i * 2 + 1]));
                }
                (mono, None, NO_SEPARATOR.to_string())
            }
            AnalysisInputMode::FullMix => {
                let stems = self
                    .separator
                    .separate_stereo(stereo_interleaved, sample_rate_hz, cancel_flag, &mut |p| {
                        on_progress(0.05 + 0.30 * p);
                    })
                    .map_err(|e| match e {
                        SeparationError::Cancelled => AnalysisError::Cancelled,
                        other => AnalysisError::Separation(other),
                    })?;
                let version = stems.algorithm_version.clone();
                let vocal = stems.vocal_mono.clone();
                (vocal, Some(stems), version)
            }
        };

        if cancel_flag.load(Ordering::Acquire) {
            return Err(AnalysisError::Cancelled);
        }
        on_progress(0.35);

        let (mut contour, mut frame_ambiguous) = match mode {
            AnalysisInputMode::IsolatedVocal => {
                self.track_isolated_contour(&mono_target, sample_rate_hz, cancel_flag, |p| {
                    on_progress(0.35 + 0.50 * p);
                })?
            }
            AnalysisInputMode::FullMix => {
                let center_dom = stems_opt
                    .as_ref()
                    .map(|s| (s.center_dominance_hop_frames.as_slice(), s.hop_size));
                self.track_mixed_contour(
                    &mono_target,
                    sample_rate_hz,
                    center_dom,
                    cancel_flag,
                    |p| {
                        on_progress(0.35 + 0.50 * p);
                    },
                )?
            }
        };

        if cancel_flag.load(Ordering::Acquire) {
            return Err(AnalysisError::Cancelled);
        }
        on_progress(0.90);
        drop_frames_before_phrases(
            &mut contour,
            &mut frame_ambiguous,
            &mono_target,
            self.segmentation.max_gap_bridge_sec,
        );
        let notes = segment_contour_to_notes(&contour, &frame_ambiguous, self.segmentation);
        let range_summary = compute_range_summary(&notes);
        let quality_state = classify_quality(&range_summary, &notes);
        on_progress(1.0);

        let has_aligned_stems = stems_opt.is_some();
        let result = AnalysisResult {
            sample_rate_hz,
            duration_sec,
            input_mode: mode,
            algorithm_version: ANALYSIS_ALGORITHM_VERSION.to_string(),
            separator_version: sep_version,
            contour,
            frame_ambiguous,
            notes,
            range_summary,
            quality_state,
            has_aligned_stems,
        };
        Ok((result, stems_opt))
    }

    /// Re-segments an existing `AnalysisResult` using updated segmentation parameters
    /// without repeating vocal separation (ANA-03).
    #[must_use]
    pub fn resegment(result: &AnalysisResult, config: SegmentationConfig) -> Vec<NoteEvent> {
        segment_contour_to_notes(&result.contour, &result.frame_ambiguous, config)
    }

    fn track_isolated_contour<F>(
        &self,
        mono: &[f32],
        sample_rate_hz: u32,
        cancel_flag: &AtomicBool,
        mut on_progress: F,
    ) -> Result<(Vec<PitchFrame>, Vec<bool>), AnalysisError>
    where
        F: FnMut(f32),
    {
        let hop = ((f64::from(sample_rate_hz) * ANALYSIS_HOP_SEC).round() as usize).max(64);
        let yin_cfg = YinConfig::for_sample_rate(sample_rate_hz);
        let win = yin_cfg.window_size;
        let mut detector = YinDetector::new(yin_cfg);
        let mut two_voices_detector = YinDetector::new(YinConfig {
            threshold: TWO_VOICES_THRESHOLD,
            ..yin_cfg
        });

        if mono.len() < win {
            return Ok((Vec::new(), Vec::new()));
        }

        let num_frames = (mono.len() - win) / hop + 1;
        let mut contour = Vec::with_capacity(num_frames);
        let mut ambiguous = Vec::with_capacity(num_frames);

        // Also run harmonic-polyphony check so isolated duets/harmonies can be flagged.
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(win);
        let window: Vec<f32> = (0..win)
            .map(|i| (0.5 * (1.0 - (2.0 * PI * i as f64 / win as f64).cos())) as f32)
            .collect();
        let mut fft_buf = vec![Complex::new(0.0_f32, 0.0); win];

        for idx in 0..num_frames {
            if idx.is_multiple_of(32) && cancel_flag.load(Ordering::Acquire) {
                return Err(AnalysisError::Cancelled);
            }
            let start = idx * hop;
            let slice = &mono[start..start + win];
            let est = detector.detect(slice);
            let center_frame = (start + win / 2) as i64;
            let time_sec = center_frame as f64 / f64::from(sample_rate_hz);

            // Check for strong competing non-harmonic pitch (duet/close harmony).
            let mut is_ambig = false;
            let mut freq_hz = est.freq_hz;
            let mut midi = est.midi;
            let mut conf = est.confidence;

            if est.rms >= yin_cfg.rms_gate {
                for k in 0..win {
                    fft_buf[k] = Complex::new(slice[k] * window[k], 0.0);
                }
                fft.process(&mut fft_buf);
                let cands = extract_harmonic_candidates(&fft_buf, sample_rate_hz, win);
                if cands.len() >= 2
                    && cands[1].score >= cands[0].score * 0.68
                    && match freq_hz {
                        Some(f0_hz) => !has_fundamental(&fft_buf, sample_rate_hz, f0_hz),
                        None => two_voices_detector.detect(slice).freq_hz.is_some(),
                    }
                {
                    // Two strong competing pitches (e.g. harmony / duet): mark ambiguous!
                    is_ambig = true;
                    if freq_hz.is_none() {
                        freq_hz = Some(midi_to_hz(cands[0].midi));
                        midi = Some(cands[0].midi);
                        conf = 0.45;
                    }
                }
            }

            contour.push(PitchFrame {
                time_sec,
                frame_index: center_frame,
                sample_rate_hz,
                freq_hz,
                midi,
                voicing: if freq_hz.is_some() { conf } else { 0.0 },
                confidence: conf,
                clipped: est.clipped,
            });
            ambiguous.push(is_ambig);

            if idx % 200 == 0 {
                on_progress(idx as f32 / num_frames.max(1) as f32);
            }
        }
        on_progress(1.0);
        Ok((contour, ambiguous))
    }

    fn track_mixed_contour<F>(
        &self,
        vocal_mono: &[f32],
        sample_rate_hz: u32,
        center_dom: Option<(&[f32], usize)>,
        cancel_flag: &AtomicBool,
        mut on_progress: F,
    ) -> Result<(Vec<PitchFrame>, Vec<bool>), AnalysisError>
    where
        F: FnMut(f32),
    {
        let hop = ((f64::from(sample_rate_hz) * ANALYSIS_HOP_SEC).round() as usize).max(64);
        let win = MIX_WINDOW;
        if vocal_mono.len() < win {
            return Ok((Vec::new(), Vec::new()));
        }

        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(win);
        let window: Vec<f32> = (0..win)
            .map(|i| (0.5 * (1.0 - (2.0 * PI * i as f64 / win as f64).cos())) as f32)
            .collect();
        let mut fft_buf = vec![Complex::new(0.0_f32, 0.0); win];

        let yin_cfg = YinConfig::for_sample_rate(sample_rate_hz);
        let mut yin = YinDetector::new(yin_cfg);

        let num_frames = (vocal_mono.len() - win) / hop + 1;
        let mut frame_candidates: Vec<Vec<PitchCandidate>> = Vec::with_capacity(num_frames);
        let mut frame_meta: Vec<(f64, i64, f32, bool, bool)> = Vec::with_capacity(num_frames);

        for idx in 0..num_frames {
            if idx.is_multiple_of(32) && cancel_flag.load(Ordering::Acquire) {
                return Err(AnalysisError::Cancelled);
            }
            let start = idx * hop;
            let slice = &vocal_mono[start..start + win];
            let center_frame = (start + win / 2) as i64;
            let time_sec = center_frame as f64 / f64::from(sample_rate_hz);

            let mut sum_sq = 0.0_f64;
            let mut peak = 0.0_f32;
            for &s in slice {
                sum_sq += f64::from(s) * f64::from(s);
                peak = peak.max(s.abs());
            }
            let rms = (sum_sq / win as f64).sqrt() as f32;
            let clipped = peak >= 0.995;

            // Check stereo center dominance at this frame (panned guitar solos have low center dominance).
            let dom = center_dom.map_or(1.0_f32, |(arr, sep_hop)| {
                let dom_idx =
                    (center_frame as usize / sep_hop.max(1)).min(arr.len().saturating_sub(1));
                arr.get(dom_idx).copied().unwrap_or(1.0)
            });

            if rms < 0.012 || dom < 0.35 {
                frame_candidates.push(Vec::new());
                frame_meta.push((time_sec, center_frame, 0.0, false, clipped));
                continue;
            }

            for k in 0..win {
                fft_buf[k] = Complex::new(slice[k] * window[k], 0.0);
            }
            fft.process(&mut fft_buf);

            let mut cands = extract_harmonic_candidates(&fft_buf, sample_rate_hz, win);

            // Cross-check with YIN on the centre of the window to reinforce true F0 over harmonics.
            let yin_offset = (win - yin_cfg.window_size) / 2;
            let yin_est = yin.detect(&slice[yin_offset..yin_offset + yin_cfg.window_size]);
            if let Some(ym) = yin_est.midi {
                let mut boosted = false;
                for c in &mut cands {
                    if (c.midi - ym).abs() < 0.6 {
                        c.score *= 1.35;
                        boosted = true;
                    }
                }
                if !boosted && yin_est.confidence > 0.75 {
                    cands.push(PitchCandidate {
                        midi: ym,
                        score: yin_est.confidence * 0.85,
                    });
                }
                cands.sort_by(|a, b| b.score.total_cmp(&a.score));
            }

            // Filter centered non-vocal instrumental profiles (e.g. pure-sine synth/organ
            // lacking vocal overtones, or ultra-bright sawtooth/distorted guitar leads
            // whose upper harmonics H5..H10 violate vocal formant rolloff) (Plan 3).
            if let Some(top) = cands.first()
                && !passes_vocal_harmonic_profile(
                    &fft_buf,
                    sample_rate_hz,
                    win,
                    midi_to_hz(top.midi),
                )
            {
                frame_candidates.push(Vec::new());
                frame_meta.push((time_sec, center_frame, 0.0, false, clipped));
                continue;
            }

            // Detect close harmony / overlapping vocals: two strong non-octave candidates.
            let is_ambig = cands.len() >= 2
                && cands[1].score >= cands[0].score * 0.65
                && (cands[0].midi - cands[1].midi).abs() > 1.2
                && ((cands[0].midi - cands[1].midi).abs() - 12.0).abs() > 1.0;

            let vocal_strength = (dom * (rms / 0.08).clamp(0.0, 1.0)).clamp(0.0, 1.0);
            frame_candidates.push(cands);
            frame_meta.push((time_sec, center_frame, vocal_strength, is_ambig, clipped));

            if idx % 200 == 0 {
                on_progress(idx as f32 / num_frames.max(1) as f32 * 0.8);
            }
        }

        // Viterbi continuity decoding across frames to select a smooth lead melody
        // rather than jumping to transient loudest peaks (Section 5).
        let chosen = viterbi_lead_track(&frame_candidates);

        let mut contour = Vec::with_capacity(num_frames);
        let mut ambiguous = Vec::with_capacity(num_frames);

        for idx in 0..num_frames {
            let (time_sec, center_frame, strength, is_ambig, clipped) = frame_meta[idx];
            if let Some((midi, score)) = chosen[idx] {
                let conf = (score * strength).clamp(0.0, 1.0);
                contour.push(PitchFrame {
                    time_sec,
                    frame_index: center_frame,
                    sample_rate_hz,
                    freq_hz: Some(midi_to_hz(midi)),
                    midi: Some(midi),
                    voicing: conf,
                    confidence: if is_ambig { conf.min(0.45) } else { conf },
                    clipped,
                });
                ambiguous.push(is_ambig);
            } else {
                contour.push(PitchFrame {
                    time_sec,
                    frame_index: center_frame,
                    sample_rate_hz,
                    freq_hz: None,
                    midi: None,
                    voicing: 0.0,
                    confidence: 0.0,
                    clipped,
                });
                ambiguous.push(false);
            }
        }
        on_progress(1.0);
        Ok((contour, ambiguous))
    }
}

/// Clears the pitch of frames before the sound of a phrase has reached their centre.
///
/// A window is long, and after a quiet rest its pitch is found as soon as the phrase
/// fills a small part of it. That put the start of the phrase up to half a window
/// early. Only frames after a rest too long to bridge are looked at, so no note is
/// split, and a phrase over a backing as loud as itself is left as it was found.
fn drop_frames_before_phrases(
    contour: &mut [PitchFrame],
    ambiguous: &mut [bool],
    mono: &[f32],
    max_gap_bridge_sec: f64,
) {
    let [first, second, ..] = contour else {
        return;
    };
    let hop = (second.frame_index - first.frame_index) as usize;
    let hop_sec = second.time_sec - first.time_sec;
    let longest_bridge = (max_gap_bridge_sec / hop_sec).round() as usize;
    // Level of the hop of sound that ends at a sample.
    let level = |end: usize| {
        let end = end.min(mono.len());
        let hop_samples = &mono[end.saturating_sub(hop)..end];
        (hop_samples.iter().map(|s| s * s).sum::<f32>() / hop as f32).sqrt()
    };

    let mut rest = usize::MAX;
    let mut idx = 0;
    while idx < contour.len() {
        if contour[idx].midi.is_none() {
            rest = rest.saturating_add(1);
            idx += 1;
            continue;
        }
        if rest > longest_bridge {
            // At most half a window, as the first one held some of the phrase.
            let last = (idx + (MIX_WINDOW / 2).div_ceil(hop)).min(contour.len());
            while idx < last && contour[idx].midi.is_some() {
                let centre = contour[idx].frame_index as usize;
                let reached = (centre..centre + MIX_WINDOW)
                    .step_by(hop)
                    .map(level)
                    .fold(0.0, f32::max);
                if level(centre) >= PHRASE_START_LEVEL * reached {
                    break;
                }
                contour[idx].freq_hz = None;
                contour[idx].midi = None;
                contour[idx].voicing = 0.0;
                contour[idx].confidence = 0.0;
                ambiguous[idx] = false;
                idx += 1;
            }
            // A blip dropped whole is still part of the rest.
            if contour.get(idx).is_none_or(|frame| frame.midi.is_none()) {
                continue;
            }
        }
        rest = 0;
        idx += 1;
    }
}

/// Whether a sound that repeats at `f0_hz` has a tone of that pitch, as one voice has.
///
/// Two voices in harmony repeat together at a lower pitch, which neither sings.
fn has_fundamental(spectrum: &[Complex<f32>], sample_rate_hz: u32, f0_hz: f64) -> bool {
    let bin_hz = f64::from(sample_rate_hz) / spectrum.len() as f64;
    // Only the nearest bin: at 60 Hz the next harmonic reaches the one after it.
    let level = |harmonic: u32| {
        let bin = (f0_hz * f64::from(harmonic) / bin_hz).round() as usize;
        spectrum[bin.min(spectrum.len() / 2)].norm()
    };
    let strongest = (1..=10).map(level).fold(0.0, f32::max);
    level(1) >= FUNDAMENTAL_LEVEL * strongest
}

/// Checks whether a candidate fundamental frequency's harmonic energy distribution
/// matches a plausible vocal tract envelope rather than a pure sine tone (no overtones)
/// or an excessively bright centered instrumental/synth buzz (heavy H5..H10 energy).
fn passes_vocal_harmonic_profile(
    spectrum: &[Complex<f32>],
    sample_rate_hz: u32,
    fft_size: usize,
    f0_hz: f64,
) -> bool {
    let half = fft_size / 2;
    let bin_hz = f64::from(sample_rate_hz) / fft_size as f64;
    let peak_energy = |freq: f64| -> f64 {
        let bin = (freq / bin_hz).round() as usize;
        if bin == 0 || bin >= half {
            return 0.0;
        }
        let e0 = f64::from(spectrum[bin - 1].norm_sqr());
        let e1 = f64::from(spectrum[bin].norm_sqr());
        let e2 = f64::from(spectrum[(bin + 1).min(half)].norm_sqr());
        e0.max(e1).max(e2)
    };

    let h1 = peak_energy(f0_hz);
    let h2_h4: f64 = (2..=4).map(|h| peak_energy(f0_hz * h as f64)).sum();
    let h5_h10: f64 = (5..=10).map(|h| peak_energy(f0_hz * h as f64)).sum();
    let low_body = h1 + h2_h4;
    if low_body <= 1e-12 {
        return false;
    }
    // Reject pure-sine / flute-like non-vocal tones with negligible overtones.
    if h2_h4 < 0.015 * h1 {
        return false;
    }
    // Reject harsh centered synth/sawtooth/distorted guitar leads dominated by upper buzz.
    if h5_h10 > 0.45 * low_body {
        return false;
    }
    true
}

/// Evaluates harmonic summation salience across MIDI 38 (D2 ~73 Hz) to MIDI 86 (D6 ~1175 Hz)
/// at 0.25-semitone resolution and returns up to 4 non-harmonic local maxima.
fn extract_harmonic_candidates(
    spectrum: &[Complex<f32>],
    sample_rate_hz: u32,
    fft_size: usize,
) -> Vec<PitchCandidate> {
    let half = fft_size / 2;
    let bin_hz = f64::from(sample_rate_hz) / fft_size as f64;
    let mut mags = vec![0.0_f32; half + 1];
    let mut max_mag = 1e-9_f32;
    let mut total_energy = 0.0_f64;

    for k in 1..=half {
        let m = spectrum[k].norm();
        mags[k] = m;
        if m > max_mag {
            max_mag = m;
        }
        total_energy += f64::from(m) * f64::from(m);
    }
    if total_energy <= 1e-9 {
        return Vec::new();
    }

    // Harmonic weights favoring rich vocal fundamentals (H1..H5).
    const H_WEIGHTS: [f32; 5] = [1.0, 0.80, 0.55, 0.35, 0.20];
    let num_steps = (86 - 38) * 4 + 1;
    let mut salience = vec![0.0_f32; num_steps];

    for (step, slot) in salience.iter_mut().enumerate().take(num_steps) {
        let midi = 38.0 + step as f64 * 0.25;
        let f0 = midi_to_hz(midi);
        let mut acc = 0.0_f32;
        let mut h_present = 0usize;
        for (h_idx, &w) in H_WEIGHTS.iter().enumerate() {
            let fh = f0 * (h_idx + 1) as f64;
            let bin = (fh / bin_hz).round() as usize;
            if bin >= half {
                break;
            }
            // Local 3-bin peak around expected harmonic bin.
            let local = mags[bin.saturating_sub(1)]
                .max(mags[bin])
                .max(mags[(bin + 1).min(half)]);
            let norm_local = local / max_mag;
            if norm_local > 0.12 {
                h_present += 1;
            }
            acc += w * norm_local;
        }
        // Require fundamental or at least two harmonics to avoid noise spikes.
        if h_present >= 1 {
            *slot = acc / 2.90;
        }
    }

    // Pick local maxima separated by at least 1.0 semitone (4 steps).
    let mut peaks: Vec<PitchCandidate> = Vec::new();
    for step in 1..num_steps - 1 {
        let s = salience[step];
        if s > 0.28 && s >= salience[step - 1] && s >= salience[step + 1] {
            // Refine using quadratic interpolation.
            let denom = salience[step - 1] - 2.0 * s + salience[step + 1];
            let delta = if denom.abs() > 1e-9 {
                (0.5 * (salience[step - 1] - salience[step + 1]) / denom).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            let midi = 38.0 + (step as f64 + f64::from(delta)) * 0.25;
            peaks.push(PitchCandidate { midi, score: s });
        }
    }

    peaks.sort_by(|a, b| b.score.total_cmp(&a.score));

    // Suppress octave-above / sub-harmonic echoes of a stronger peak and keep distinct pitches.
    let mut selected: Vec<PitchCandidate> = Vec::new();
    for cand in peaks {
        let is_duplicate_or_harmonic = selected.iter().any(|existing| {
            let diff = (cand.midi - existing.midi).abs();
            diff < 1.1 || (diff - 12.0).abs() < 0.7 || (diff - 19.0).abs() < 0.6
        });
        if !is_duplicate_or_harmonic {
            selected.push(cand);
            if selected.len() >= 4 {
                break;
            }
        }
    }
    selected
}

/// Viterbi dynamic programming tracker preferring continuous lead lines over jumps.
fn viterbi_lead_track(frames: &[Vec<PitchCandidate>]) -> Vec<Option<(f64, f32)>> {
    let n = frames.len();
    let mut out = vec![None; n];
    if n == 0 {
        return out;
    }

    // State 0 = unvoiced; States 1..=K = candidate[k-1]
    let mut prev_scores: Vec<f32> = vec![0.0];
    let mut prev_midis: Vec<Option<f64>> = vec![None];
    let mut backpointers: Vec<Vec<usize>> = Vec::with_capacity(n);

    for cands in frames {
        let cur_states = 1 + cands.len();
        let mut cur_scores = vec![f32::NEG_INFINITY; cur_states];
        let mut cur_midis = vec![None; cur_states];
        let mut bp = vec![0usize; cur_states];

        // State 0: unvoiced
        let unvoiced_emit = 0.22_f32;
        for (p_idx, &ps) in prev_scores.iter().enumerate() {
            let trans = if p_idx == 0 { 0.0 } else { -0.18 };
            let total = ps + trans + unvoiced_emit;
            if total > cur_scores[0] {
                cur_scores[0] = total;
                bp[0] = p_idx;
            }
        }

        // Voiced states
        for (c_idx, cand) in cands.iter().enumerate() {
            let st = c_idx + 1;
            cur_midis[st] = Some(cand.midi);
            let emit = cand.score;
            for (p_idx, &ps) in prev_scores.iter().enumerate() {
                let trans = match prev_midis[p_idx] {
                    None => -0.12, // voicing onset penalty
                    Some(pm) => {
                        let jump = (cand.midi - pm).abs() as f32;
                        if jump <= 1.5 {
                            0.12 - 0.03 * jump
                        } else if jump <= 7.0 {
                            -0.06 * jump
                        } else {
                            -0.65 - 0.04 * jump
                        }
                    }
                };
                let total = ps + trans + emit;
                if total > cur_scores[st] {
                    cur_scores[st] = total;
                    bp[st] = p_idx;
                }
            }
        }

        backpointers.push(bp);
        prev_scores = cur_scores;
        prev_midis = cur_midis;
    }

    // Backtrack from highest-scoring final state.
    let mut best_state = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (st, &val) in prev_scores.iter().enumerate() {
        if val > best_val {
            best_val = val;
            best_state = st;
        }
    }

    for t in (0..n).rev() {
        if best_state > 0 {
            let cand = frames[t][best_state - 1];
            out[t] = Some((cand.midi, cand.score));
        }
        best_state = backpointers[t][best_state];
    }

    // Recompute exact hz_to_midi sanity bound
    for item in &mut out {
        if let Some((m, _)) = item
            && hz_to_midi(midi_to_hz(*m)).is_none()
        {
            *item = None;
        }
    }
    out
}

fn classify_quality(summary: &RangeSummary, notes: &[NoteEvent]) -> AnalysisQualityState {
    let reliable = summary.reliable_duration_sec;
    let uncertain = summary.uncertain_duration_sec;
    if reliable < 1.0
        && notes
            .iter()
            .all(|n| n.confidence == ConfidenceClass::InsufficientEvidence)
    {
        AnalysisQualityState::InsufficientVocalEvidence
    } else if reliable < 5.0 || uncertain > reliable {
        AnalysisQualityState::ProvisionalNeedsReview
    } else {
        AnalysisQualityState::Usable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_voice_sample(freq_hz: f64, t: f64) -> f32 {
        let w = 2.0 * PI * freq_hz * t;
        (0.55 * w.sin() + 0.28 * (2.0 * w).sin() + 0.12 * (3.0 * w).sin() + 0.05 * (4.0 * w).sin())
            as f32
    }

    /// A phrase after a rest starts when the voice does, not when a long analysis
    /// window first reaches it. Hiss fills the rests.
    #[test]
    fn a_phrase_after_a_rest_does_not_start_before_the_voice() {
        for (mode, sr, hiss_level) in [
            (AnalysisInputMode::FullMix, 44_100_u32, 0.04),
            (AnalysisInputMode::FullMix, 48_000, 0.02),
            (AnalysisInputMode::IsolatedVocal, 48_000, 0.002),
            (AnalysisInputMode::IsolatedVocal, 44_100, 0.05),
            (AnalysisInputMode::IsolatedVocal, 48_000, 0.05),
        ] {
            for freq_hz in [220.0, 440.0, 880.0] {
                for at in [1.5, 1.503, 1.506] {
                    let mut noise = 7_u32;
                    let stereo: Vec<f32> = (0..3 * sr)
                        .flat_map(|i| {
                            let t = f64::from(i) / f64::from(sr);
                            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            let hiss = (noise >> 16) as f32 / 65_536.0 - 0.5;
                            let voice = if (at..at + 1.0).contains(&t) {
                                synth_voice_sample(freq_hz, t - at) * 0.4
                            } else {
                                0.0
                            };
                            [voice + hiss_level * hiss; 2]
                        })
                        .collect();
                    let (result, _) =
                        SongAnalyzer::default().analyze_stereo(&stereo, sr, mode, |_| {});
                    let note = result
                        .notes
                        .iter()
                        .find(|n| n.duration_sec() > 0.5)
                        .expect("the phrase is found");
                    let off_ms = (note.start_sec - at) * 1_000.0;
                    assert!(
                        (-8.0..=12.0).contains(&off_ms),
                        "{mode:?} at {sr}, {freq_hz} Hz at {at} s: starts {off_ms:+.1} ms from the voice"
                    );
                }
            }
        }
    }

    /// Hiss is heard, but is not sung: a rest in an isolated vocal stays a rest.
    #[test]
    fn hiss_in_an_isolated_vocal_is_not_given_a_pitch() {
        for sr in [44_100_u32, 48_000] {
            for level in [0.02, 0.05, 0.2] {
                let mut noise = 7_u32;
                let stereo: Vec<f32> = (0..3 * sr)
                    .flat_map(|_| {
                        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        [level * ((noise >> 16) as f32 / 65_536.0 - 0.5); 2]
                    })
                    .collect();
                let (result, _) = SongAnalyzer::default().analyze_stereo(
                    &stereo,
                    sr,
                    AnalysisInputMode::IsolatedVocal,
                    |_| {},
                );
                let pitched = result.contour.iter().filter(|f| f.midi.is_some()).count();
                assert_eq!(pitched, 0, "hiss at {level}, {sr} Hz");
                assert!(!result.frame_ambiguous.contains(&true), "{level}, {sr} Hz");
            }
        }
    }

    /// Frames left with a pitch, of 60 that are 10 ms apart. Each has a pitch unless
    /// it is in a `rest`, and the sound is at `level` of the time in ms.
    fn frames_kept(rest: impl Fn(usize) -> bool, level: impl Fn(usize) -> f32) -> Vec<usize> {
        let hop = 480;
        let mono: Vec<f32> = (0..70 * hop).map(|i| level(i / 48)).collect();
        let mut contour: Vec<PitchFrame> = (0..60)
            .map(|i| PitchFrame {
                time_sec: i as f64 * 0.01,
                frame_index: (i * hop) as i64,
                sample_rate_hz: 48_000,
                freq_hz: (!rest(i)).then_some(220.0),
                midi: (!rest(i)).then_some(57.0),
                voicing: 0.9,
                confidence: 0.9,
                clipped: false,
            })
            .collect();
        let mut ambiguous = vec![true; 60];
        drop_frames_before_phrases(&mut contour, &mut ambiguous, &mono, 0.045);
        let kept: Vec<usize> = (0..60).filter(|&i| contour[i].midi.is_some()).collect();
        for &i in &kept {
            assert!(ambiguous[i], "frame {i} keeps its mark");
        }
        kept
    }

    #[test]
    fn only_quiet_frames_at_the_start_of_a_phrase_are_dropped() {
        // A phrase after a rest: pitched from 200 ms, but heard from 230 ms.
        let heard_at = |ms: usize, quiet: f32| move |t: usize| if t < ms { quiet } else { 0.4 };
        assert_eq!(frames_kept(|i| i < 20, heard_at(230, 0.0))[0], 24);
        // The song may begin with one: at most half a window is dropped.
        assert_eq!(frames_kept(|_| false, heard_at(70, 0.0))[0], 5);
        // A backing within 12 dB of the phrase does not say when it starts.
        assert_eq!(frames_kept(|i| i < 20, heard_at(230, 0.15))[0], 20);
        assert_eq!(frames_kept(|i| i < 20, heard_at(230, 0.05))[0], 24);
        // A gap short enough to bridge is inside a note, and is not made longer.
        let bridged = frames_kept(|i| (20..24).contains(&i), heard_at(270, 0.0));
        assert!(bridged.contains(&24), "{bridged:?}");
        // A blip that is dropped is part of the rest before the phrase.
        let blip = frames_kept(|i| i < 20 || i == 22 || i == 23, heard_at(270, 0.0));
        assert_eq!(blip[0], 28);
        // A phrase that swells slowly keeps its soft start.
        let swell = frames_kept(|i| i < 20, |t| t.saturating_sub(190) as f32 * 0.001);
        assert!(swell[0] <= 24, "{swell:?}");
    }

    #[test]
    fn instrumental_intro_creates_no_scored_targets_and_panned_solo_creates_rest() {
        // PRD ANA-02 & Section 9:
        // "A long guitar solo between verses creates a rest."
        // "Instrumental introductions create no scored targets in the release fixtures."
        let sr = 48_000_u32;
        let total_sec = 6.0;
        let frames = (total_sec * f64::from(sr)) as usize;
        let mut stereo = vec![0.0_f32; frames * 2];

        for i in 0..frames {
            let t = i as f64 / f64::from(sr);
            // 0.0..1.5s: panned instrumental intro (guitar left + right stereo spread)
            // 1.5..3.0s: centered lead vocal A3 (220 Hz)
            // 3.0..4.5s: panned guitar solo (rest in vocals)
            // 4.5..6.0s: centered lead vocal C4 (261.63 Hz)
            if t < 1.5 || (3.0..4.5).contains(&t) {
                let g_l = synth_voice_sample(330.0, t) * 0.35;
                let g_r = synth_voice_sample(495.0, t) * 0.35;
                stereo[i * 2] = g_l;
                stereo[i * 2 + 1] = g_r;
            } else if t < 3.0 {
                let v = synth_voice_sample(220.0, t) * 0.45;
                stereo[i * 2] = v;
                stereo[i * 2 + 1] = v;
            } else {
                let v = synth_voice_sample(261.6256, t) * 0.45;
                stereo[i * 2] = v;
                stereo[i * 2 + 1] = v;
            }
        }

        let analyzer = SongAnalyzer::default();
        let (result, stems) =
            analyzer.analyze_stereo(&stereo, sr, AnalysisInputMode::FullMix, |_| {});
        assert!(stems.is_some());

        // No reliable targets during intro (0..1.4s) or guitar solo (3.1..4.4s).
        for n in &result.notes {
            if n.is_eligible() {
                assert!(
                    n.end_sec <= 1.55 || n.start_sec >= 1.4,
                    "unexpected note during intro: {n:?}"
                );
                assert!(
                    !(n.start_sec >= 3.1 && n.end_sec <= 4.4),
                    "unexpected note during guitar solo: {n:?}"
                );
            }
        }

        // Verse 1 (~A3 = 57) and Verse 2 (~C4 = 60) should be detected accurately.
        let v1 = result
            .notes
            .iter()
            .find(|n| n.start_sec >= 1.3 && n.end_sec <= 3.2);
        let v2 = result
            .notes
            .iter()
            .find(|n| n.start_sec >= 4.3 && n.end_sec <= 6.1);
        assert!(
            v1.is_some(),
            "expected verse 1 A3 note, got {:?}",
            result.notes
        );
        assert!(
            v2.is_some(),
            "expected verse 2 C4 note, got {:?}",
            result.notes
        );
        assert!((v1.unwrap().midi_center - 57.0).abs() < 0.5);
        assert!((v2.unwrap().midi_center - 60.0).abs() < 0.5);
    }

    /// Notes found in a short isolated recording of a sound, with and without hiss.
    fn notes_sung(sr: u32, sound: impl Fn(f64) -> f32) -> [Vec<NoteEvent>; 2] {
        [0.0, 0.05].map(|hiss_level| {
            let mut noise = 7_u32;
            let stereo: Vec<f32> = (0..3 * sr / 5)
                .flat_map(|i| {
                    noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let hiss = (noise >> 16) as f32 / 65_536.0 - 0.5;
                    [0.4 * sound(f64::from(i) / f64::from(sr)) + hiss_level * hiss; 2]
                })
                .collect();
            let mode = AnalysisInputMode::IsolatedVocal;
            let (result, _) = SongAnalyzer::default().analyze_stereo(&stereo, sr, mode, |_| {});
            result.notes
        })
    }

    /// Harmonics of one low voice can look like a second voice. They are not one.
    #[test]
    fn a_single_voice_is_reliable_however_low_it_is() {
        for sr in [44_100_u32, 48_000] {
            for hz in [87.3, 110.0, 147.0, 196.0, 262.0, 330.0] {
                // As loud as its overtones, and 15 dB below the strongest of them.
                for cut in [0.0, 0.5] {
                    let found = notes_sung(sr, |t| {
                        synth_voice_sample(hz, t) - (cut * (2.0 * PI * hz * t).sin()) as f32
                    });
                    for notes in found {
                        assert!(
                            notes.len() == 1 && notes[0].confidence == ConfidenceClass::Reliable,
                            "{hz} Hz at {sr}, fundamental cut by {cut}: {notes:?}"
                        );
                    }
                }
            }
        }
    }

    /// Two voices often repeat together at a pitch that neither of them sings.
    #[test]
    fn two_voices_are_ambiguous_at_every_interval() {
        for sr in [44_100_u32, 48_000] {
            for hz in [110.0, 196.0, 262.0, 440.0] {
                for semitones in [3.0, 4.0, 5.0, 7.0, 8.0, 9.0] {
                    let upper_hz = hz * 2.0_f64.powf(semitones / 12.0);
                    let found = notes_sung(sr, |t| {
                        0.5 * (synth_voice_sample(hz, t) + synth_voice_sample(upper_hz, t))
                    });
                    for notes in found {
                        let unsure = |n: &NoteEvent| n.confidence == ConfidenceClass::Ambiguous;
                        assert!(
                            !notes.is_empty() && notes.iter().all(unsure),
                            "{hz} Hz and {semitones} semitones up at {sr}: {notes:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn close_harmony_is_flagged_ambiguous() {
        // PRD Section 9: "A close harmony can be marked uncertain and corrected without altering the source file."
        let sr = 48_000_u32;
        let frames = sr as usize * 2;
        let mut stereo = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let t = i as f64 / f64::from(sr);
            // Equal-level A3 (220 Hz) + C#4 (277.18 Hz) close major third duet
            let mix = (synth_voice_sample(220.0, t) + synth_voice_sample(277.18, t)) * 0.25;
            stereo[i * 2] = mix;
            stereo[i * 2 + 1] = mix;
        }
        let analyzer = SongAnalyzer::default();
        let (result, _) =
            analyzer.analyze_stereo(&stereo, sr, AnalysisInputMode::IsolatedVocal, |_| {});
        assert!(
            result
                .notes
                .iter()
                .any(|n| n.confidence == ConfidenceClass::Ambiguous),
            "expected ambiguous harmony note, got {:?}",
            result.notes
        );
    }

    #[test]
    fn centered_instrumental_solo_produces_no_accepted_singing_targets() {
        // Plan 3 Slice 1 challenge case: centered pure-sine lead (0..2s) and
        // centered bright sawtooth/distorted guitar lead (2..4s) must NOT produce
        // accepted reliable singing targets!
        let sr = 48_000_u32;
        let frames = sr as usize * 4;
        let mut stereo = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let t = i as f64 / f64::from(sr);
            let sample = if t < 2.0 {
                // Centered pure sine solo at 330 Hz
                (2.0 * PI * 330.0 * t).sin() as f32 * 0.45
            } else {
                // Centered bright sawtooth-like instrumental solo (strong upper harmonics H5..H10)
                let mut acc = 0.0_f64;
                for h in 1..=10 {
                    let amp = if h >= 5 { 0.45 } else { 0.35 };
                    acc += amp * (2.0 * PI * 261.63 * h as f64 * t).sin();
                }
                (acc * 0.10) as f32
            };
            stereo[i * 2] = sample;
            stereo[i * 2 + 1] = sample;
        }
        let analyzer = SongAnalyzer::default();
        let (result, _) = analyzer.analyze_stereo(&stereo, sr, AnalysisInputMode::FullMix, |_| {});
        let accepted_count = result.notes.iter().filter(|n| n.is_eligible()).count();
        assert_eq!(
            accepted_count, 0,
            "centered instrumental solo must produce no accepted singing targets, got {:?}",
            result.notes
        );
    }

    #[test]
    fn cooperative_cancellation_aborts_analysis_cleanly() {
        let sr = 48_000_u32;
        let stereo = vec![0.2_f32; sr as usize * 2 * 2];
        let cancel = AtomicBool::new(true);
        let analyzer = SongAnalyzer::default();
        let err = analyzer
            .analyze_stereo_cancellable(&stereo, sr, AnalysisInputMode::FullMix, &cancel, |_| {})
            .unwrap_err();
        assert_eq!(err, AnalysisError::Cancelled);
    }

    struct MixAsVocalSeparator;

    impl VocalSeparator for MixAsVocalSeparator {
        fn algorithm_version(&self) -> &str {
            "stub-mix-as-vocal"
        }

        fn separate_stereo(
            &self,
            stereo_interleaved: &[f32],
            sample_rate_hz: u32,
            _cancel_flag: &AtomicBool,
            on_progress: &mut dyn FnMut(f32),
        ) -> Result<SeparatedStems, SeparationError> {
            on_progress(1.0);
            Ok(SeparatedStems {
                sample_rate_hz,
                vocal_mono: stereo_interleaved
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|[l, r]| 0.5 * (l + r))
                    .collect(),
                accompaniment_stereo: vec![0.0; stereo_interleaved.len()],
                center_dominance_hop_frames: Vec::new(),
                hop_size: 512,
                algorithm_version: "stub-mix-as-vocal".to_string(),
            })
        }
    }

    #[test]
    fn full_mix_with_empty_center_dominance_still_tracks() {
        let sr = 48_000_u32;
        let frames = sr as usize * 2;
        let mut stereo = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let t = i as f64 / f64::from(sr);
            let v = synth_voice_sample(220.0, t) * 0.45;
            stereo[i * 2] = v;
            stereo[i * 2 + 1] = v;
        }
        let analyzer =
            SongAnalyzer::new(Box::new(MixAsVocalSeparator), SegmentationConfig::default());
        let (result, stems) =
            analyzer.analyze_stereo(&stereo, sr, AnalysisInputMode::FullMix, |_| {});
        assert!(stems.is_some());
        assert!(
            result.contour.iter().any(|f| f.freq_hz.is_some()),
            "sung 220 Hz tone must still produce voiced frames"
        );
    }

    #[test]
    fn odd_length_input_is_invalid_in_both_modes() {
        let never = AtomicBool::new(false);
        let odd = vec![0.1_f32; 3];
        for mode in [AnalysisInputMode::FullMix, AnalysisInputMode::IsolatedVocal] {
            let result = SongAnalyzer::default().analyze_stereo_cancellable(
                &odd,
                48_000,
                mode,
                &never,
                |_| {},
            );
            assert!(
                matches!(
                    result,
                    Err(AnalysisError::Separation(SeparationError::InvalidInput(_)))
                ),
                "{mode:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "odd-length (invalid) interleaved stereo buffer")]
    fn analyze_stereo_panics_on_odd_length_input() {
        let odd = vec![0.1_f32; 3];
        let _ = SongAnalyzer::default().analyze_stereo(
            &odd,
            48_000,
            AnalysisInputMode::FullMix,
            |_| {},
        );
    }

    /// What decides whether a stored analysis is out of date (PRD Section 8).
    #[test]
    fn an_analysis_is_redone_in_its_own_mode_when_its_method_has_changed() {
        let method = |algorithm: &str, separator: &str| AnalysisMethod {
            algorithm_version: algorithm.into(),
            separator_version: separator.into(),
        };
        let current = method("melody-v3", "sep-v2");
        let redo = |algorithm, separator| method(algorithm, separator).redo_mode(&current);
        assert_eq!(redo("melody-v3", "sep-v2"), None);
        assert_eq!(
            redo("melody-v3", "sep-v1"),
            Some(AnalysisInputMode::FullMix)
        );
        assert_eq!(
            redo("melody-v1", "sep-v2"),
            Some(AnalysisInputMode::FullMix)
        );
        // An isolated vocal is not separated, so a new separator changes nothing.
        assert_eq!(redo("melody-v3", NO_SEPARATOR), None);
        assert_eq!(
            redo("melody-v1", NO_SEPARATOR),
            Some(AnalysisInputMode::IsolatedVocal)
        );
    }

    #[test]
    fn a_fresh_analysis_is_up_to_date_in_both_modes() {
        let analyzer = SongAnalyzer::default();
        let silence = vec![0.0_f32; 44_100];
        for mode in [AnalysisInputMode::FullMix, AnalysisInputMode::IsolatedVocal] {
            let (result, _) = analyzer.analyze_stereo(&silence, 44_100, mode, |_| {});
            assert_eq!(
                result.made_by().redo_mode(&analyzer.method()),
                None,
                "{mode:?}"
            );
        }
    }

    /// These settings are not stored with an analysis. When they change, so must
    /// `ANALYSIS_ALGORITHM_VERSION`, or older analyses are not offered again.
    #[test]
    fn segmentation_settings_belong_to_the_algorithm_version() {
        assert_eq!(ANALYSIS_ALGORITHM_VERSION, "melody-v3");
        assert_eq!(
            SegmentationConfig::default(),
            SegmentationConfig {
                min_note_duration_sec: 0.080,
                max_gap_bridge_sec: 0.045,
                split_threshold_semitones: 0.85,
                split_hold_frames: 4,
                reliable_confidence_threshold: 0.55,
            }
        );
    }
}
