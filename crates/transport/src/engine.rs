//! Core transport engine handling playback positions, transport generations,
//! A–B loops, count-in, reference tones, stem mixing, and transposition
//! (PRA-01, PRA-02, PRA-03, PRA-04).

use std::f64::consts::PI;
use std::sync::Arc;

use rusty_voice_scoring::midi_to_hz;
use serde::{Deserialize, Serialize};

use crate::pitch_shift::PitchShifter;
use crate::resample::resample_linear_cubic;

/// Practice listening/singing mode (PRA-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PracticeMode {
    /// Play original/guide track without scoring.
    ListenOnly,
    /// Play track and score live singer microphone input.
    #[default]
    SingAlong,
    /// Reduce guide vocal stem when aligned stems are available and score singer.
    ReducedVocal,
}

/// Slowest supported playback speed (Plan 8).
pub const MIN_PLAYBACK_SPEED: f64 = 0.5;
/// Fastest supported playback speed: the original tempo (Plan 8).
pub const MAX_PLAYBACK_SPEED: f64 = 1.0;

/// Sample-accurate A–B loop boundaries (PRA-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopRegion {
    pub start_frame: i64,
    pub end_frame: i64,
    pub sample_rate_hz: u32,
    pub enabled: bool,
}

impl LoopRegion {
    /// Creates a loop from start/end seconds at `sample_rate_hz`.
    #[must_use]
    pub fn from_seconds(start_sec: f64, end_sec: f64, sample_rate_hz: u32, enabled: bool) -> Self {
        let a = (start_sec.min(end_sec).max(0.0) * f64::from(sample_rate_hz)).round() as i64;
        let b = (start_sec.max(end_sec).max(0.0) * f64::from(sample_rate_hz)).round() as i64;
        Self {
            start_frame: a,
            end_frame: b.max(a + 1),
            sample_rate_hz,
            enabled,
        }
    }

    #[must_use]
    pub fn start_sec(&self) -> f64 {
        self.start_frame as f64 / f64::from(self.sample_rate_hz.max(1))
    }

    #[must_use]
    pub fn end_sec(&self) -> f64 {
        self.end_frame as f64 / f64::from(self.sample_rate_hz.max(1))
    }
}

/// Decoded audio track plus optional aligned vocal and accompaniment stems.
#[derive(Debug, Clone)]
pub struct AudioSource {
    pub sample_rate_hz: u32,
    /// Interleaved stereo `[L0, R0, L1, R1, ...]` of the original recording (never modified on disk).
    pub original_stereo: Vec<f32>,
    /// Optional aligned mono vocal stem (same frame count & sample rate as original).
    pub vocal_stem_mono: Option<Vec<f32>>,
    /// Optional aligned stereo accompaniment stem (same frame count & sample rate as original).
    pub accompaniment_stereo: Option<Vec<f32>>,
    /// Codec decoder delay/padding frames reported by Symphonia for Section 7.3 alignment.
    pub decoder_padding_frames: u32,
}

impl AudioSource {
    /// Creates an audio source from interleaved stereo samples without stems.
    #[must_use]
    pub fn from_stereo(sample_rate_hz: u32, original_stereo: Vec<f32>) -> Self {
        Self {
            sample_rate_hz,
            original_stereo,
            vocal_stem_mono: None,
            accompaniment_stereo: None,
            decoder_padding_frames: 0,
        }
    }

    /// Creates an audio source from mono samples (duplicated to stereo).
    #[must_use]
    pub fn from_mono(sample_rate_hz: u32, mono: &[f32]) -> Self {
        let mut stereo = Vec::with_capacity(mono.len() * 2);
        for &s in mono {
            stereo.push(s);
            stereo.push(s);
        }
        Self::from_stereo(sample_rate_hz, stereo)
    }

    /// Decoder padding/delay expressed in seconds at the source sample rate.
    #[must_use]
    pub fn decoder_padding_sec(&self) -> f64 {
        if self.sample_rate_hz == 0 {
            return 0.0;
        }
        f64::from(self.decoder_padding_frames) / f64::from(self.sample_rate_hz)
    }

    /// Total number of frames in the source.
    #[must_use]
    pub fn total_frames(&self) -> i64 {
        (self.original_stereo.len() / 2) as i64
    }

    /// Total duration in seconds.
    #[must_use]
    pub fn duration_sec(&self) -> f64 {
        if self.sample_rate_hz == 0 {
            return 0.0;
        }
        self.total_frames() as f64 / f64::from(self.sample_rate_hz)
    }

    /// Whether aligned stems exist for vocal level reduction (PRA-02).
    #[must_use]
    pub fn has_aligned_stems(&self) -> bool {
        let frames = self.total_frames() as usize;
        self.vocal_stem_mono
            .as_ref()
            .is_some_and(|v| v.len() == frames)
            && self
                .accompaniment_stereo
                .as_ref()
                .is_some_and(|a| a.len() == frames * 2)
    }
}

/// A recorded take being played back at its own rate (Plan 14).
#[derive(Debug, Clone)]
struct TakePlayback {
    sample_rate_hz: u32,
    samples: Arc<[f32]>,
    /// Position in `samples`, fractional when the output rate differs.
    position: f64,
}

impl TakePlayback {
    /// The next output sample, or `None` once the take has ended.
    fn next_sample(&mut self, output_sample_rate_hz: u32) -> Option<f32> {
        let index = self.position as usize;
        let here = *self.samples.get(index)?;
        let next = self.samples.get(index + 1).copied().unwrap_or(here);
        let between = (self.position - index as f64) as f32;
        self.position += f64::from(self.sample_rate_hz) / f64::from(output_sample_rate_hz);
        Some(here + (next - here) * between)
    }
}

