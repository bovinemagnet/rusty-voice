//! Longitudinal progress for one practised phrase (PRD P1, section 6).
//!
//! Trends are derived from saved attempt summaries in chronological order.
//! Pitch, entry timing and tempo are reported separately and never blended.

use crate::session::PhraseScoreSummary;
use crate::tempo::TempoLadder;

/// Fewest eligible attempts before a direction is reported ("repeated evidence").
pub const MIN_TREND_ATTEMPTS: usize = 4;
/// Most attempts in each of the earlier and recent halves.
pub const TREND_WINDOW: usize = 5;
/// Overall-score change (points) still read as steady.
pub const PITCH_STEADY_BAND_POINTS: f64 = 5.0;
/// Timing-accuracy change (percentage points) still read as steady.
pub const TIMING_STEADY_BAND_POINTS: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrendDirection {
    Improving,
    Steady,
    Declining,
}

/// Median of the earliest half against the median of the latest half.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trend {
    pub direction: TrendDirection,
    pub earlier: f64,
    pub recent: f64,
    /// Eligible attempts considered.
    pub attempts: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrendStatus {
    NotEnough { have: usize },
    Trend(Trend),
}

/// Progress for the phrase being practised.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhraseProgress {
    /// Overall pitch score across like-for-like attempts.
    pub pitch: TrendStatus,
    /// Calibrated entry timing across like-for-like attempts.
    pub timing: TrendStatus,
    /// Fastest speed with a passing completed pass, at any speed.
    pub tempo_reached: Option<f64>,
    /// True when the phrase has any saved attempt at any speed.
    pub any_attempts: bool,
}

/// Overall-score trend over completed, scored attempts (oldest first).
#[must_use]
pub fn pitch_trend(chronological: &[&PhraseScoreSummary]) -> TrendStatus {
    let points: Vec<f64> = chronological
        .iter()
        .filter(|s| counts_as_completed(s))
        .filter_map(|s| s.overall_score)
        .collect();
    trend_of(&points, PITCH_STEADY_BAND_POINTS)
}

/// Timing-accuracy trend (percentage points) over completed attempts with
/// calibrated timing that observed at least one entry (oldest first).
#[must_use]
pub fn timing_trend(chronological: &[&PhraseScoreSummary]) -> TrendStatus {
    let points: Vec<f64> = chronological
        .iter()
        .filter(|s| counts_as_completed(s))
        .filter_map(|s| s.timing.as_ref())
        .filter(|t| !t.provisional && t.judged + t.missed > 0)
        .filter_map(|t| t.timing_accuracy)
        .map(|a| a * 100.0)
        .collect();
    trend_of(&points, TIMING_STEADY_BAND_POINTS)
}

/// Fastest playback speed at which a completed pass reached the ladder's
/// advance score.
#[must_use]
pub fn fastest_passing_speed(
    attempts: &[(f64, &PhraseScoreSummary)],
    ladder: &TempoLadder,
) -> Option<f64> {
    attempts
        .iter()
        .filter(|(_, s)| counts_as_completed(s))
        .filter(|(_, s)| {
            s.overall_score
                .is_some_and(|score| score >= ladder.advance_min_score)
        })
        .map(|(speed, _)| *speed)
        .max_by(f64::total_cmp)
}

#[must_use]
pub fn pitch_trend_readout(status: &TrendStatus) -> String {
    match status {
        TrendStatus::NotEnough { have } => {
            format!("Pitch trend: needs {MIN_TREND_ATTEMPTS} comparable attempts ({have} so far)")
        }
        TrendStatus::Trend(t) => format!(
            "Pitch trend: {}, overall {:.0} → {:.0} across {} attempts",
            direction_word(t.direction),
            t.earlier,
            t.recent,
            t.attempts
        ),
    }
}

#[must_use]
pub fn timing_trend_readout(status: &TrendStatus) -> String {
    match status {
        TrendStatus::NotEnough { have } => format!(
            "Timing trend: needs {MIN_TREND_ATTEMPTS} calibrated attempts with phrase entries ({have} so far)"
        ),
        TrendStatus::Trend(t) => format!(
            "Timing trend: {}, {:.0}% → {:.0}% on time across {} calibrated attempts",
            direction_word(t.direction),
            t.earlier,
            t.recent,
            t.attempts
        ),
    }
}

