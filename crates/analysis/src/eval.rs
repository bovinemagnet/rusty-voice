//! Offline melody & vocal-range evaluation calculations and corpus manifest
//! schema aligned to PRD Section 9 definitions (Plan 3).
//!
//! Synthetic unit tests here verify metric arithmetic against hand-computed
//! examples; actual P0 release qualification requires running `eval_corpus`
//! against a singer-disjoint held-out human vocal corpus (30+ single-lead mixes
//! + 10+ challenge tracks).

use std::path::Path;

use rusty_voice_scoring::{NoteEvent, PitchFrame, RangeSummary, cents_error, midi_to_hz};
use serde::{Deserialize, Serialize};

/// Corpus partition ensuring singer-disjoint tuning vs held-out evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CorpusSplit {
    Tuning,
    Evaluation,
}

/// Track category in the evaluation corpus manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CorpusCategory {
    SingleLeadMix,
    ChallengeHarmonyOrInstrumental,
    IsolatedVocal,
}

/// Ground-truth 10 ms frame annotation for evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnnotatedFrame {
    pub time_sec: f64,
    /// Ground-truth lead vocal MIDI pitch, or `None` when non-vocal / rest.
    pub lead_midi: Option<f64>,
    /// True if frame is explicitly non-vocal (e.g. instrumental intro or solo).
    pub non_vocal: bool,
}

/// Ground-truth sustained range endpoints for a track (MIDI).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExpectedSustainedRange {
    pub low_midi: f64,
    pub high_midi: f64,
}

/// Rights, provenance, split, and annotation entry for one corpus audio track.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusTrackEntry {
    pub id: String,
    pub singer_id: String,
    pub audio_rel_path: String,
    pub sha256: String,
    pub license: String,
    pub provenance: String,
    pub split: CorpusSplit,
    pub category: CorpusCategory,
    pub expected_sustained_range: Option<ExpectedSustainedRange>,
    pub annotations: Vec<AnnotatedFrame>,
}

/// Top-level corpus manifest stored alongside rights-cleared audio assets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusManifest {
    pub schema_version: u32,
    pub description: String,
    pub tracks: Vec<CorpusTrackEntry>,
}

impl CorpusManifest {
    /// Validates manifest presence, non-empty track list, singer-disjoint splits,
    /// non-empty annotations, provenance/license fields, valid 64-hex SHA-256 format,
    /// and existence of every referenced audio file on disk. Fails cleanly when
    /// assets or annotations are missing so the runner never reports an empty success (Plan 3).
    pub fn validate_assets(&self, corpus_root: &Path) -> Result<(), String> {
        if self.tracks.is_empty() {
            return Err("corpus manifest contains zero tracks".into());
        }
        let mut tuning_singers = std::collections::HashSet::new();
        let mut eval_singers = std::collections::HashSet::new();
        for t in &self.tracks {
            if t.id.trim().is_empty() || t.singer_id.trim().is_empty() {
                return Err("corpus track must specify non-empty id and singer_id".into());
            }
            if t.license.trim().is_empty() || t.provenance.trim().is_empty() {
                return Err(format!(
                    "track '{}' must include non-empty license and provenance",
                    t.id
                ));
            }
            if t.sha256.len() != 64 || !t.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!(
                    "track '{}' has invalid sha256 '{}' (expected 64 hex characters)",
                    t.id, t.sha256
                ));
            }
            if t.annotations.is_empty() {
                return Err(format!(
                    "track '{}' has empty annotations; refusing to evaluate unannotated audio",
                    t.id
                ));
            }
            match t.split {
                CorpusSplit::Tuning => {
                    tuning_singers.insert(t.singer_id.as_str());
                }
                CorpusSplit::Evaluation => {
                    eval_singers.insert(t.singer_id.as_str());
                }
            }
            let full = corpus_root.join(&t.audio_rel_path);
            if !full.is_file() {
                return Err(format!(
                    "missing required corpus asset '{}' for track '{}'",
                    full.display(),
                    t.id
                ));
            }
        }
        let overlap: Vec<&&str> = tuning_singers.intersection(&eval_singers).collect();
        if !overlap.is_empty() {
            return Err(format!(
                "corpus tuning and evaluation splits are not singer-disjoint: {overlap:?}"
            ));
        }
        Ok(())
    }
}

