//! Vibrato-aware note segmentation converting raw 10 ms pitch contours into
//! simplified target note events (ANA-03, Section 5).
//!
//! Because raw pitch contours are preserved separately, segmentation parameters
//! can be tuned or re-run without repeating vocal separation.

use rusty_voice_scoring::{ConfidenceClass, NoteEvent, PitchFrame};
use serde::{Deserialize, Serialize};

/// Tunable segmentation parameters (ANA-03).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SegmentationConfig {
    /// Minimum duration for an emitted note event in seconds.
    pub min_note_duration_sec: f64,
    /// Maximum brief unvoiced gap to bridge inside one sustained note (e.g. consonant/vibrato dip).
    pub max_gap_bridge_sec: f64,
    /// Semitone deviation from running note centre that triggers a note split (accounts for vibrato).
    pub split_threshold_semitones: f64,
    /// Minimum consecutive frames outside `split_threshold_semitones` before splitting (filters vibrato peaks).
    pub split_hold_frames: usize,
    /// Minimum confidence required to consider a frame reliable rather than ambiguous.
    pub reliable_confidence_threshold: f32,
}

impl Default for SegmentationConfig {
    fn default() -> Self {
        Self {
            min_note_duration_sec: 0.080,
            max_gap_bridge_sec: 0.045,
            split_threshold_semitones: 0.85,
            split_hold_frames: 4,
            reliable_confidence_threshold: 0.55,
        }
    }
}

