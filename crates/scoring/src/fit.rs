use serde::{Deserialize, Serialize};

use crate::model::{ConfidenceClass, NoteEvent, VocalRange};

/// Minimum shift evaluated for automatic key recommendation (PRD Section 5 / PRA-03).
pub const MIN_SHIFT_SEMITONES: i8 = -6;
/// Maximum shift evaluated for automatic key recommendation (PRD Section 5 / PRA-03).
pub const MAX_SHIFT_SEMITONES: i8 = 6;
/// Minimum note duration in seconds to qualify for the sustained span (Section 5).
pub const SUSTAINED_MIN_SEC: f64 = 0.250;
/// Minimum reliable vocal seconds required for automatic fit recommendations (Section 5).
pub const MIN_RELIABLE_SECONDS_FOR_FIT: f64 = 5.0;
/// Minimum share of candidate vocal seconds that must be reliable for recommendations.
pub const MIN_RELIABLE_SHARE_FOR_FIT: f64 = 0.50;
/// Threshold of uncertain share above which results are flagged provisional.
pub const PROVISIONAL_UNCERTAIN_SHARE: f64 = 0.20;

/// An extreme note endpoint linked to a timestamp in the recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RangeEndpoint {
    pub midi: f64,
    pub timestamp_sec: f64,
    pub duration_sec: f64,
    pub is_brief: bool,
    pub note_id: u64,
}

/// Phrase demand summary relative to a singer's comfortable range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PhraseDemand {
    pub longest_continuous_excursion_sec: f64,
    pub total_time_above_sec: f64,
    pub total_time_below_sec: f64,
    pub repeated_high_notes: usize,
    pub repeated_low_notes: usize,
}

/// Song-level vocal range and confidence summary (PRD Section 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RangeSummary {
    pub detected_low: Option<RangeEndpoint>,
    pub detected_high: Option<RangeEndpoint>,
    pub sustained_low: Option<RangeEndpoint>,
    pub sustained_high: Option<RangeEndpoint>,
    pub typical_low_midi: Option<f64>,
    pub typical_high_midi: Option<f64>,
    pub reliable_duration_sec: f64,
    pub uncertain_duration_sec: f64,
    pub review_passage_count: usize,
}

/// A passage where the melody leaves the singer's comfortable range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Excursion {
    pub start_sec: f64,
    pub end_sec: f64,
    pub peak_midi: f64,
    pub semitones_outside: f64,
    pub is_above: bool,
}

/// Fit metrics for a single integer semitone shift.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShiftEvaluation {
    pub semitone_shift: i8,
    /// Fraction of eligible note duration inside `[low, high]` in `[0.0, 1.0]`.
    pub fit_ratio: f64,
    /// Duration-weighted semitone distance outside `[low, high]` (semitone-seconds / eligible_sec).
    pub weighted_outside_semitones: f64,
    pub eligible_duration_sec: f64,
    pub inside_duration_sec: f64,
    pub demand: PhraseDemand,
    pub excursions: Vec<Excursion>,
}

/// Full personal fit and transposition analysis (FIT-01, Section 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FitSummary {
    pub original: ShiftEvaluation,
    pub suggested: Option<ShiftEvaluation>,
    /// Equal-ranked nonzero alternatives when tied with `suggested`.
    pub alternatives: Vec<ShiftEvaluation>,
    pub all_shifts: Vec<ShiftEvaluation>,
    pub provisional: bool,
    pub withheld_reason: Option<String>,
}