#[must_use]
pub fn tempo_reached_readout(speed: Option<f64>, ladder: &TempoLadder) -> String {
    match speed {
        Some(speed) => format!(
            "Tempo reached: {:.0}% (a pass of {:.0}/100 or better)",
            speed * 100.0,
            ladder.advance_min_score
        ),
        None => format!(
            "Tempo reached: no pass of {:.0}/100 or better yet",
            ladder.advance_min_score
        ),
    }
}

fn counts_as_completed(summary: &PhraseScoreSummary) -> bool {
    !summary.incomplete && !summary.unscored
}

fn trend_of(points: &[f64], steady_band: f64) -> TrendStatus {
    let n = points.len();
    if n < MIN_TREND_ATTEMPTS {
        return TrendStatus::NotEnough { have: n };
    }
    let half = (n / 2).min(TREND_WINDOW);
    let earlier = median(&points[..half]);
    let recent = median(&points[n - half..]);
    let change = recent - earlier;
    let direction = if change >= steady_band {
        TrendDirection::Improving
    } else if change <= -steady_band {
        TrendDirection::Declining
    } else {
        TrendDirection::Steady
    };
    TrendStatus::Trend(Trend {
        direction,
        earlier,
        recent,
        attempts: n,
    })
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        0.5 * (sorted[mid - 1] + sorted[mid])
    }
}

