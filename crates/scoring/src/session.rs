//! Deterministic phrase scoring and coaching feedback (SCO-01, Section 6).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{AttemptFault, Difficulty, NoteEvent};
use crate::onset::OnsetSummary;
use crate::pitch_math::{cents_error, midi_to_hz, midi_to_note_name};

/// Maximum edge trim on each end of a note (60 ms).
pub const MAX_EDGE_TRIM_SEC: f64 = 0.060;
/// Fractional edge trim on each end of a note (15%).
pub const EDGE_TRIM_FRACTION: f64 = 0.15;

/// A single calibrated singer pitch observation mapped onto the song timeline.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SingerSample {
    /// Calibrated position in the song timeline in seconds.
    pub time_sec: f64,
    /// Duration represented by this sample in seconds (e.g. hop size 0.010 s).
    pub duration_sec: f64,
    /// Detected fundamental frequency in Hz, or `None` if unvoiced/silent.
    pub freq_hz: Option<f64>,
    /// True if microphone input was working and valid during this sample.
    pub input_valid: bool,
    /// True if clipping was detected during this frame.
    pub clipped: bool,
}

/// Configuration for scoring a phrase or attempt.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScoringConfig {
    pub difficulty: Difficulty,
    pub semitone_shift: i8,
    /// Optional time range `[start_sec, end_sec]` to score (e.g. A–B loop).
    pub phrase_window_sec: Option<(f64, f64)>,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            difficulty: Difficulty::Standard,
            semitone_shift: 0,
            phrase_window_sec: None,
        }
    }
}

/// Per-note scoring detail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteScoreDetail {
    pub note_id: u64,
    pub target_midi: f64,
    pub target_name: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub eligible_sec: f64,
    pub voiced_sec: f64,
    pub hit_sec: f64,
    pub median_cents_error: Option<f64>,
    pub time_outside_tolerance_sec: f64,
}

/// Actionable coaching prompt backed by repeated evidence (Section 6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoachingPrompt {
    pub message: String,
    pub replay_sec: f64,
    pub target_note_name: String,
    pub median_cents: f64,
    pub occurrences: usize,
}

/// Aggregated phrase score and coaching summary (SCO-01, Section 6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhraseScoreSummary {
    /// Eligible target time `E` in seconds.
    pub eligible_sec: f64,
    /// Voiced time `V` during eligible targets in seconds.
    pub voiced_sec: f64,
    /// Hit time `H` within tolerance in seconds.
    pub hit_sec: f64,
    /// `H / V` (unavailable / `None` when `V == 0`).
    pub pitch_accuracy: Option<f64>,
    /// `V / E` (unavailable / `None` when `E == 0`).
    pub coverage: Option<f64>,
    /// `100 * H / E` (unavailable / `None` when `E == 0`; `Some(0.0)` when `E > 0 && V == 0`).
    pub overall_score: Option<f64>,
    /// Median signed error in cents across voiced eligible samples (+ sharp, - flat).
    pub median_cents_bias: Option<f64>,
    pub note_details: Vec<NoteScoreDetail>,
    pub missed_notes: Vec<NoteScoreDetail>,
    pub coaching_prompts: Vec<CoachingPrompt>,
    pub strongest_phrase_sec: Option<(f64, f64)>,
    pub largest_repeatable_error: Option<CoachingPrompt>,
    pub incomplete: bool,
    pub unscored: bool,
    pub faults: Vec<AttemptFault>,
    /// Phrase-entry timing, kept separate from the pitch figures above.
    /// `score_phrase` leaves it `None`; callers fill it from `score_onsets`.
    #[serde(default)]
    pub timing: Option<OnsetSummary>,
}

/// Computes the trimmed eligible `[start, end]` window for a note:
/// excludes the first and last `min(60 ms, 15% of note duration)` (Section 6).
#[must_use]
pub fn trimmed_note_window(note: &NoteEvent) -> Option<(f64, f64)> {
    if !note.is_eligible() {
        return None;
    }
    let dur = note.duration_sec();
    let trim = MAX_EDGE_TRIM_SEC.min(EDGE_TRIM_FRACTION * dur);
    let start = note.start_sec + trim;
    let end = note.end_sec - trim;
    if end > start {
        Some((start, end))
    } else {
        None
    }
}