/// Computes song-level range metrics (detected span, sustained span >= 250 ms,
/// duration-weighted 5th–95th percentile typical range, and confidence durations).
#[must_use]
pub fn compute_range_summary(notes: &[NoteEvent]) -> RangeSummary {
    let mut reliable_duration_sec = 0.0;
    let mut uncertain_duration_sec = 0.0;
    let mut review_passage_count = 0usize;

    let mut detected_low: Option<RangeEndpoint> = None;
    let mut detected_high: Option<RangeEndpoint> = None;
    let mut sustained_low: Option<RangeEndpoint> = None;
    let mut sustained_high: Option<RangeEndpoint> = None;
    let mut weighted_pitches: Vec<(f64, f64)> = Vec::new();

    for note in notes {
        if note.excluded || note.duration_sec() <= 0.0 {
            continue;
        }
        let dur = note.duration_sec();
        if note.is_eligible() {
            reliable_duration_sec += dur;
            weighted_pitches.push((note.midi_center, dur));

            let endpoint = RangeEndpoint {
                midi: note.midi_center,
                timestamp_sec: note.start_sec,
                duration_sec: dur,
                is_brief: dur < SUSTAINED_MIN_SEC,
                note_id: note.id,
            };

            if detected_low
                .as_ref()
                .is_none_or(|cur| endpoint.midi < cur.midi)
            {
                detected_low = Some(endpoint.clone());
            }
            if detected_high
                .as_ref()
                .is_none_or(|cur| endpoint.midi > cur.midi)
            {
                detected_high = Some(endpoint.clone());
            }

            if dur >= SUSTAINED_MIN_SEC {
                if sustained_low
                    .as_ref()
                    .is_none_or(|cur| endpoint.midi < cur.midi)
                {
                    sustained_low = Some(endpoint.clone());
                }
                if sustained_high
                    .as_ref()
                    .is_none_or(|cur| endpoint.midi > cur.midi)
                {
                    sustained_high = Some(endpoint);
                }
            }
        } else if note.confidence == ConfidenceClass::Ambiguous {
            uncertain_duration_sec += dur;
            review_passage_count += 1;
        }
    }

    let (typical_low_midi, typical_high_midi) = weighted_percentiles(&weighted_pitches, 0.05, 0.95);

    RangeSummary {
        detected_low,
        detected_high,
        sustained_low,
        sustained_high,
        typical_low_midi,
        typical_high_midi,
        reliable_duration_sec,
        uncertain_duration_sec,
        review_passage_count,
    }
}