/// Active reference tone synthesizer state (PRA-04, PRO-02).
#[derive(Debug, Clone)]
pub struct ReferenceTone {
    pub freq_hz: f64,
    pub remaining_samples: usize,
    pub total_samples: usize,
    pub phase: f64,
    pub gain: f32,
}

impl ReferenceTone {
    /// Creates a warm vocal-friendly reference tone for `midi` lasting `duration_sec`.
    #[must_use]
    pub fn for_midi(midi: f64, duration_sec: f64, output_sample_rate_hz: u32) -> Self {
        let total = ((duration_sec * f64::from(output_sample_rate_hz)).round() as usize).max(1);
        Self {
            freq_hz: midi_to_hz(midi),
            remaining_samples: total,
            total_samples: total,
            phase: 0.0,
            gain: 0.25,
        }
    }

    fn next_sample(&mut self, sr: u32) -> f32 {
        if self.remaining_samples == 0 {
            return 0.0;
        }
        let played = self.total_samples - self.remaining_samples;
        let fade_samples = ((f64::from(sr) * 0.015) as usize).max(1);
        let env = if played < fade_samples {
            played as f32 / fade_samples as f32
        } else if self.remaining_samples < fade_samples {
            self.remaining_samples as f32 / fade_samples as f32
        } else {
            1.0
        };
        let s = (0.75 * self.phase.sin()
            + 0.20 * (2.0 * self.phase).sin()
            + 0.05 * (3.0 * self.phase).sin()) as f32;
        self.phase += 2.0 * PI * self.freq_hz / f64::from(sr);
        if self.phase > 2.0 * PI {
            self.phase -= 2.0 * PI;
        }
        self.remaining_samples -= 1;
        s * env * self.gain
    }
}

/// Metadata returned for each rendered output block so scoring and UI stay
/// locked to the exact transport generation and playback timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransportBlockMeta {
    pub start_generation_id: u64,
    pub generation_id: u64,
    pub start_song_sec: f64,
    pub end_song_sec: f64,
    /// Song seconds advanced per output second while this block played (Plan 8).
    pub playback_speed: f64,
    pub rendered_frames: usize,
    /// If a loop wrapped, the output frame index where the new generation starts. It is
    /// `rendered_frames` when a pass ended with this block, and 0 when no pass ended: the
    /// position was already past the loop, after a seek or when the loop was set.
    pub loop_split_frame: Option<usize>,
    /// Song timeline position (seconds) of the loop boundary when `looped_in_block` is true.
    pub loop_end_song_sec: Option<f64>,
    pub count_in_active: bool,
    pub reference_tone_active: bool,
    pub looped_in_block: bool,
    pub reached_end: bool,
}

/// Authoritative transport engine controlling playback position, generations,
/// A–B loops, count-in, key shift, and stem mixing.
pub struct TransportEngine {
    source: Option<AudioSource>,
    generation_id: u64,
    playing: bool,
    /// Fractional playback position in source sample frames.
    position_frame_f64: f64,
    loop_region: Option<LoopRegion>,
    mode: PracticeMode,
    /// Guide vocal level in `[0.0, 1.0]` when aligned stems exist.
    guide_vocal_level: f32,
    /// Audition isolated estimated vocal stem only (for melody editing / review).
    audition_vocal_only: bool,
    semitone_shift: i8,
    /// Song seconds per output second, in `MIN_PLAYBACK_SPEED..=MAX_PLAYBACK_SPEED`.
    playback_speed: f64,
    master_volume: f32,
    count_in_enabled: bool,
    count_in_remaining_out_samples: usize,
    count_in_total_out_samples: usize,
    reference_tone: Option<ReferenceTone>,
    take: Option<TakePlayback>,
    shifter_left: PitchShifter,
    shifter_right: PitchShifter,
    scratch_in_l: Vec<f32>,
    scratch_in_r: Vec<f32>,
    scratch_out_l: Vec<f32>,
    scratch_out_r: Vec<f32>,
}

impl Default for TransportEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TransportEngine {
    #[must_use]
    pub fn new() -> Self {
        Self {
            source: None,
            generation_id: 1,
            playing: false,
            position_frame_f64: 0.0,
            loop_region: None,
            mode: PracticeMode::SingAlong,
            guide_vocal_level: 1.0,
            audition_vocal_only: false,
            semitone_shift: 0,
            playback_speed: 1.0,
            master_volume: 0.85,
            count_in_enabled: false,
            count_in_remaining_out_samples: 0,
            count_in_total_out_samples: 0,
            reference_tone: None,
            take: None,
            shifter_left: PitchShifter::new(2048, 4),
            shifter_right: PitchShifter::new(2048, 4),
            scratch_in_l: Vec::with_capacity(4096),
            scratch_in_r: Vec::with_capacity(4096),
            scratch_out_l: Vec::with_capacity(4096),
            scratch_out_r: Vec::with_capacity(4096),
        }
    }

    /// Loads a new audio source, resets playhead to 0, and increments generation.
    pub fn load_source(&mut self, source: AudioSource) {
        self.source = Some(source);
        self.playing = false;
        self.stop_take();
        self.position_frame_f64 = 0.0;
        self.loop_region = None;
        self.count_in_remaining_out_samples = 0;
        self.bump_generation();
    }

    #[must_use]
    pub fn source(&self) -> Option<&AudioSource> {
        self.source.as_ref()
    }

    #[must_use]
    pub const fn generation_id(&self) -> u64 {
        self.generation_id
    }

    #[must_use]
    pub const fn is_playing(&self) -> bool {
        self.playing
    }