/// Deterministically scores a singer's calibrated samples against target notes.
#[must_use]
pub fn score_phrase(
    notes: &[NoteEvent],
    samples: &[SingerSample],
    config: ScoringConfig,
    faults: &[AttemptFault],
) -> PhraseScoreSummary {
    let unscored = faults.contains(&AttemptFault::MicrophoneDenied);
    let incomplete = faults.iter().any(|f| {
        matches!(
            f,
            AttemptFault::DeviceLoss | AttemptFault::StreamDiscontinuity
        )
    });

    if unscored {
        return PhraseScoreSummary {
            eligible_sec: 0.0,
            voiced_sec: 0.0,
            hit_sec: 0.0,
            pitch_accuracy: None,
            coverage: None,
            overall_score: None,
            median_cents_bias: None,
            note_details: Vec::new(),
            missed_notes: Vec::new(),
            coaching_prompts: Vec::new(),
            strongest_phrase_sec: None,
            largest_repeatable_error: None,
            incomplete,
            unscored: true,
            faults: faults.to_vec(),
            timing: None,
        };
    }

    let tolerance = config.difficulty.tolerance_cents();
    let mut eligible_sec = 0.0;
    let mut voiced_sec = 0.0;
    let mut hit_sec = 0.0;
    let mut all_cents_errors: Vec<f64> = Vec::new();
    let mut note_details: Vec<NoteScoreDetail> = Vec::new();

    // Filter and clip eligible notes to the phrase window if provided.
    let mut active_notes: Vec<(&NoteEvent, f64, f64)> = Vec::new();
    for note in notes {
        let Some((trim_start, trim_end)) = trimmed_note_window(note) else {
            continue;
        };
        let (win_start, win_end) = match config.phrase_window_sec {
            Some((ps, pe)) => (trim_start.max(ps), trim_end.min(pe)),
            None => (trim_start, trim_end),
        };
        if win_end > win_start {
            active_notes.push((note, win_start, win_end));
        }
    }

    for (note, win_start, win_end) in active_notes {
        let note_eligible = win_end - win_start;
        let target_midi = note.shifted_midi(config.semitone_shift);
        let target_hz = midi_to_hz(target_midi);
        let mut note_voiced = 0.0;
        let mut note_hit = 0.0;
        let mut note_errors: Vec<f64> = Vec::new();

        for s in samples {
            if !s.input_valid || s.duration_sec <= 0.0 {
                continue;
            }
            let s_start = s.time_sec;
            let s_end = s.time_sec + s.duration_sec;
            let overlap = (s_end.min(win_end) - s_start.max(win_start)).max(0.0);
            if overlap <= 0.0 {
                continue;
            }
            if let Some(hz) = s.freq_hz
                && let Some(err) = cents_error(hz, target_hz)
            {
                note_voiced += overlap;
                note_errors.push(err);
                all_cents_errors.push(err);
                if err.abs() <= tolerance {
                    note_hit += overlap;
                }
            }
        }

        // Clamp voiced/hit to note_eligible in case of slight overlapping sample hops.
        note_voiced = note_voiced.min(note_eligible);
        note_hit = note_hit.min(note_voiced);

        eligible_sec += note_eligible;
        voiced_sec += note_voiced;
        hit_sec += note_hit;

        let median_err = median(&mut note_errors);
        let outside_sec = (note_eligible - note_hit).max(0.0);

        note_details.push(NoteScoreDetail {
            note_id: note.id,
            target_midi,
            target_name: midi_to_note_name(target_midi),
            start_sec: note.start_sec,
            end_sec: note.end_sec,
            eligible_sec: note_eligible,
            voiced_sec: note_voiced,
            hit_sec: note_hit,
            median_cents_error: median_err,
            time_outside_tolerance_sec: outside_sec,
        });
    }

    let pitch_accuracy = if voiced_sec > 0.0 {
        Some((hit_sec / voiced_sec).clamp(0.0, 1.0))
    } else {
        None
    };
    let coverage = if eligible_sec > 0.0 {
        Some((voiced_sec / eligible_sec).clamp(0.0, 1.0))
    } else {
        None
    };
    let overall_score = if eligible_sec > 0.0 {
        Some((100.0 * hit_sec / eligible_sec).clamp(0.0, 100.0))
    } else {
        None
    };

    let median_cents_bias = median(&mut all_cents_errors);

    let missed_notes: Vec<NoteScoreDetail> = note_details
        .iter()
        .filter(|n| n.eligible_sec > 0.0 && (n.hit_sec / n.eligible_sec) < 0.5)
        .cloned()
        .collect();

    let strongest_phrase_sec = note_details
        .iter()
        .filter(|n| n.eligible_sec > 0.0 && (n.hit_sec / n.eligible_sec) >= 0.75)
        .max_by(|a, b| {
            let score_a = a.hit_sec / a.eligible_sec;
            let score_b = b.hit_sec / b.eligible_sec;
            score_a
                .total_cmp(&score_b)
                .then_with(|| a.eligible_sec.total_cmp(&b.eligible_sec))
        })
        .map(|n| (n.start_sec, n.end_sec));

    let coaching_prompts = build_coaching_prompts(&note_details, tolerance);
    let largest_repeatable_error = coaching_prompts.first().cloned();

    PhraseScoreSummary {
        eligible_sec,
        voiced_sec,
        hit_sec,
        pitch_accuracy,
        coverage,
        overall_score,
        median_cents_bias,
        note_details,
        missed_notes,
        coaching_prompts,
        strongest_phrase_sec,
        largest_repeatable_error,
        incomplete,
        unscored: false,
        faults: faults.to_vec(),
        timing: None,
    }
}