/// Segments a raw frame-level pitch contour (typically 10 ms hop) into simplified
/// `NoteEvent`s while keeping sustained vibrato notes unified as a single target.
#[must_use]
pub fn segment_contour_to_notes(
    contour: &[PitchFrame],
    frame_ambiguous: &[bool],
    config: SegmentationConfig,
) -> Vec<NoteEvent> {
    if contour.is_empty() {
        return Vec::new();
    }
    let hop_sec = if contour.len() >= 2 {
        (contour[1].time_sec - contour[0].time_sec).max(0.005)
    } else {
        0.010
    };
    let max_gap_frames = (config.max_gap_bridge_sec / hop_sec).round() as usize;

    // Step 1: Light 3-frame median filter on voiced MIDI values to remove isolated 1-frame glitches.
    let smoothed_midi: Vec<Option<f64>> = (0..contour.len())
        .map(|i| {
            let cur = contour[i].midi?;
            let prev = if i > 0 { contour[i - 1].midi } else { None };
            let next = if i + 1 < contour.len() {
                contour[i + 1].midi
            } else {
                None
            };
            match (prev, next) {
                (Some(a), Some(b)) => {
                    let mut v = [a, cur, b];
                    v.sort_by(|x, y| x.total_cmp(y));
                    Some(v[1])
                }
                _ => Some(cur),
            }
        })
        .collect();

    let mut notes: Vec<NoteEvent> = Vec::new();
    let mut next_id = 1_u64;

    let mut seg_start: Option<usize> = None;
    let mut seg_end: usize = 0;
    let mut seg_pitches: Vec<f64> = Vec::new();
    let mut seg_confs: Vec<f32> = Vec::new();
    let mut seg_ambig_count: usize = 0;
    let mut gap_frames: usize = 0;
    let mut deviate_run: usize = 0;
    let mut running_median: f64 = 0.0;

    let flush_segment = |start_idx: usize,
                         end_idx: usize,
                         pitches: &mut Vec<f64>,
                         confs: &[f32],
                         ambig_count: usize,
                         notes: &mut Vec<NoteEvent>,
                         next_id: &mut u64| {
        if pitches.is_empty() || end_idx < start_idx {
            return;
        }
        let start_sec = (contour[start_idx].time_sec - 0.5 * hop_sec).max(0.0);
        let end_sec = contour[end_idx].time_sec + 0.5 * hop_sec;
        let dur = end_sec - start_sec;
        if dur < config.min_note_duration_sec {
            return;
        }
        pitches.sort_by(|a, b| a.total_cmp(b));
        let midi_center = pitches[pitches.len() / 2];
        let avg_conf = if confs.is_empty() {
            0.0
        } else {
            confs.iter().sum::<f32>() / confs.len() as f32
        };
        let ambig_ratio = ambig_count as f32 / pitches.len().max(1) as f32;
        let confidence = if ambig_ratio >= 0.35 || avg_conf < config.reliable_confidence_threshold {
            ConfidenceClass::Ambiguous
        } else {
            ConfidenceClass::Reliable
        };

        let sr = contour[start_idx].sample_rate_hz;
        let note = NoteEvent::new(
            *next_id,
            start_sec,
            end_sec,
            sr,
            midi_center,
            confidence,
            avg_conf,
        );
        *next_id += 1;
        notes.push(note);
    };

    let mut i = 0usize;
    while i < contour.len() {
        let midi_opt = smoothed_midi[i];
        let is_ambig = frame_ambiguous.get(i).copied().unwrap_or(false);

        match (seg_start, midi_opt) {
            (None, Some(m)) => {
                seg_start = Some(i);
                seg_end = i;
                seg_pitches.clear();
                seg_confs.clear();
                seg_pitches.push(m);
                seg_confs.push(contour[i].confidence);
                seg_ambig_count = usize::from(is_ambig);
                gap_frames = 0;
                deviate_run = 0;
                running_median = m;
            }
            (None, None) => {}
            (Some(s), None) => {
                gap_frames += 1;
                if gap_frames > max_gap_frames {
                    flush_segment(
                        s,
                        seg_end,
                        &mut seg_pitches,
                        &seg_confs,
                        seg_ambig_count,
                        &mut notes,
                        &mut next_id,
                    );
                    seg_start = None;
                    gap_frames = 0;
                    deviate_run = 0;
                }
            }
            (Some(s), Some(m)) => {
                gap_frames = 0;
                if (m - running_median).abs() > config.split_threshold_semitones {
                    deviate_run += 1;
                    if deviate_run >= config.split_hold_frames {
                        // Split before the sustained pitch move started.
                        let split_point = i + 1 - deviate_run;
                        let prev_end = split_point.saturating_sub(1).max(s);
                        let keep_len = seg_pitches.len().saturating_sub(deviate_run - 1);
                        seg_pitches.truncate(keep_len);
                        seg_confs.truncate(keep_len);
                        flush_segment(
                            s,
                            prev_end,
                            &mut seg_pitches,
                            &seg_confs,
                            seg_ambig_count,
                            &mut notes,
                            &mut next_id,
                        );
                        // Restart new segment at `split_point`.
                        seg_start = None;
                        deviate_run = 0;
                        i = split_point;
                        continue;
                    }
                } else {
                    deviate_run = 0;
                }

                seg_end = i;
                seg_pitches.push(m);
                seg_confs.push(contour[i].confidence);
                if is_ambig {
                    seg_ambig_count += 1;
                }
                // Update running median periodically without changing vibrato stability.
                if seg_pitches.len() <= 15 || seg_pitches.len().is_multiple_of(5) {
                    let mut tmp = seg_pitches.clone();
                    tmp.sort_by(|a, b| a.total_cmp(b));
                    running_median = tmp[tmp.len() / 2];
                }
            }
        }
        i += 1;
    }

    if let Some(s) = seg_start {
        flush_segment(
            s,
            seg_end,
            &mut seg_pitches,
            &seg_confs,
            seg_ambig_count,
            &mut notes,
            &mut next_id,
        );
    }

    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_voice_scoring::midi_to_hz;

    #[test]
    fn sustained_vibrato_produces_single_note_event() {
        // PRD ANA-03: "A sustained note with vibrato appears as one target with an optional contour overlay."
        let sr = 48_000;
        let mut contour = Vec::new();
        for i in 0..150 {
            let t = i as f64 * 0.010;
            // 5.5 Hz vibrato with +/- 45 cents (+/- 0.45 semitones) around A3 (MIDI 57)
            let vibrato = 0.45 * (2.0 * std::f64::consts::PI * 5.5 * t).sin();
            let midi = 57.0 + vibrato;
            contour.push(PitchFrame {
                time_sec: t,
                frame_index: (t * f64::from(sr)) as i64,
                sample_rate_hz: sr,
                freq_hz: Some(midi_to_hz(midi)),
                midi: Some(midi),
                voicing: 0.95,
                confidence: 0.9,
                clipped: false,
            });
        }

        let notes = segment_contour_to_notes(
            &contour,
            &vec![false; contour.len()],
            SegmentationConfig::default(),
        );
        assert_eq!(
            notes.len(),
            1,
            "vibrato should stay one note, got {notes:?}"
        );
        assert!((notes[0].midi_center - 57.0).abs() < 0.15);
        assert_eq!(notes[0].confidence, ConfidenceClass::Reliable);
    }
}