    #[must_use]
    pub fn position_sec(&self) -> f64 {
        let Some(src) = &self.source else {
            return 0.0;
        };
        if src.sample_rate_hz == 0 {
            return 0.0;
        }
        self.position_frame_f64 / f64::from(src.sample_rate_hz)
    }

    #[must_use]
    pub fn duration_sec(&self) -> f64 {
        self.source.as_ref().map_or(0.0, AudioSource::duration_sec)
    }

    #[must_use]
    pub const fn semitone_shift(&self) -> i8 {
        self.semitone_shift
    }

    /// Song seconds advanced per output second (1.0 is the original tempo).
    #[must_use]
    pub const fn playback_speed(&self) -> f64 {
        self.playback_speed
    }

    #[must_use]
    pub const fn mode(&self) -> PracticeMode {
        self.mode
    }

    #[must_use]
    pub const fn guide_vocal_level(&self) -> f32 {
        self.guide_vocal_level
    }

    #[must_use]
    pub const fn master_volume(&self) -> f32 {
        self.master_volume
    }

    #[must_use]
    pub const fn loop_region(&self) -> Option<LoopRegion> {
        self.loop_region
    }

    #[must_use]
    pub const fn count_in_enabled(&self) -> bool {
        self.count_in_enabled
    }

    #[must_use]
    pub fn is_count_in_active(&self) -> bool {
        self.count_in_remaining_out_samples > 0
    }

    #[must_use]
    pub fn is_reference_tone_active(&self) -> bool {
        self.reference_tone
            .as_ref()
            .is_some_and(|t| t.remaining_samples > 0)
    }

    #[must_use]
    pub fn pitch_shifter_delay_sec(&self, output_sample_rate_hz: u32) -> f64 {
        if output_sample_rate_hz == 0 {
            return 0.0;
        }
        self.shifter_left.latency_samples() as f64 / f64::from(output_sample_rate_hz)
    }

    /// Algorithmic delay of the playback resampler when source and output sample
    /// rates differ (0.0 when rates match or no source is loaded).
    #[must_use]
    pub fn resampler_delay_sec(&self, output_sample_rate_hz: u32) -> f64 {
        let Some(src) = &self.source else {
            return 0.0;
        };
        if output_sample_rate_hz == 0 || src.sample_rate_hz == output_sample_rate_hz {
            return 0.0;
        }
        // Linear/Catmull-Rom 4-tap symmetric kernel has ~1.5 source-sample group delay.
        1.5 / f64::from(src.sample_rate_hz.max(1))
    }

    /// Decoder padding/delay of the currently loaded source in seconds (Section 7.3).
    #[must_use]
    pub fn decoder_padding_sec(&self) -> f64 {
        self.source
            .as_ref()
            .map_or(0.0, AudioSource::decoder_padding_sec)
    }

    pub fn set_mode(&mut self, mode: PracticeMode) {
        self.mode = mode;
        if mode == PracticeMode::ReducedVocal && self.guide_vocal_level > 0.5 {
            self.guide_vocal_level = 0.25;
        } else if mode != PracticeMode::ReducedVocal {
            self.guide_vocal_level = 1.0;
        }
    }

    pub fn set_guide_vocal_level(&mut self, level: f32) {
        self.guide_vocal_level = level.clamp(0.0, 1.0);
    }

    pub fn set_audition_vocal_only(&mut self, enabled: bool) {
        self.audition_vocal_only = enabled;
    }

    pub fn set_master_volume(&mut self, vol: f32) {
        self.master_volume = vol.clamp(0.0, 1.5);
    }

    pub fn set_count_in_enabled(&mut self, enabled: bool) {
        self.count_in_enabled = enabled;
    }

    /// Sets key shift in semitones (`±6` minimum, up to `±12`) without altering loop boundaries (PRA-03).
    pub fn set_semitone_shift(&mut self, semitones: i8) {
        let clamped = semitones.clamp(-12, 12);
        if clamped != self.semitone_shift {
            self.semitone_shift = clamped;
            self.apply_shifter_ratio();
        }
    }

    /// Sets playback speed without changing pitch or loop boundaries (Plan 8).
    /// Clamped to `MIN_PLAYBACK_SPEED..=MAX_PLAYBACK_SPEED`; non-finite values
    /// are ignored. A change starts a new transport generation, like a seek,
    /// so no pass mixes speeds.
    pub fn set_playback_speed(&mut self, speed: f64) {
        if !speed.is_finite() {
            return;
        }
        let clamped = speed.clamp(MIN_PLAYBACK_SPEED, MAX_PLAYBACK_SPEED);
        if clamped.to_bits() != self.playback_speed.to_bits() {
            self.playback_speed = clamped;
            self.apply_shifter_ratio();
            self.bump_generation();
        }
    }

    /// Varispeed lowers pitch by `playback_speed`, so the shifter applies the
    /// key shift divided by the speed. Exactly 1.0 (bypass) at key 0, full speed.
    fn apply_shifter_ratio(&mut self) {
        let ratio = 2.0_f64.powf(f64::from(self.semitone_shift) / 12.0) / self.playback_speed;
        self.shifter_left.set_ratio(ratio);
        self.shifter_right.set_ratio(ratio);
    }

    /// Sets or clears the A–B loop region.
    pub fn set_loop_region(&mut self, region: Option<LoopRegion>) {
        self.loop_region = region;
    }