/// Per-track and aggregate PRD Section 9 evaluation metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackEvalMetrics {
    /// Fraction of voiced ground-truth frames whose raw pitch estimate is within ±50 cents.
    pub live_pitch_accuracy: Option<f64>,
    /// Fraction of accepted (`is_eligible`) target frames matching ground truth within ±50 cents.
    pub accepted_melody_precision: Option<f64>,
    /// Fraction of ground-truth lead-vocal frames covered by an accepted target within ±50 cents.
    pub accepted_melody_coverage: Option<f64>,
    /// Fraction of explicitly non-vocal frames falsely covered by an accepted target.
    pub non_vocal_false_target_rate: Option<f64>,
    /// Fraction of voiced ground-truth frames where accepted target has an octave error (1100–1300 cents).
    pub octave_error_rate: Option<f64>,
    /// Max absolute semitone error across sustained low/high endpoints (`None` if withheld or unannotated).
    pub sustained_range_endpoint_error_semitones: Option<f64>,
    /// True if track had an expected sustained range AND was withheld/missing in prediction.
    pub range_withheld: bool,
}

/// Evaluates predicted contour, accepted notes, and range summary against ground-truth annotations.
#[must_use]
pub fn evaluate_track(
    annotations: &[AnnotatedFrame],
    expected_range: Option<ExpectedSustainedRange>,
    predicted_contour: &[PitchFrame],
    predicted_notes: &[NoteEvent],
    predicted_range: &RangeSummary,
) -> TrackEvalMetrics {
    let mut gt_voiced = 0usize;
    let mut contour_hits = 0usize;

    let mut accepted_covered_frames = 0usize;
    let mut accepted_correct_frames = 0usize;
    let mut gt_covered_correct = 0usize;
    let mut octave_errors = 0usize;

    let mut gt_non_vocal = 0usize;
    let mut non_vocal_false_targets = 0usize;

    let accepted_notes: Vec<&NoteEvent> =
        predicted_notes.iter().filter(|n| n.is_eligible()).collect();

    for ann in annotations {
        // Find nearest contour frame within 15 ms.
        let nearest_contour = predicted_contour
            .iter()
            .min_by(|a, b| {
                (a.time_sec - ann.time_sec)
                    .abs()
                    .total_cmp(&(b.time_sec - ann.time_sec).abs())
            })
            .filter(|f| (f.time_sec - ann.time_sec).abs() <= 0.015);

        let active_note = accepted_notes
            .iter()
            .find(|n| ann.time_sec >= n.start_sec && ann.time_sec <= n.end_sec);

        if active_note.is_some() {
            accepted_covered_frames += 1;
        }

        if let Some(gt_midi) = ann.lead_midi {
            gt_voiced += 1;
            let gt_hz = midi_to_hz(gt_midi);

            if let Some(cf) = nearest_contour
                && let Some(pred_hz) = cf.freq_hz
                && let Some(err) = cents_error(pred_hz, gt_hz)
                && err.abs() <= 50.0
            {
                contour_hits += 1;
            }

            if let Some(note) = active_note {
                let err_cents = (note.midi_center - gt_midi).abs() * 100.0;
                if err_cents <= 50.0 {
                    accepted_correct_frames += 1;
                    gt_covered_correct += 1;
                } else if (1100.0..=1300.0).contains(&err_cents) {
                    octave_errors += 1;
                }
            }
        } else if ann.non_vocal {
            gt_non_vocal += 1;
            if active_note.is_some() {
                non_vocal_false_targets += 1;
            }
        }
    }

    let (sustained_range_endpoint_error_semitones, range_withheld) = match expected_range {
        Some(exp) => match (
            &predicted_range.sustained_low,
            &predicted_range.sustained_high,
        ) {
            (Some(lo), Some(hi)) => {
                let err = (lo.midi - exp.low_midi)
                    .abs()
                    .max((hi.midi - exp.high_midi).abs());
                (Some(err), false)
            }
            _ => (None, true),
        },
        None => (None, false),
    };

    TrackEvalMetrics {
        live_pitch_accuracy: (gt_voiced > 0).then(|| contour_hits as f64 / gt_voiced as f64),
        accepted_melody_precision: (accepted_covered_frames > 0)
            .then(|| accepted_correct_frames as f64 / accepted_covered_frames as f64),
        accepted_melody_coverage: (gt_voiced > 0)
            .then(|| gt_covered_correct as f64 / gt_voiced as f64),
        non_vocal_false_target_rate: (gt_non_vocal > 0)
            .then(|| non_vocal_false_targets as f64 / gt_non_vocal as f64),
        octave_error_rate: (gt_voiced > 0).then(|| octave_errors as f64 / gt_voiced as f64),
        sustained_range_endpoint_error_semitones,
        range_withheld,
    }
}