fn build_coaching_prompts(
    details: &[NoteScoreDetail],
    tolerance_cents: f64,
) -> Vec<CoachingPrompt> {
    let mut by_note: BTreeMap<String, Vec<&NoteScoreDetail>> = BTreeMap::new();
    for d in details {
        if let Some(med) = d.median_cents_error
            && med.abs() > tolerance_cents
        {
            by_note.entry(d.target_name.clone()).or_default().push(d);
        }
    }

    let mut prompts: Vec<CoachingPrompt> = Vec::new();
    for (note_name, group) in by_note {
        // PRD Section 6: "Require repeated evidence for a trend."
        if group.len() < 2 {
            continue;
        }
        let mut errs: Vec<f64> = group.iter().filter_map(|d| d.median_cents_error).collect();
        let Some(med) = median(&mut errs) else {
            continue;
        };
        if med.abs() <= tolerance_cents {
            continue;
        }
        // Check directional consistency (majority share the same sign as median).
        let same_dir = errs.iter().filter(|e| e.signum() == med.signum()).count();
        if same_dir * 2 < errs.len() {
            continue;
        }
        let direction = if med < 0.0 { "flat" } else { "sharp" };
        let replay_sec = group
            .iter()
            .max_by(|a, b| {
                a.time_outside_tolerance_sec
                    .total_cmp(&b.time_outside_tolerance_sec)
            })
            .map_or(0.0, |d| d.start_sec);

        let mins = (replay_sec / 60.0).floor() as u32;
        let secs = (replay_sec % 60.0).floor() as u32;
        let count_word = match group.len() {
            2 => "two".to_string(),
            3 => "three".to_string(),
            n => n.to_string(),
        };
        let message = format!(
            "The last {} {}s averaged {:.0} cents {}. Replay at {:02}:{:02}.",
            count_word,
            note_name,
            med.abs(),
            direction,
            mins,
            secs
        );
        prompts.push(CoachingPrompt {
            message,
            replay_sec,
            target_note_name: note_name,
            median_cents: med,
            occurrences: group.len(),
        });
    }

    prompts.sort_by(|a, b| {
        b.median_cents
            .abs()
            .total_cmp(&a.median_cents.abs())
            .then_with(|| b.occurrences.cmp(&a.occurrences))
    });
    prompts
}