    /// Starts playback, optionally prepending a 2-second count-in (PRA-04).
    pub fn play(&mut self, output_sample_rate_hz: u32) {
        if self.source.is_none() {
            return;
        }
        if let Some(loop_reg) = self.loop_region
            && loop_reg.enabled
            && (self.position_frame_f64 < loop_reg.start_frame as f64
                || self.position_frame_f64 >= loop_reg.end_frame as f64)
        {
            self.position_frame_f64 = loop_reg.start_frame as f64;
        }
        self.stop_take();
        self.playing = true;
        if self.count_in_enabled && self.mode != PracticeMode::ListenOnly {
            let two_sec = (f64::from(output_sample_rate_hz) * 2.0).round() as usize;
            self.count_in_remaining_out_samples = two_sec;
            self.count_in_total_out_samples = two_sec;
        }
        self.bump_generation();
    }

    /// Pauses playback and starts a new generation, so that audio already queued can be
    /// discarded while tones and takes started afterwards are still heard (Plan 15).
    pub fn pause(&mut self) {
        self.playing = false;
        self.count_in_remaining_out_samples = 0;
        self.bump_generation();
    }

    /// Seeks to `target_sec`, flushes pitch-shifter buffers, and increments generation (PRA-01, Section 7.5).
    pub fn seek_seconds(&mut self, target_sec: f64) {
        let Some(src) = &self.source else {
            return;
        };
        let clamped_sec = target_sec.clamp(0.0, src.duration_sec());
        self.position_frame_f64 = clamped_sec * f64::from(src.sample_rate_hz);
        self.count_in_remaining_out_samples = 0;
        self.bump_generation();
    }

    /// Restarts the active loop or beginning of the track with a new transport generation.
    pub fn restart_phrase(&mut self, output_sample_rate_hz: u32) {
        let start_sec = self
            .loop_region
            .filter(|r| r.enabled)
            .map_or(0.0, |r| r.start_sec());
        self.seek_seconds(start_sec);
        self.play(output_sample_rate_hz);
    }

    /// Triggers a reference tone for a MIDI note (PRA-04). Never contributes to scores.
    pub fn trigger_reference_tone(
        &mut self,
        midi: f64,
        duration_sec: f64,
        output_sample_rate_hz: u32,
    ) {
        self.stop_take();
        self.reference_tone = Some(ReferenceTone::for_midi(
            midi,
            duration_sec,
            output_sample_rate_hz,
        ));
    }

    /// Plays a mono recording over the output, at the master volume, until it ends or the
    /// song or another sound starts (Plan 14).
    pub fn play_take(&mut self, sample_rate_hz: u32, samples: Arc<[f32]>) {
        self.take = Some(TakePlayback {
            sample_rate_hz,
            samples,
            position: 0.0,
        });
    }

    pub fn stop_take(&mut self) {
        self.take = None;
    }

    #[must_use]
    pub const fn is_take_playing(&self) -> bool {
        self.take.is_some()
    }

    fn bump_generation(&mut self) {
        self.generation_id = self.generation_id.wrapping_add(1).max(1);
        self.shifter_left.reset();
        self.shifter_right.reset();
    }