/// Computes fraction of eligible tracks whose sustained range endpoints are within
/// `max_semitone_error`, explicitly including withheld eligible tracks in the denominator (Plan 3).
#[must_use]
pub fn sustained_range_pass_rate(
    track_metrics: &[TrackEvalMetrics],
    max_semitone_error: f64,
) -> Option<f64> {
    let eligible: Vec<&TrackEvalMetrics> = track_metrics
        .iter()
        .filter(|m| m.sustained_range_endpoint_error_semitones.is_some() || m.range_withheld)
        .collect();
    if eligible.is_empty() {
        return None;
    }
    let passed = eligible
        .iter()
        .filter(|m| {
            !m.range_withheld
                && m.sustained_range_endpoint_error_semitones
                    .is_some_and(|e| e <= max_semitone_error)
        })
        .count();
    Some(passed as f64 / eligible.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_voice_scoring::{ConfidenceClass, compute_range_summary};

    #[test]
    fn hand_computed_evaluation_metrics_match_prd_definitions() {
        // 4 ground-truth voiced frames (t=0.1..0.4) at MIDI 60.0 + 2 non-vocal frames (t=1.0, 1.1).
        let annotations = vec![
            AnnotatedFrame {
                time_sec: 0.10,
                lead_midi: Some(60.0),
                non_vocal: false,
            },
            AnnotatedFrame {
                time_sec: 0.20,
                lead_midi: Some(60.0),
                non_vocal: false,
            },
            AnnotatedFrame {
                time_sec: 0.30,
                lead_midi: Some(60.0),
                non_vocal: false,
            },
            AnnotatedFrame {
                time_sec: 0.40,
                lead_midi: Some(60.0),
                non_vocal: false,
            },
            AnnotatedFrame {
                time_sec: 1.00,
                lead_midi: None,
                non_vocal: true,
            },
            AnnotatedFrame {
                time_sec: 1.10,
                lead_midi: None,
                non_vocal: true,
            },
        ];

        // Contour gets 3/4 voiced frames within 50 cents -> live_pitch_accuracy = 0.75.
        let contour = vec![
            PitchFrame {
                time_sec: 0.10,
                frame_index: 4800,
                sample_rate_hz: 48_000,
                freq_hz: Some(midi_to_hz(60.1)),
                midi: Some(60.1),
                voicing: 0.9,
                confidence: 0.9,
                clipped: false,
            },
            PitchFrame {
                time_sec: 0.20,
                frame_index: 9600,
                sample_rate_hz: 48_000,
                freq_hz: Some(midi_to_hz(59.8)),
                midi: Some(59.8),
                voicing: 0.9,
                confidence: 0.9,
                clipped: false,
            },
            PitchFrame {
                time_sec: 0.30,
                frame_index: 14400,
                sample_rate_hz: 48_000,
                freq_hz: Some(midi_to_hz(60.0)),
                midi: Some(60.0),
                voicing: 0.9,
                confidence: 0.9,
                clipped: false,
            },
            PitchFrame {
                time_sec: 0.40,
                frame_index: 19200,
                sample_rate_hz: 48_000,
                freq_hz: Some(midi_to_hz(72.0)),
                midi: Some(72.0),
                voicing: 0.9,
                confidence: 0.9,
                clipped: false,
            },
        ];

        // Accepted notes cover:
        // - 0.05..0.25 at MIDI 60.0 -> covers t=0.10, 0.20 correctly (2 hits)
        // - 0.35..0.45 at MIDI 72.0 -> covers t=0.40 with +1200 cent octave error (1 octave error)
        // - 0.95..1.05 at MIDI 60.0 -> falsely covers non-vocal t=1.00 (1 false target out of 2 non-vocal)
        // Total accepted_covered_frames = 4 (0.10, 0.20, 0.40, 1.00); correct = 2 -> precision = 2/4 = 0.50
        // Coverage of 4 gt_voiced frames = 2/4 = 0.50; octave_error_rate = 1/4 = 0.25
        // Non-vocal false target rate = 1/2 = 0.50.
        let notes = vec![
            NoteEvent::new(1, 0.05, 0.25, 48_000, 60.0, ConfidenceClass::Reliable, 0.95),
            NoteEvent::new(2, 0.35, 0.45, 48_000, 72.0, ConfidenceClass::Reliable, 0.95),
            NoteEvent::new(3, 0.95, 1.05, 48_000, 60.0, ConfidenceClass::Reliable, 0.95),
        ];
        let range = compute_range_summary(&notes);
        let expected_range = Some(ExpectedSustainedRange {
            low_midi: 60.0,
            high_midi: 60.0,
        });

        let metrics = evaluate_track(&annotations, expected_range, &contour, &notes, &range);
        assert!((metrics.live_pitch_accuracy.unwrap() - 0.75).abs() < 1e-9);
        assert!((metrics.accepted_melody_precision.unwrap() - 0.50).abs() < 1e-9);
        assert!((metrics.accepted_melody_coverage.unwrap() - 0.50).abs() < 1e-9);
        assert!((metrics.non_vocal_false_target_rate.unwrap() - 0.50).abs() < 1e-9);
        assert!((metrics.octave_error_rate.unwrap() - 0.25).abs() < 1e-9);
        // None of the short 0.20s notes reached >=250ms sustained -> range_withheld = true!
        assert!(metrics.range_withheld);

        // Withheld track MUST stay in denominator: 1 passed + 1 withheld -> 50% pass rate!
        let passing = TrackEvalMetrics {
            sustained_range_endpoint_error_semitones: Some(0.5),
            range_withheld: false,
            ..metrics.clone()
        };
        assert!((sustained_range_pass_rate(&[metrics, passing], 1.0).unwrap() - 0.50).abs() < 1e-9);
    }

    #[test]
    fn corpus_manifest_fails_when_empty_or_missing_assets() {
        let empty = CorpusManifest {
            schema_version: 1,
            description: "empty".into(),
            tracks: Vec::new(),
        };
        assert!(empty.validate_assets(Path::new(".")).is_err());

        let missing_asset = CorpusManifest {
            schema_version: 1,
            description: "missing".into(),
            tracks: vec![CorpusTrackEntry {
                id: "t1".into(),
                singer_id: "s1".into(),
                audio_rel_path: "does_not_exist.wav".into(),
                sha256: "abc".into(),
                license: "CC0".into(),
                provenance: "test".into(),
                split: CorpusSplit::Evaluation,
                category: CorpusCategory::SingleLeadMix,
                expected_sustained_range: None,
                annotations: Vec::new(),
            }],
        };
        assert!(missing_asset.validate_assets(Path::new(".")).is_err());
    }
}
