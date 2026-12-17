//! Progressive tempo practice: step playback speed up after successful passes (PRD P1).

/// Speed ladder for progressive practice from a slow start towards full tempo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TempoLadder {
    /// Speed of the first pass (fraction of original tempo).
    pub start_speed: f64,
    /// Speed added after a successful pass.
    pub step: f64,
    /// Speed the ladder never exceeds.
    pub max_speed: f64,
    /// Minimum overall score (0–100) for a completed pass to step up.
    pub advance_min_score: f64,
}

impl Default for TempoLadder {
    fn default() -> Self {
        Self {
            start_speed: 0.70,
            step: 0.10,
            max_speed: 1.0,
            advance_min_score: 80.0,
        }
    }
}

impl TempoLadder {
    /// Speed for the next pass. Steps up only after a completed pass whose overall
    /// score reaches the threshold; otherwise the current speed repeats. Results are
    /// rounded to the nearest 5% so repeated steps do not accumulate float error.
    #[must_use]
    pub fn next_speed(
        &self,
        current: f64,
        pass_completed: bool,
        overall_score: Option<f64>,
    ) -> f64 {
        let advance =
            pass_completed && overall_score.is_some_and(|score| score >= self.advance_min_score);
        if !advance {
            return current;
        }
        let stepped = ((current + self.step) * 20.0).round() / 20.0;
        stepped.min(self.max_speed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ladder_starts_at_seventy_percent() {
        let ladder = TempoLadder::default();
        assert_eq!(ladder.start_speed, 0.70);
        assert_eq!(ladder.step, 0.10);
        assert_eq!(ladder.max_speed, 1.0);
        assert_eq!(ladder.advance_min_score, 80.0);
    }

    #[test]
    fn completed_pass_at_threshold_steps_up_ten_points() {
        let ladder = TempoLadder::default();
        assert_eq!(ladder.next_speed(0.7, true, Some(80.0)), 0.8);
        assert_eq!(ladder.next_speed(0.7, true, Some(95.0)), 0.8);
    }

    #[test]
    fn incomplete_pass_repeats_speed() {
        let ladder = TempoLadder::default();
        assert_eq!(ladder.next_speed(0.7, false, Some(99.0)), 0.7);
    }

    #[test]
    fn unavailable_score_repeats_speed() {
        let ladder = TempoLadder::default();
        assert_eq!(ladder.next_speed(0.8, true, None), 0.8);
    }

    #[test]
    fn below_threshold_repeats_speed() {
        let ladder = TempoLadder::default();
        assert_eq!(ladder.next_speed(0.8, true, Some(79.9)), 0.8);
    }

    #[test]
    fn ladder_never_exceeds_full_tempo() {
        let ladder = TempoLadder::default();
        assert_eq!(ladder.next_speed(0.95, true, Some(90.0)), 1.0);
        assert_eq!(ladder.next_speed(1.0, true, Some(90.0)), 1.0);
    }

    #[test]
    fn ladder_steps_land_on_exact_values() {
        let ladder = TempoLadder::default();
        let mut speed = ladder.start_speed;
        let mut seen = Vec::new();
        for _ in 0..4 {
            speed = ladder.next_speed(speed, true, Some(100.0));
            seen.push(speed);
        }
        assert_eq!(seen, vec![0.8, 0.9, 1.0, 1.0]);
    }
}