/// Detects probable playback leakage when the microphone tracks the guide melody
/// during a listen-only test (PRD Section 6).
#[must_use]
pub fn detect_playback_leakage(
    guide_notes: &[NoteEvent],
    mic_samples: &[SingerSample],
    semitone_shift: i8,
) -> bool {
    let summary = score_phrase(
        guide_notes,
        mic_samples,
        ScoringConfig {
            difficulty: Difficulty::Beginner,
            semitone_shift,
            phrase_window_sec: None,
        },
        &[],
    );
    // If the mic tracks >= 40% of the guide with >= 60% accuracy during listen-only,
    // speaker playback is very likely leaking into the microphone.
    summary.eligible_sec >= 1.0
        && summary.coverage.is_some_and(|c| c >= 0.40)
        && summary.pitch_accuracy.is_some_and(|a| a >= 0.60)
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[mid])
    } else {
        Some(0.5 * (values[mid - 1] + values[mid]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ConfidenceClass;

    #[test]
    fn prd_worked_scoring_example() {
        // PRD Section 6:
        // 10 eligible seconds, 8 voiced, 6 in tune -> 75% accuracy, 80% coverage, 60/100 overall.
        // Build a single 10.12s note so trimming 0.06s on both sides leaves exactly 10.0s eligible.
        let note = NoteEvent::new(
            1,
            0.0,
            10.12,
            48_000,
            57.0, // A3 = 220 Hz
            ConfidenceClass::Reliable,
            0.95,
        );
        let mut samples = Vec::new();
        // 0.06..6.06: 6.0s in tune (220 Hz)
        for i in 0..600 {
            samples.push(SingerSample {
                time_sec: 0.06 + (i as f64) * 0.01,
                duration_sec: 0.01,
                freq_hz: Some(220.0),
                input_valid: true,
                clipped: false,
            });
        }
        // 6.06..8.06: 2.0s out of tune (235 Hz, ~+114 cents)
        for i in 0..200 {
            samples.push(SingerSample {
                time_sec: 6.06 + (i as f64) * 0.01,
                duration_sec: 0.01,
                freq_hz: Some(235.0),
                input_valid: true,
                clipped: false,
            });
        }
        // 8.06..10.06: 2.0s silent
        for i in 0..200 {
            samples.push(SingerSample {
                time_sec: 8.06 + (i as f64) * 0.01,
                duration_sec: 0.01,
                freq_hz: None,
                input_valid: true,
                clipped: false,
            });
        }

        let summary = score_phrase(&[note], &samples, ScoringConfig::default(), &[]);
        assert!((summary.eligible_sec - 10.0).abs() < 1e-6);
        assert!((summary.voiced_sec - 8.0).abs() < 1e-6);
        assert!((summary.hit_sec - 6.0).abs() < 1e-6);
        assert!((summary.pitch_accuracy.unwrap() - 0.75).abs() < 1e-6);
        assert!((summary.coverage.unwrap() - 0.80).abs() < 1e-6);
        assert!((summary.overall_score.unwrap() - 60.0).abs() < 1e-4);
    }

    #[test]
    fn mandatory_regression_silence_and_denied_mic() {
        let note = NoteEvent::new(1, 0.0, 2.0, 48_000, 57.0, ConfidenceClass::Reliable, 0.9);
        // Silent singer with valid microphone -> zero coverage, zero overall, unavailable accuracy.
        let silent_samples = vec![SingerSample {
            time_sec: 0.0,
            duration_sec: 2.0,
            freq_hz: None,
            input_valid: true,
            clipped: false,
        }];
        let s = score_phrase(
            std::slice::from_ref(&note),
            &silent_samples,
            ScoringConfig::default(),
            &[],
        );
        assert!(s.eligible_sec > 0.0);
        assert_eq!(s.voiced_sec, 0.0);
        assert_eq!(s.coverage, Some(0.0));
        assert_eq!(s.overall_score, Some(0.0));
        assert!(s.pitch_accuracy.is_none());

        // Denied microphone -> unscored.
        let denied = score_phrase(
            &[note],
            &[],
            ScoringConfig::default(),
            &[AttemptFault::MicrophoneDenied],
        );
        assert!(denied.unscored);
        assert!(denied.overall_score.is_none());
        assert!(denied.coverage.is_none());
    }

    #[test]
    fn coaching_prompt_requires_repeated_evidence() {
        // Three E4 notes (MIDI 64, ~329.63 Hz) sung ~42 cents flat (~321.7 Hz).
        let e4_midi = 64.0;
        let flat_hz = midi_to_hz(e4_midi - 0.42);
        let notes = vec![
            NoteEvent::new(
                1,
                10.0,
                11.0,
                48_000,
                e4_midi,
                ConfidenceClass::Reliable,
                0.9,
            ),
            NoteEvent::new(
                2,
                40.0,
                41.0,
                48_000,
                e4_midi,
                ConfidenceClass::Reliable,
                0.9,
            ),
            NoteEvent::new(
                3,
                74.0,
                75.5,
                48_000,
                e4_midi,
                ConfidenceClass::Reliable,
                0.9,
            ),
        ];
        let mut samples = Vec::new();
        for n in &notes {
            let mut t = n.start_sec;
            while t < n.end_sec {
                samples.push(SingerSample {
                    time_sec: t,
                    duration_sec: 0.01,
                    freq_hz: Some(flat_hz),
                    input_valid: true,
                    clipped: false,
                });
                t += 0.01;
            }
        }
        let summary = score_phrase(&notes, &samples, ScoringConfig::default(), &[]);
        assert_eq!(summary.coaching_prompts.len(), 1);
        let prompt = &summary.coaching_prompts[0];
        assert_eq!(prompt.target_note_name, "E4");
        assert!(prompt.message.contains("three E4s"));
        assert!(prompt.message.contains("42 cents flat"));
        assert!(prompt.message.contains("01:14"));
    }

    #[test]
    fn ambiguous_notes_and_excluded_notes_are_not_scored() {
        let notes = vec![
            NoteEvent::new(1, 0.0, 2.0, 48_000, 57.0, ConfidenceClass::Ambiguous, 0.4),
            NoteEvent {
                excluded: true,
                ..NoteEvent::new(2, 2.0, 4.0, 48_000, 57.0, ConfidenceClass::Reliable, 0.9)
            },
        ];
        let summary = score_phrase(&notes, &[], ScoringConfig::default(), &[]);
        assert_eq!(summary.eligible_sec, 0.0);
        assert!(summary.overall_score.is_none());
    }

    #[test]
    fn boundary_trimming_uses_min_of_60ms_and_15_percent() {
        // Short 200ms note -> 15% = 30ms trimmed from each side -> 140ms eligible.
        let short = NoteEvent::new(1, 1.0, 1.2, 48_000, 57.0, ConfidenceClass::Reliable, 0.9);
        let (s, e) = trimmed_note_window(&short).unwrap();
        assert!((s - 1.03).abs() < 1e-9);
        assert!((e - 1.17).abs() < 1e-9);

        // Long 1.0s note -> capped at 60ms trimmed from each side -> 880ms eligible.
        let long = NoteEvent::new(2, 2.0, 3.0, 48_000, 57.0, ConfidenceClass::Reliable, 0.9);
        let (s2, e2) = trimmed_note_window(&long).unwrap();
        assert!((s2 - 2.06).abs() < 1e-9);
        assert!((e2 - 2.94).abs() < 1e-9);
    }

    #[test]
    fn malformed_overlapping_and_octave_error_samples_are_handled_safely() {
        let note = NoteEvent::new(1, 0.0, 1.12, 48_000, 57.0, ConfidenceClass::Reliable, 0.95);
        // Zero denominator (no eligible notes) -> all ratios None.
        let empty = score_phrase(&[], &[], ScoringConfig::default(), &[]);
        assert!(empty.pitch_accuracy.is_none());
        assert!(empty.coverage.is_none());
        assert!(empty.overall_score.is_none());

        // Overlapping valid samples + malformed negative/zero/NaN samples must clamp safely to <= 1.0.
        let samples = vec![
            SingerSample {
                time_sec: 0.0,
                duration_sec: 1.5,
                freq_hz: Some(220.0),
                input_valid: true,
                clipped: false,
            },
            SingerSample {
                time_sec: 0.0,
                duration_sec: 1.5,
                freq_hz: Some(220.0),
                input_valid: true,
                clipped: false,
            },
            SingerSample {
                time_sec: 0.2,
                duration_sec: -0.5,
                freq_hz: Some(220.0),
                input_valid: true,
                clipped: false,
            },
            SingerSample {
                time_sec: 0.3,
                duration_sec: 0.5,
                freq_hz: Some(f64::NAN),
                input_valid: true,
                clipped: false,
            },
            SingerSample {
                time_sec: 0.4,
                duration_sec: 0.5,
                freq_hz: Some(0.0),
                input_valid: true,
                clipped: false,
            },
            SingerSample {
                time_sec: 0.4,
                duration_sec: 0.5,
                freq_hz: Some(220.0),
                input_valid: false,
                clipped: false,
            },
        ];
        let clamped = score_phrase(
            std::slice::from_ref(&note),
            &samples,
            ScoringConfig::default(),
            &[],
        );
        assert!(clamped.voiced_sec <= clamped.eligible_sec + 1e-9);
        assert!(clamped.coverage.unwrap() <= 1.0);
        assert!(clamped.pitch_accuracy.unwrap() <= 1.0);
        assert!(clamped.overall_score.unwrap() <= 100.0);

        // Octave error (440 Hz instead of 220 Hz = +1200 cents) must count as voiced miss, not hit.
        let octave_err = vec![SingerSample {
            time_sec: 0.06,
            duration_sec: 1.0,
            freq_hz: Some(440.0),
            input_valid: true,
            clipped: false,
        }];
        let oct = score_phrase(&[note], &octave_err, ScoringConfig::default(), &[]);
        assert_eq!(oct.hit_sec, 0.0);
        assert!(oct.voiced_sec > 0.99);
        assert_eq!(oct.pitch_accuracy, Some(0.0));
        assert!((oct.median_cents_bias.unwrap() - 1200.0).abs() < 1e-6);
    }
}