fn direction_word(direction: TrendDirection) -> &'static str {
    match direction {
        TrendDirection::Improving => "improving",
        TrendDirection::Steady => "steady",
        TrendDirection::Declining => "declining",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onset::OnsetSummary;

    fn summary(overall: Option<f64>) -> PhraseScoreSummary {
        PhraseScoreSummary {
            eligible_sec: 1.0,
            voiced_sec: 1.0,
            hit_sec: overall.unwrap_or(0.0) / 100.0,
            pitch_accuracy: overall.map(|o| o / 100.0),
            coverage: Some(1.0),
            overall_score: overall,
            median_cents_bias: Some(0.0),
            note_details: Vec::new(),
            missed_notes: Vec::new(),
            coaching_prompts: Vec::new(),
            strongest_phrase_sec: None,
            largest_repeatable_error: None,
            incomplete: false,
            unscored: false,
            faults: Vec::new(),
            timing: None,
        }
    }

    fn scored(values: &[f64]) -> Vec<PhraseScoreSummary> {
        values.iter().map(|v| summary(Some(*v))).collect()
    }

    fn with_timing(accuracy: f64, provisional: bool, observed: usize) -> PhraseScoreSummary {
        let mut s = summary(Some(80.0));
        s.timing = Some(OnsetSummary {
            entries: Vec::new(),
            judged: observed,
            missed: 0,
            on_time: 0,
            timing_accuracy: (observed > 0).then_some(accuracy),
            median_offset_ms: None,
            provisional,
            coaching: None,
        });
        s
    }

    fn refs(v: &[PhraseScoreSummary]) -> Vec<&PhraseScoreSummary> {
        v.iter().collect()
    }

    fn trend(status: TrendStatus) -> Trend {
        match status {
            TrendStatus::Trend(t) => t,
            TrendStatus::NotEnough { have } => panic!("expected a trend, had {have}"),
        }
    }

    #[test]
    fn three_attempts_are_not_enough_for_a_trend() {
        let v = scored(&[60.0, 70.0, 90.0]);
        assert_eq!(pitch_trend(&refs(&v)), TrendStatus::NotEnough { have: 3 });
    }

    #[test]
    fn rising_scores_read_as_improving() {
        let v = scored(&[60.0, 62.0, 75.0, 80.0]);
        let t = trend(pitch_trend(&refs(&v)));
        assert_eq!(t.direction, TrendDirection::Improving);
        assert!((t.earlier - 61.0).abs() < 1e-9);
        assert!((t.recent - 77.5).abs() < 1e-9);
        assert_eq!(t.attempts, 4);
    }

    #[test]
    fn change_inside_noise_band_reads_as_steady() {
        let v = scored(&[70.0, 72.0, 74.0, 73.0]);
        assert_eq!(
            trend(pitch_trend(&refs(&v))).direction,
            TrendDirection::Steady
        );
    }

    #[test]
    fn change_equal_to_the_band_is_a_direction() {
        let up = scored(&[60.0, 60.0, 65.0, 65.0]);
        assert_eq!(
            trend(pitch_trend(&refs(&up))).direction,
            TrendDirection::Improving
        );
        let down = scored(&[65.0, 65.0, 60.0, 60.0]);
        assert_eq!(
            trend(pitch_trend(&refs(&down))).direction,
            TrendDirection::Declining
        );
        let timing = trend_of(&[50.0, 50.0, 60.0, 60.0], TIMING_STEADY_BAND_POINTS);
        assert_eq!(trend(timing).direction, TrendDirection::Improving);
        let just_inside = trend_of(&[50.0, 50.0, 59.5, 59.5], TIMING_STEADY_BAND_POINTS);
        assert_eq!(trend(just_inside).direction, TrendDirection::Steady);
    }

    #[test]
    fn falling_scores_read_as_declining() {
        let v = scored(&[85.0, 88.0, 70.0, 72.0, 71.0]);
        let t = trend(pitch_trend(&refs(&v)));
        assert_eq!(t.direction, TrendDirection::Declining);
        // Five attempts: halves of two, the middle attempt is left out.
        assert!((t.earlier - 86.5).abs() < 1e-9);
        assert!((t.recent - 71.5).abs() < 1e-9);
        assert_eq!(t.attempts, 5);
    }

    #[test]
    fn windows_cap_at_five_attempts() {
        let v = scored(&[
            50.0, 50.0, 50.0, 50.0, 50.0, 99.0, 1.0, 90.0, 90.0, 90.0, 90.0, 90.0,
        ]);
        let t = trend(pitch_trend(&refs(&v)));
        assert!((t.earlier - 50.0).abs() < 1e-9);
        assert!((t.recent - 90.0).abs() < 1e-9);
        assert_eq!(t.attempts, 12);
    }

    #[test]
    fn incomplete_unscored_and_missing_scores_are_skipped() {
        let mut v = scored(&[60.0, 61.0, 80.0, 81.0]);
        let mut incomplete = summary(Some(5.0));
        incomplete.incomplete = true;
        let mut unscored = summary(Some(5.0));
        unscored.unscored = true;
        v.insert(2, incomplete);
        v.insert(3, unscored);
        v.push(summary(None));
        let t = trend(pitch_trend(&refs(&v)));
        assert_eq!(t.attempts, 4);
        assert!((t.earlier - 60.5).abs() < 1e-9);
        assert!((t.recent - 80.5).abs() < 1e-9);
    }

    #[test]
    fn uncalibrated_timing_is_left_out_of_timing_trend() {
        let v = vec![
            with_timing(0.5, false, 2),
            with_timing(1.0, true, 2),
            with_timing(0.5, false, 2),
            with_timing(1.0, false, 2),
            with_timing(1.0, false, 2),
        ];
        let t = trend(timing_trend(&refs(&v)));
        assert_eq!(t.attempts, 4);
        assert!((t.earlier - 50.0).abs() < 1e-9);
        assert!((t.recent - 100.0).abs() < 1e-9);
        assert_eq!(t.direction, TrendDirection::Improving);
    }

    #[test]
    fn attempts_without_timing_or_entries_are_left_out() {
        let v = vec![
            summary(Some(80.0)),
            with_timing(0.0, false, 0),
            with_timing(0.75, false, 4),
            with_timing(0.75, false, 4),
        ];
        assert_eq!(timing_trend(&refs(&v)), TrendStatus::NotEnough { have: 2 });
    }

    #[test]
    fn incomplete_attempts_are_left_out_of_timing_trend() {
        let mut v = vec![with_timing(0.75, false, 4); 4];
        v[0].incomplete = true;
        assert_eq!(timing_trend(&refs(&v)), TrendStatus::NotEnough { have: 3 });
    }

    #[test]
    fn timing_trend_uses_percentage_points() {
        let v = vec![
            with_timing(0.75, false, 4),
            with_timing(0.75, false, 4),
            with_timing(0.80, false, 4),
            with_timing(0.80, false, 4),
        ];
        let t = trend(timing_trend(&refs(&v)));
        assert!((t.earlier - 75.0).abs() < 1e-9);
        assert!((t.recent - 80.0).abs() < 1e-9);
        assert_eq!(t.direction, TrendDirection::Steady);
    }

    #[test]
    fn fastest_passing_speed_ignores_low_and_incomplete_passes() {
        let passing = summary(Some(85.0));
        let low = summary(Some(70.0));
        let mut incomplete = summary(Some(95.0));
        incomplete.incomplete = true;
        let mut unscored = summary(Some(95.0));
        unscored.unscored = true;
        let attempts = [
            (0.7, &passing),
            (0.8, &low),
            (0.9, &incomplete),
            (1.0, &unscored),
        ];
        assert_eq!(
            fastest_passing_speed(&attempts, &TempoLadder::default()),
            Some(0.7)
        );
        assert_eq!(
            fastest_passing_speed(&attempts[1..], &TempoLadder::default()),
            None
        );
    }

    #[test]
    fn pass_at_the_advance_score_counts_as_passing() {
        let at_threshold = summary(Some(80.0));
        assert_eq!(
            fastest_passing_speed(&[(0.8, &at_threshold)], &TempoLadder::default()),
            Some(0.8)
        );
    }

    #[test]
    fn pitch_readout_wording() {
        let improving = TrendStatus::Trend(Trend {
            direction: TrendDirection::Improving,
            earlier: 61.6,
            recent: 77.5,
            attempts: 6,
        });
        assert_eq!(
            pitch_trend_readout(&improving),
            "Pitch trend: improving, overall 62 → 78 across 6 attempts"
        );
        let declining = TrendStatus::Trend(Trend {
            direction: TrendDirection::Declining,
            earlier: 80.0,
            recent: 70.0,
            attempts: 4,
        });
        assert_eq!(
            pitch_trend_readout(&declining),
            "Pitch trend: declining, overall 80 → 70 across 4 attempts"
        );
        assert_eq!(
            pitch_trend_readout(&TrendStatus::NotEnough { have: 2 }),
            "Pitch trend: needs 4 comparable attempts (2 so far)"
        );
    }

    #[test]
    fn timing_readout_wording() {
        let steady = TrendStatus::Trend(Trend {
            direction: TrendDirection::Steady,
            earlier: 75.0,
            recent: 75.0,
            attempts: 4,
        });
        assert_eq!(
            timing_trend_readout(&steady),
            "Timing trend: steady, 75% → 75% on time across 4 calibrated attempts"
        );
        assert_eq!(
            timing_trend_readout(&TrendStatus::NotEnough { have: 1 }),
            "Timing trend: needs 4 calibrated attempts with phrase entries (1 so far)"
        );
    }

    #[test]
    fn tempo_readout_wording() {
        let ladder = TempoLadder::default();
        assert_eq!(
            tempo_reached_readout(Some(0.9), &ladder),
            "Tempo reached: 90% (a pass of 80/100 or better)"
        );
        assert_eq!(
            tempo_reached_readout(None, &ladder),
            "Tempo reached: no pass of 80/100 or better yet"
        );
    }

    #[test]
    fn readout_prefixes_do_not_collide_with_earlier_labels() {
        let lines = [
            pitch_trend_readout(&TrendStatus::NotEnough { have: 0 }),
            timing_trend_readout(&TrendStatus::NotEnough { have: 0 }),
            tempo_reached_readout(None, &TempoLadder::default()),
        ];
        for line in &lines {
            assert!(
                !line.contains("Timing:") && !line.contains("Overall:"),
                "{line}"
            );
        }
    }
}