    /// Renders `out_stereo.len() / 2` stereo frames into `out_stereo` at `output_sample_rate_hz`.
    /// Designed to be safe and bounded with preallocated scratch vectors.
    pub fn render_block(
        &mut self,
        out_stereo: &mut [f32],
        output_sample_rate_hz: u32,
    ) -> TransportBlockMeta {
        let out_frames = out_stereo.len() / 2;
        out_stereo.fill(0.0);

        let start_generation_id = self.generation_id;
        let start_song_sec = self.position_sec();
        let mut count_in_active = false;
        let mut reference_tone_active = false;
        let mut looped_in_block = false;
        let mut loop_split_frame = None;
        let mut loop_end_song_sec = None;
        let mut reached_end = false;

        // Render reference tone overlay if active.
        if let Some(tone) = self.reference_tone.as_mut()
            && tone.remaining_samples > 0
        {
            reference_tone_active = true;
            for f in 0..out_frames {
                let s = tone.next_sample(output_sample_rate_hz) * self.master_volume;
                out_stereo[f * 2] += s;
                out_stereo[f * 2 + 1] += s;
            }
        }

        // Only while the song is stopped: playing it stops the take.
        if let Some(take) = self.take.as_mut()
            && output_sample_rate_hz > 0
        {
            let mut ended = false;
            for frame in out_stereo.as_chunks_mut::<2>().0 {
                let Some(s) = take.next_sample(output_sample_rate_hz) else {
                    ended = true;
                    break;
                };
                let s = s * self.master_volume;
                *frame = frame.map(|x| (x + s).clamp(-1.0, 1.0));
            }
            if ended {
                self.take = None;
            }
        }

        if !self.playing || self.source.is_none() || output_sample_rate_hz == 0 {
            return TransportBlockMeta {
                start_generation_id,
                generation_id: self.generation_id,
                start_song_sec,
                end_song_sec: start_song_sec,
                playback_speed: self.playback_speed,
                rendered_frames: out_frames,
                loop_split_frame,
                loop_end_song_sec,
                count_in_active,
                reference_tone_active,
                looped_in_block,
                reached_end,
            };
        }

        // Handle 2-second count-in clicks (4 beats at 0.5s intervals) without advancing song playhead.
        if self.count_in_remaining_out_samples > 0 {
            count_in_active = true;
            let beat_samples = (output_sample_rate_hz / 2).max(1) as usize;
            let click_len = (output_sample_rate_hz / 50).max(1) as usize;
            for f in 0..out_frames {
                if self.count_in_remaining_out_samples == 0 {
                    break;
                }
                let elapsed = self.count_in_total_out_samples - self.count_in_remaining_out_samples;
                let within_beat = elapsed % beat_samples;
                if within_beat < click_len {
                    let beat_idx = elapsed / beat_samples;
                    let click_freq = if beat_idx == 0 { 1_000.0 } else { 750.0 };
                    let env = 1.0 - (within_beat as f32 / click_len as f32);
                    let click = (2.0 * PI * click_freq * within_beat as f64
                        / f64::from(output_sample_rate_hz))
                    .sin() as f32
                        * env
                        * 0.25
                        * self.master_volume;
                    out_stereo[f * 2] += click;
                    out_stereo[f * 2 + 1] += click;
                }
                self.count_in_remaining_out_samples -= 1;
            }
            return TransportBlockMeta {
                start_generation_id,
                generation_id: self.generation_id,
                start_song_sec,
                end_song_sec: start_song_sec,
                playback_speed: self.playback_speed,
                rendered_frames: out_frames,
                loop_split_frame,
                loop_end_song_sec,
                count_in_active,
                reference_tone_active,
                looped_in_block,
                reached_end,
            };
        }

        // Ensure scratch capacity without reallocating in steady state.
        if self.scratch_in_l.len() < out_frames {
            self.scratch_in_l.resize(out_frames, 0.0);
            self.scratch_in_r.resize(out_frames, 0.0);
            self.scratch_out_l.resize(out_frames, 0.0);
            self.scratch_out_r.resize(out_frames, 0.0);
        }

        let src = self.source.as_ref().expect("checked above");
        let src_sr = src.sample_rate_hz;
        let total_frames = src.total_frames() as f64;
        let step = f64::from(src_sr) / f64::from(output_sample_rate_hz) * self.playback_speed;
        let has_stems = src.has_aligned_stems();
        let vocal_level = self.guide_vocal_level;
        let audition_vocal_only = self.audition_vocal_only;

        for f in 0..out_frames {
            if let Some(loop_reg) = self.loop_region
                && loop_reg.enabled
                && self.position_frame_f64 >= loop_reg.end_frame as f64
            {
                loop_end_song_sec = Some(loop_reg.end_sec());
                self.position_frame_f64 = loop_reg.start_frame as f64;
                looped_in_block = true;
                if loop_split_frame.is_none() {
                    loop_split_frame = Some(f);
                }
                self.generation_id = self.generation_id.wrapping_add(1).max(1);
                self.shifter_left.reset();
                self.shifter_right.reset();
            }

            if self.position_frame_f64 >= total_frames {
                self.scratch_in_l[f] = 0.0;
                self.scratch_in_r[f] = 0.0;
                reached_end = true;
                self.playing = false;
                continue;
            }

            let (l, r) = sample_source_frame(
                src,
                self.position_frame_f64,
                has_stems,
                vocal_level,
                audition_vocal_only,
            );
            self.scratch_in_l[f] = l;
            self.scratch_in_r[f] = r;
            self.position_frame_f64 += step;
        }

        // Apply duration-preserving pitch shifter (exact bypass at 0 semitones).
        self.shifter_left.process(
            &self.scratch_in_l[..out_frames],
            &mut self.scratch_out_l[..out_frames],
        );
        self.shifter_right.process(
            &self.scratch_in_r[..out_frames],
            &mut self.scratch_out_r[..out_frames],
        );

        let vol = self.master_volume;
        for f in 0..out_frames {
            out_stereo[f * 2] = (out_stereo[f * 2] + self.scratch_out_l[f] * vol).clamp(-1.0, 1.0);
            out_stereo[f * 2 + 1] =
                (out_stereo[f * 2 + 1] + self.scratch_out_r[f] * vol).clamp(-1.0, 1.0);
        }

        // A pass that ends with this block is reported by it (Plan 28): the next block has
        // no frame of that pass left to mark.
        if let Some(loop_reg) = self.loop_region
            && loop_reg.enabled
            && self.position_frame_f64 >= loop_reg.end_frame as f64
        {
            loop_end_song_sec = Some(loop_reg.end_sec());
            self.position_frame_f64 = loop_reg.start_frame as f64;
            looped_in_block = true;
            loop_split_frame.get_or_insert(out_frames);
            self.bump_generation();
        }

        TransportBlockMeta {
            start_generation_id,
            generation_id: self.generation_id,
            start_song_sec,
            end_song_sec: self.position_sec(),
            playback_speed: self.playback_speed,
            rendered_frames: out_frames,
            loop_split_frame,
            loop_end_song_sec,
            count_in_active,
            reference_tone_active,
            looped_in_block,
            reached_end,
        }
    }
}