fn weighted_percentiles(
    samples: &[(f64, f64)],
    low_q: f64,
    high_q: f64,
) -> (Option<f64>, Option<f64>) {
    if samples.is_empty() {
        return (None, None);
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total_weight: f64 = sorted.iter().map(|(_, w)| *w).sum();
    if total_weight <= 0.0 {
        return (None, None);
    }
    let pick = |q: f64| -> f64 {
        let target = q * total_weight;
        let mut acc = 0.0;
        for &(val, w) in &sorted {
            acc += w;
            if acc >= target {
                return val;
            }
        }
        sorted.last().map_or(0.0, |x| x.0)
    };
    (Some(pick(low_q)), Some(pick(high_q)))
}

/// Evaluates duration-weighted fit and excursions for a single semitone shift.
#[must_use]
pub fn evaluate_shift(
    notes: &[NoteEvent],
    range: VocalRange,
    semitone_shift: i8,
) -> ShiftEvaluation {
    let mut eligible_duration_sec = 0.0;
    let mut inside_duration_sec = 0.0;
    let mut weighted_outside_sum = 0.0;
    let mut demand = PhraseDemand::default();
    let mut excursions: Vec<Excursion> = Vec::new();

    let mut current_exc: Option<Excursion> = None;

    let mut sorted_eligible: Vec<&NoteEvent> = notes.iter().filter(|n| n.is_eligible()).collect();
    sorted_eligible.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

    for note in sorted_eligible {
        let dur = note.duration_sec();
        let shifted = note.shifted_midi(semitone_shift);
        eligible_duration_sec += dur;

        let outside = range.distance_outside(shifted);
        if outside == 0.0 {
            inside_duration_sec += dur;
            if let Some(exc) = current_exc.take() {
                let exc_dur = (exc.end_sec - exc.start_sec).max(0.0);
                if exc_dur > demand.longest_continuous_excursion_sec {
                    demand.longest_continuous_excursion_sec = exc_dur;
                }
                excursions.push(exc);
            }
        } else {
            weighted_outside_sum += outside * dur;
            let is_above = shifted > range.high_midi;
            if is_above {
                demand.total_time_above_sec += dur;
                demand.repeated_high_notes += 1;
            } else {
                demand.total_time_below_sec += dur;
                demand.repeated_low_notes += 1;
            }

            let can_merge = current_exc.as_ref().is_some_and(|exc| {
                exc.is_above == is_above && (note.start_sec - exc.end_sec) <= 0.35
            });

            if can_merge {
                if let Some(exc) = current_exc.as_mut() {
                    exc.end_sec = exc.end_sec.max(note.end_sec);
                    if outside > exc.semitones_outside {
                        exc.semitones_outside = outside;
                        exc.peak_midi = shifted;
                    }
                }
            } else {
                if let Some(exc) = current_exc.take() {
                    let exc_dur = (exc.end_sec - exc.start_sec).max(0.0);
                    if exc_dur > demand.longest_continuous_excursion_sec {
                        demand.longest_continuous_excursion_sec = exc_dur;
                    }
                    excursions.push(exc);
                }
                current_exc = Some(Excursion {
                    start_sec: note.start_sec,
                    end_sec: note.end_sec,
                    peak_midi: shifted,
                    semitones_outside: outside,
                    is_above,
                });
            }
        }
    }

    if let Some(exc) = current_exc.take() {
        let exc_dur = (exc.end_sec - exc.start_sec).max(0.0);
        if exc_dur > demand.longest_continuous_excursion_sec {
            demand.longest_continuous_excursion_sec = exc_dur;
        }
        excursions.push(exc);
    }

    let fit_ratio = if eligible_duration_sec > 0.0 {
        (inside_duration_sec / eligible_duration_sec).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let weighted_outside_semitones = if eligible_duration_sec > 0.0 {
        weighted_outside_sum / eligible_duration_sec
    } else {
        0.0
    };

    ShiftEvaluation {
        semitone_shift,
        fit_ratio,
        weighted_outside_semitones,
        eligible_duration_sec,
        inside_duration_sec,
        demand,
        excursions,
    }
}

/// Computes full personal fit and key transposition recommendations over `-6..=+6` semitones.
#[must_use]
pub fn compute_fit_summary(notes: &[NoteEvent], range: VocalRange) -> FitSummary {
    let range_summary = compute_range_summary(notes);
    let candidate_sec = range_summary.reliable_duration_sec + range_summary.uncertain_duration_sec;
    let reliable_share = if candidate_sec > 0.0 {
        range_summary.reliable_duration_sec / candidate_sec
    } else {
        0.0
    };
    let uncertain_share = if candidate_sec > 0.0 {
        range_summary.uncertain_duration_sec / candidate_sec
    } else {
        0.0
    };

    let all_shifts: Vec<ShiftEvaluation> = (MIN_SHIFT_SEMITONES..=MAX_SHIFT_SEMITONES)
        .map(|s| evaluate_shift(notes, range, s))
        .collect();

    let original = all_shifts
        .iter()
        .find(|s| s.semitone_shift == 0)
        .cloned()
        .unwrap_or_else(|| evaluate_shift(notes, range, 0));

    let withheld_reason = if range_summary.reliable_duration_sec < MIN_RELIABLE_SECONDS_FOR_FIT {
        Some(format!(
            "Fewer than {:.0} reliable vocal seconds ({:.1}s found); automatic recommendation withheld.",
            MIN_RELIABLE_SECONDS_FOR_FIT, range_summary.reliable_duration_sec
        ))
    } else if reliable_share < MIN_RELIABLE_SHARE_FOR_FIT {
        Some(format!(
            "Only {:.0}% of candidate vocal time is reliable (requires at least 50%).",
            reliable_share * 100.0
        ))
    } else {
        None
    };

    let provisional = uncertain_share >= PROVISIONAL_UNCERTAIN_SHARE;

    if withheld_reason.is_some() {
        return FitSummary {
            original,
            suggested: None,
            alternatives: Vec::new(),
            all_shifts,
            provisional,
            withheld_reason,
        };
    }

    const EPS: f64 = 1e-9;

    let mut ranked = all_shifts.clone();
    ranked.sort_by(|a, b| {
        // 1. Highest fit ratio
        let fit_diff = b.fit_ratio - a.fit_ratio;
        if fit_diff.abs() > EPS {
            return fit_diff.total_cmp(&0.0);
        }
        // 2. Lowest duration-weighted distance outside range
        let out_diff = a.weighted_outside_semitones - b.weighted_outside_semitones;
        if out_diff.abs() > EPS {
            return out_diff.total_cmp(&0.0);
        }
        // 3. Smallest absolute shift (automatically prefers 0 when tied)
        let abs_cmp = a.semitone_shift.abs().cmp(&b.semitone_shift.abs());
        if abs_cmp != std::cmp::Ordering::Equal {
            return abs_cmp;
        }
        // Deterministic tie break on sign (prefer negative before positive)
        a.semitone_shift.cmp(&b.semitone_shift)
    });

    let best = ranked[0].clone();
    let alternatives: Vec<ShiftEvaluation> = ranked
        .iter()
        .skip(1)
        .filter(|cand| {
            best.semitone_shift != 0
                && cand.semitone_shift != 0
                && (cand.fit_ratio - best.fit_ratio).abs() <= EPS
                && (cand.weighted_outside_semitones - best.weighted_outside_semitones).abs() <= EPS
                && cand.semitone_shift.abs() == best.semitone_shift.abs()
        })
        .cloned()
        .collect();

    FitSummary {
        original,
        suggested: Some(best),
        alternatives,
        all_shifts,
        provisional,
        withheld_reason: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pitch_math::parse_note_name;

    #[test]
    fn mandatory_regression_duration_weighted_fit() {
        // PRD Section 9:
        // "A melody with nine seconds at A3 and one at D4 gives 90% original fit for A2–C4.
        //  A -2 shift gives 100%."
        let range = VocalRange::new(
            parse_note_name("A2").unwrap(),
            parse_note_name("C4").unwrap(),
        )
        .unwrap();

        let notes = vec![
            NoteEvent::new(
                1,
                0.0,
                9.0,
                48_000,
                parse_note_name("A3").unwrap(),
                ConfidenceClass::Reliable,
                0.95,
            ),
            NoteEvent::new(
                2,
                9.0,
                10.0,
                48_000,
                parse_note_name("D4").unwrap(),
                ConfidenceClass::Reliable,
                0.95,
            ),
        ];

        let summary = compute_fit_summary(&notes, range);
        assert!(summary.withheld_reason.is_none());
        assert!((summary.original.fit_ratio - 0.90).abs() < 1e-9);
        let suggested = summary.suggested.expect("expected suggested shift");
        assert_eq!(suggested.semitone_shift, -2);
        assert!((suggested.fit_ratio - 1.0).abs() < 1e-9);
    }

    #[test]
    fn worked_example_b2_to_d4_and_g2_to_d4() {
        let range = VocalRange::new(
            parse_note_name("A2").unwrap(),
            parse_note_name("C4").unwrap(),
        )
        .unwrap();

        // B2 to D4 fits exactly at -2 semitones.
        let notes = vec![
            NoteEvent::new(
                1,
                0.0,
                3.0,
                48_000,
                parse_note_name("B2").unwrap(),
                ConfidenceClass::Reliable,
                0.9,
            ),
            NoteEvent::new(
                2,
                3.0,
                6.0,
                48_000,
                parse_note_name("D4").unwrap(),
                ConfidenceClass::Reliable,
                0.9,
            ),
        ];
        let fit = compute_fit_summary(&notes, range);
        assert_eq!(fit.suggested.as_ref().unwrap().semitone_shift, -2);
        assert!((fit.suggested.as_ref().unwrap().fit_ratio - 1.0).abs() < 1e-9);

        // G2 to D4 spans 19 semitones: no single key fits 100%.
        let wide_notes = vec![
            NoteEvent::new(
                1,
                0.0,
                3.0,
                48_000,
                parse_note_name("G2").unwrap(),
                ConfidenceClass::Reliable,
                0.9,
            ),
            NoteEvent::new(
                2,
                3.0,
                6.0,
                48_000,
                parse_note_name("D4").unwrap(),
                ConfidenceClass::Reliable,
                0.9,
            ),
        ];
        let wide_fit = compute_fit_summary(&wide_notes, range);
        assert!(wide_fit.suggested.as_ref().unwrap().fit_ratio < 1.0);
        assert!(!wide_fit.suggested.as_ref().unwrap().excursions.is_empty());
    }

    #[test]
    fn withholds_recommendation_when_insufficient_reliable_vocals() {
        let range = VocalRange::new(45.0, 60.0).unwrap();
        let short_notes = vec![NoteEvent::new(
            1,
            0.0,
            3.0,
            48_000,
            55.0,
            ConfidenceClass::Reliable,
            0.9,
        )];
        let fit = compute_fit_summary(&short_notes, range);
        assert!(fit.suggested.is_none());
        assert!(fit.withheld_reason.is_some());

        // Ambiguous > 50% of candidate vocal time also withholds.
        let mostly_ambiguous = vec![
            NoteEvent::new(1, 0.0, 6.0, 48_000, 55.0, ConfidenceClass::Reliable, 0.9),
            NoteEvent::new(2, 6.0, 14.0, 48_000, 58.0, ConfidenceClass::Ambiguous, 0.4),
        ];
        let fit2 = compute_fit_summary(&mostly_ambiguous, range);
        assert!(fit2.suggested.is_none());
        assert!(fit2.withheld_reason.is_some());
    }

    #[test]
    fn prefers_original_when_tied_and_reports_nonzero_alternatives() {
        let range = VocalRange::new(45.0, 60.0).unwrap();
        // Centered note E3 (52) fits at 0, +1, -1 equally -> must prefer 0.
        let centered = vec![NoteEvent::new(
            1,
            0.0,
            6.0,
            48_000,
            52.0,
            ConfidenceClass::Reliable,
            0.95,
        )];
        let fit = compute_fit_summary(&centered, range);
        assert_eq!(fit.suggested.as_ref().unwrap().semitone_shift, 0);
        assert!(fit.alternatives.is_empty());

        // Notes symmetrically outside range by 1 semitone on both ends:
        // Low = 44 (1 below 45), High = 61 (1 above 60), equal durations.
        // Shift +1 puts low inside (45) and high at 62 (2 outside -> weighted 1.0).
        // Shift -1 puts high inside (60) and low at 43 (2 outside -> weighted 1.0).
        // Shift 0 puts both outside (0% fit). So +1 and -1 tie at 50% fit, 1.0 outside, |s|=1!
        let symmetric = vec![
            NoteEvent::new(1, 0.0, 3.0, 48_000, 44.0, ConfidenceClass::Reliable, 0.95),
            NoteEvent::new(2, 3.0, 6.0, 48_000, 61.0, ConfidenceClass::Reliable, 0.95),
        ];
        let fit_sym = compute_fit_summary(&symmetric, range);
        assert_eq!(fit_sym.suggested.as_ref().unwrap().semitone_shift, -1);
        assert_eq!(fit_sym.alternatives.len(), 1);
        assert_eq!(fit_sym.alternatives[0].semitone_shift, 1);
    }

    #[test]
    fn range_summary_sustained_and_typical_percentiles() {
        let notes = vec![
            NoteEvent::new(1, 0.0, 0.10, 48_000, 40.0, ConfidenceClass::Reliable, 0.9), // brief low
            NoteEvent::new(2, 1.0, 5.0, 48_000, 50.0, ConfidenceClass::Reliable, 0.9),  // sustained
            NoteEvent::new(3, 5.0, 9.0, 48_000, 57.0, ConfidenceClass::Reliable, 0.9),  // sustained
            NoteEvent::new(4, 9.0, 9.15, 48_000, 68.0, ConfidenceClass::Reliable, 0.9), // brief high
        ];
        let summary = compute_range_summary(&notes);
        assert_eq!(summary.detected_low.as_ref().unwrap().midi, 40.0);
        assert!(summary.detected_low.as_ref().unwrap().is_brief);
        assert_eq!(summary.sustained_low.as_ref().unwrap().midi, 50.0);
        assert_eq!(summary.sustained_high.as_ref().unwrap().midi, 57.0);
        assert_eq!(summary.detected_high.as_ref().unwrap().midi, 68.0);
        assert!(summary.typical_low_midi.unwrap() >= 50.0);
        assert!(summary.typical_high_midi.unwrap() <= 57.0);
    }

    #[test]
    fn provisional_flag_triggers_at_20_percent_uncertain_share_and_exact_5s_threshold() {
        let range = VocalRange::new(45.0, 60.0).unwrap();
        // Exactly 5.0s reliable + 0s uncertain -> accepted, not provisional.
        let exact = vec![NoteEvent::new(
            1,
            0.0,
            5.0,
            48_000,
            55.0,
            ConfidenceClass::Reliable,
            0.95,
        )];
        let f_exact = compute_fit_summary(&exact, range);
        assert!(f_exact.withheld_reason.is_none());
        assert!(!f_exact.provisional);

        // 8.0s reliable + 2.0s ambiguous -> 20% uncertain share -> accepted but provisional.
        let prov = vec![
            NoteEvent::new(1, 0.0, 8.0, 48_000, 55.0, ConfidenceClass::Reliable, 0.95),
            NoteEvent::new(2, 8.0, 10.0, 48_000, 58.0, ConfidenceClass::Ambiguous, 0.45),
        ];
        let f_prov = compute_fit_summary(&prov, range);
        assert!(f_prov.withheld_reason.is_none());
        assert!(f_prov.provisional);
    }
}