fn sample_source_frame(
    src: &AudioSource,
    pos: f64,
    has_stems: bool,
    vocal_level: f32,
    audition_vocal_only: bool,
) -> (f32, f32) {
    let idx = (pos.floor() as usize).min((src.total_frames() as usize).saturating_sub(1));
    let frac = (pos - pos.floor()) as f32;
    let next_idx = (idx + 1).min((src.total_frames() as usize).saturating_sub(1));

    if has_stems && (audition_vocal_only || (vocal_level - 1.0).abs() > 1e-3) {
        let vocal = src.vocal_stem_mono.as_ref().expect("has_stems");
        let v = resample_linear_cubic(vocal, pos);
        if audition_vocal_only {
            return (v, v);
        }
        let acc = src.accompaniment_stereo.as_ref().expect("has_stems");
        let al = acc[idx * 2] + (acc[next_idx * 2] - acc[idx * 2]) * frac;
        let ar = acc[idx * 2 + 1] + (acc[next_idx * 2 + 1] - acc[idx * 2 + 1]) * frac;
        (al + v * vocal_level, ar + v * vocal_level)
    } else {
        let orig = &src.original_stereo;
        let l = orig[idx * 2] + (orig[next_idx * 2] - orig[idx * 2]) * frac;
        let r = orig[idx * 2 + 1] + (orig[next_idx * 2 + 1] - orig[idx * 2 + 1]) * frac;
        (l, r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_source(freq_hz: f64, sr: u32, seconds: f64) -> AudioSource {
        let n = (seconds * f64::from(sr)) as usize;
        let mono: Vec<f32> = (0..n)
            .map(|i| (2.0 * PI * freq_hz * i as f64 / f64::from(sr)).sin() as f32 * 0.5)
            .collect();
        AudioSource::from_mono(sr, &mono)
    }

    fn render_left(eng: &mut TransportEngine, frames: usize, sr: u32) -> Vec<f32> {
        let mut buf = vec![0.0_f32; frames * 2];
        eng.render_block(&mut buf, sr);
        buf.iter().step_by(2).copied().collect()
    }

    fn zero_crossing_hz(samples: &[f32], sr: u32) -> f64 {
        let crossings = samples
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count();
        crossings as f64 / (samples.len() as f64 / f64::from(sr))
    }

    #[test]
    fn unit_speed_zero_key_renders_source_samples_exactly() {
        let sr = 48_000;
        let src = sine_source(220.0, sr, 1.0);
        let expected: Vec<f32> = src.original_stereo[..4_096 * 2]
            .iter()
            .step_by(2)
            .copied()
            .collect();
        let mut eng = TransportEngine::new();
        eng.load_source(src);
        eng.play(sr);

        let left = render_left(&mut eng, 4_096, sr);
        let vol = eng.master_volume();
        for (i, (&got, &src_sample)) in left.iter().zip(&expected).enumerate() {
            assert_eq!(got, src_sample * vol, "frame {i}");
        }
    }

    #[test]
    fn seventy_percent_speed_advances_song_by_point_seven_per_output_second() {
        let sr = 48_000;
        let mut eng = TransportEngine::new();
        eng.load_source(sine_source(220.0, sr, 2.0));
        eng.set_playback_speed(0.7);
        eng.play(sr);

        let mut buf = vec![0.0_f32; 4_800 * 2];
        let meta = eng.render_block(&mut buf, sr);
        assert!((eng.position_sec() - 0.7 * 4_800.0 / 48_000.0).abs() < 1e-9);
        assert!((meta.end_song_sec - meta.start_song_sec - 0.07).abs() < 1e-9);
        assert!((meta.playback_speed - 0.7).abs() < f64::EPSILON);
    }

    #[test]
    fn seventy_percent_speed_preserves_pitch() {
        let sr = 48_000;
        let mut eng = TransportEngine::new();
        eng.load_source(sine_source(220.0, sr, 2.0));
        eng.set_playback_speed(0.7);
        eng.play(sr);

        let left = render_left(&mut eng, 24_000, sr);
        let measured_hz = zero_crossing_hz(&left[8_000..22_000], sr);
        assert!(
            (measured_hz - 220.0).abs() < 6.0,
            "expected A3 ~220 Hz at 70% speed, measured {measured_hz:.2} Hz"
        );
    }

    #[test]
    fn speed_composes_with_key_shift() {
        let sr = 48_000;
        let mut eng = TransportEngine::new();
        eng.load_source(sine_source(220.0, sr, 2.0));
        eng.set_semitone_shift(2);
        eng.set_playback_speed(0.7);
        eng.play(sr);

        let left = render_left(&mut eng, 24_000, sr);
        let expected_hz = 220.0 * 2.0_f64.powf(2.0 / 12.0);
        let measured_hz = zero_crossing_hz(&left[8_000..22_000], sr);
        assert!(
            (measured_hz - expected_hz).abs() < 6.0,
            "expected B3 ~{expected_hz:.2} Hz, measured {measured_hz:.2} Hz"
        );
        assert_eq!(eng.semitone_shift(), 2);
    }

    #[test]
    fn speed_change_keeps_loop_frames_and_bumps_generation() {
        let sr = 48_000;
        let mut eng = TransportEngine::new();
        eng.load_source(sine_source(220.0, sr, 4.0));
        let region = LoopRegion::from_seconds(1.0, 2.0, sr, true);
        eng.set_loop_region(Some(region));
        let gen_before = eng.generation_id();

        eng.set_playback_speed(0.8);
        assert_eq!(eng.loop_region(), Some(region));
        assert!(eng.generation_id() > gen_before);

        let gen_after = eng.generation_id();
        eng.set_playback_speed(0.8);
        assert_eq!(
            eng.generation_id(),
            gen_after,
            "unchanged speed keeps the pass"
        );
    }

    #[test]
    fn playback_speed_is_clamped_and_ignores_non_finite_values() {
        let mut eng = TransportEngine::new();
        assert!((eng.playback_speed() - 1.0).abs() < f64::EPSILON);
        eng.set_playback_speed(0.2);
        assert!((eng.playback_speed() - MIN_PLAYBACK_SPEED).abs() < f64::EPSILON);
        eng.set_playback_speed(1.7);
        assert!((eng.playback_speed() - MAX_PLAYBACK_SPEED).abs() < f64::EPSILON);
        eng.set_playback_speed(f64::NAN);
        assert!((eng.playback_speed() - MAX_PLAYBACK_SPEED).abs() < f64::EPSILON);
    }

    #[test]
    fn count_in_lasts_two_real_seconds_at_any_speed() {
        let sr = 48_000;
        let mut eng = TransportEngine::new();
        eng.load_source(sine_source(220.0, sr, 4.0));
        eng.set_playback_speed(0.5);
        eng.set_count_in_enabled(true);
        eng.play(sr);

        let mut buf = vec![0.0_f32; 4_800 * 2];
        for block in 0..20 {
            let meta = eng.render_block(&mut buf, sr);
            assert!(meta.count_in_active, "block {block} should be count-in");
            assert!(meta.end_song_sec.abs() < 1e-12);
        }
        let meta = eng.render_block(&mut buf, sr);
        assert!(!meta.count_in_active);
        assert!((meta.end_song_sec - 0.05).abs() < 1e-9);
    }

    #[test]
    fn reference_tone_keeps_pitch_and_real_duration_at_slow_speed() {
        let sr = 48_000;
        for playing in [true, false] {
            let mut eng = TransportEngine::new();
            eng.load_source(AudioSource::from_mono(sr, &vec![0.0_f32; sr as usize * 2]));
            eng.set_count_in_enabled(false);
            eng.set_playback_speed(0.7);
            if playing {
                eng.play(sr);
            }
            eng.trigger_reference_tone(57.0, 0.5, sr);

            // 0.5 real seconds of tone; measure away from the fades.
            let tone = render_left(&mut eng, 24_000, sr);
            let hz = zero_crossing_hz(&tone[4_800..19_200], sr);
            assert!(
                (hz - 220.0).abs() < 6.0,
                "playing={playing}: A3 tone at {hz} Hz"
            );
            let mut buf = vec![0.0_f32; 256 * 2];
            let meta = eng.render_block(&mut buf, sr);
            assert!(!meta.reference_tone_active, "tone lasts 0.5 real seconds");
        }
    }

    #[test]
    fn seek_and_loop_increment_generation_and_preserve_loop_across_key_shift() {
        let sr = 48_000;
        let mono = vec![0.2_f32; sr as usize * 4]; // 4 seconds
        let mut eng = TransportEngine::new();
        eng.load_source(AudioSource::from_mono(sr, &mono));
        let gen0 = eng.generation_id();

        let region = LoopRegion::from_seconds(1.0, 2.0, sr, true);
        eng.set_loop_region(Some(region));
        eng.set_semitone_shift(2);
        // Loop boundaries must stay unchanged after transposition (PRA-03).
        assert_eq!(eng.loop_region().unwrap().start_frame, region.start_frame);
        assert_eq!(eng.loop_region().unwrap().end_frame, region.end_frame);

        eng.seek_seconds(1.99);
        let gen_after_seek = eng.generation_id();
        assert!(gen_after_seek > gen0);

        eng.play(sr);
        let gen_after_play = eng.generation_id();
        assert!(gen_after_play > gen_after_seek);

        let mut buf = vec![0.0_f32; 2048 * 2]; // > 40ms -> crosses 2.0s boundary
        let meta = eng.render_block(&mut buf, sr);
        assert!(meta.looped_in_block);
        assert!(meta.generation_id > gen_after_play);
    }

    /// Plan 14: a take keeps its pitch and length whatever the output rate.
    #[test]
    fn a_take_plays_at_its_own_rate_and_then_stops() {
        for (take_sr, out_sr) in [(44_100_u32, 48_000_u32), (48_000, 44_100), (48_000, 48_000)] {
            let mut eng = TransportEngine::new();
            eng.set_master_volume(1.0);
            eng.set_playback_speed(0.7);
            let take: Vec<f32> = (0..take_sr / 2)
                .map(|i| (2.0 * PI * 220.0 * f64::from(i) / f64::from(take_sr)).sin() as f32 * 0.5)
                .collect();
            eng.play_take(take_sr, take.into());
            assert!(eng.is_take_playing());

            // Half a second, with or without a song loaded.
            let half = out_sr as usize / 2;
            let heard = render_left(&mut eng, half, out_sr);
            let hz = zero_crossing_hz(&heard[2_000..half - 2_000], out_sr);
            assert!((hz - 220.0).abs() < 3.0, "{take_sr}->{out_sr}: {hz} Hz");
            let peak = heard.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
            assert!(
                (peak - 0.5).abs() < 0.02,
                "{take_sr}->{out_sr}: peak {peak}"
            );
            let after = render_left(&mut eng, 512, out_sr);
            assert!(after[8..].iter().all(|&s| s == 0.0));
            assert!(!eng.is_take_playing());
        }
    }

    #[test]
    fn playing_the_song_or_loading_a_source_stops_a_take() {
        let sr = 48_000;
        let take: Arc<[f32]> = vec![0.5; sr as usize].into();
        let song = AudioSource::from_mono(sr, &vec![0.0_f32; sr as usize]);
        let mut eng = TransportEngine::new();
        eng.load_source(song.clone());
        type Stop = fn(&mut TransportEngine, AudioSource);
        let stops: [(&str, Stop); 3] = [
            ("play", |e, _| e.play(48_000)),
            ("load", |e, s| e.load_source(s)),
            ("stop", |e, _| e.stop_take()),
        ];
        for (what, stop) in stops {
            eng.pause();
            eng.play_take(sr, Arc::clone(&take));
            assert!(render_left(&mut eng, 256, sr).iter().any(|&s| s > 0.1));
            stop(&mut eng, song.clone());
            assert!(!eng.is_take_playing(), "{what}");
            assert!(
                render_left(&mut eng, 256, sr).iter().all(|&s| s == 0.0),
                "{what}"
            );
        }
    }

    #[test]
    fn count_in_and_reference_tone_flag_non_scorable_blocks() {
        let sr = 48_000;
        let mono = vec![0.1_f32; sr as usize * 3];
        let mut eng = TransportEngine::new();
        eng.load_source(AudioSource::from_mono(sr, &mono));
        eng.set_count_in_enabled(true);
        eng.play(sr);

        let mut buf = vec![0.0_f32; 1024 * 2];
        let meta = eng.render_block(&mut buf, sr);
        assert!(meta.count_in_active);
        assert!((meta.start_song_sec - 0.0).abs() < 1e-9);
        assert!((meta.end_song_sec - 0.0).abs() < 1e-9);

        eng.pause();
        eng.trigger_reference_tone(57.0, 0.5, sr);
        let meta_tone = eng.render_block(&mut buf, sr);
        assert!(meta_tone.reference_tone_active);
        assert!(buf.iter().any(|&x| x.abs() > 0.01));
    }

    #[test]
    fn mid_block_loop_and_mixed_rate_report_exact_split_and_latency_components() {
        let src_sr = 44_100;
        let out_sr = 48_000;
        let mut src = AudioSource::from_mono(src_sr, &vec![0.15_f32; src_sr as usize * 3]);
        src.decoder_padding_frames = 576;

        let mut eng = TransportEngine::new();
        eng.load_source(src);
        assert!((eng.decoder_padding_sec() - 576.0 / 44_100.0).abs() < 1e-9);
        assert!(eng.resampler_delay_sec(out_sr) > 0.0);
        assert_eq!(eng.resampler_delay_sec(src_sr), 0.0);

        let region = LoopRegion::from_seconds(1.0, 1.5, src_sr, true);
        eng.set_loop_region(Some(region));
        eng.seek_seconds(1.49);
        eng.play(out_sr);
        let gen_before = eng.generation_id();

        let mut buf = vec![0.0_f32; 1024 * 2]; // ~21.3ms at 48k -> crosses 1.5s boundary mid-block
        let meta = eng.render_block(&mut buf, out_sr);
        assert_eq!(meta.rendered_frames, 1024);
        assert!(meta.looped_in_block);
        assert_eq!(meta.start_generation_id, gen_before);
        assert_eq!(meta.generation_id, gen_before + 1);
        let split = meta.loop_split_frame.expect("mid-block split frame");
        assert!(split > 0 && split < 1024);
    }

    /// Blocks of one frame put every end of a pass on the end of a block.
    #[test]
    fn a_pass_ending_with_a_block_is_reported_by_that_block() {
        for (src_sr, speed) in [(48_000, 1.0), (44_100, 1.0), (48_000, 0.7)] {
            let mut eng = TransportEngine::new();
            eng.load_source(AudioSource::from_mono(src_sr, &vec![0.1_f32; 4_000]));
            eng.set_loop_region(Some(LoopRegion {
                start_frame: 1_000,
                end_frame: 1_300,
                sample_rate_hz: src_sr,
                enabled: true,
            }));
            eng.set_playback_speed(speed);
            eng.play(48_000);

            let mut buf = [0.0_f32; 2];
            let mut passes = 0;
            for _ in 0..2_000 {
                let before = eng.generation_id();
                let meta = eng.render_block(&mut buf, 48_000);
                assert_eq!(meta.start_generation_id, before);
                assert_eq!(meta.generation_id, eng.generation_id());
                if meta.looped_in_block {
                    passes += 1;
                    assert_eq!(meta.loop_split_frame, Some(meta.rendered_frames));
                    assert_eq!(meta.generation_id, before + 1);
                    assert_eq!(meta.loop_end_song_sec, Some(1_300.0 / f64::from(src_sr)));
                    assert_eq!(meta.end_song_sec, 1_000.0 / f64::from(src_sr));
                } else {
                    assert_eq!(meta.generation_id, before);
                }
            }
            let frames_per_pass = (300.0 * 48_000.0 / f64::from(src_sr) / speed).ceil() as usize;
            assert_eq!(passes, 2_000 / frames_per_pass, "{src_sr} Hz at {speed}");
        }
    }

    /// The pitch shifter is emptied after the last block of a pass, not before it.
    #[test]
    fn a_pass_ending_with_a_block_sounds_the_same_to_its_end() {
        let render = |enabled, blocks: usize| {
            let mono: Vec<f32> = (0..20_000).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
            let mut eng = TransportEngine::new();
            eng.load_source(AudioSource::from_mono(48_000, &mono));
            eng.set_loop_region(Some(LoopRegion {
                start_frame: 0,
                end_frame: 10 * 256, // ten blocks at half speed
                sample_rate_hz: 48_000,
                enabled,
            }));
            eng.set_playback_speed(0.5);
            eng.play(48_000);
            let mut out = Vec::new();
            for _ in 0..blocks {
                let mut buf = [0.0_f32; 1_024];
                let meta = eng.render_block(&mut buf, 48_000);
                assert!(enabled || !meta.looped_in_block, "the loop is off");
                out.extend(buf);
            }
            out
        };
        let once = render(false, 10);
        assert!(once[9 * 1_024..].iter().any(|s| s.abs() > 0.1));
        let twice = render(true, 20);
        assert_eq!(twice[..10 * 1_024], once, "first pass");
        assert_eq!(
            twice[10 * 1_024..],
            once,
            "nothing left over from the first pass"
        );
    }

    /// In a loop shorter than a block, the first end in the block is the one reported.
    #[test]
    fn the_first_of_several_ends_in_a_block_is_reported() {
        let mut eng = TransportEngine::new();
        eng.load_source(AudioSource::from_mono(48_000, &[0.1_f32; 4_000]));
        eng.set_loop_region(Some(LoopRegion {
            start_frame: 0,
            end_frame: 256,
            sample_rate_hz: 48_000,
            enabled: true,
        }));
        eng.play(48_000);
        let meta = eng.render_block(&mut [0.0_f32; 1_024], 48_000);
        assert_eq!(meta.loop_split_frame, Some(256));
        assert_eq!(meta.generation_id, meta.start_generation_id + 2);
    }
}
