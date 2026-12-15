//! Guided microphone vocal range exercise (PRO-02).
//!
//! Guides the singer ascending and descending by semitones from an easy starting
//! note, requiring two stable one-second attempts within ±50 cents before
//! suggesting a boundary. The singer can stop, skip, or confirm comfort at any point.

use serde::{Deserialize, Serialize};

use crate::model::VocalRange;
use crate::pitch_math::{cents_error, midi_to_hz};

/// Required continuous stable hold duration per attempt (1.0 second).
pub const REQUIRED_STABLE_HOLD_SEC: f64 = 1.0;
/// Maximum allowed cent deviation during stability hold (±50 cents).
pub const STABILITY_TOLERANCE_CENTS: f64 = 50.0;
/// Required number of stable attempts before suggesting a boundary.
pub const REQUIRED_STABLE_ATTEMPTS: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RangeExerciseDirection {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RangeExerciseEvent {
    /// Singer completed one stable 1-second attempt on the current note.
    AttemptCompleted {
        target_midi: f64,
        attempt_count: u32,
    },
    /// Two stable attempts succeeded; ready to advance or suggest this boundary.
    NoteConfirmed { target_midi: f64 },
    /// Suggested new range boundary ready for singer confirmation.
    BoundarySuggested { suggested_range: VocalRange },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RangeExerciseState {
    pub active: bool,
    pub direction: RangeExerciseDirection,
    pub start_midi: f64,
    pub current_target_midi: f64,
    pub lowest_confirmed_midi: Option<f64>,
    pub highest_confirmed_midi: Option<f64>,
    pub current_hold_sec: f64,
    pub stable_attempts_on_current: u32,
    pub waiting_for_gap: bool,
    pub suggested_range: Option<VocalRange>,
}

impl RangeExerciseState {
    /// Starts a guided range exercise from a comfortable starting note (e.g. `C4` = 60.0 or `G3` = 55.0).
    #[must_use]
    pub fn start(start_midi: f64) -> Self {
        Self {
            active: true,
            direction: RangeExerciseDirection::Ascending,
            start_midi,
            current_target_midi: start_midi,
            lowest_confirmed_midi: None,
            highest_confirmed_midi: None,
            current_hold_sec: 0.0,
            stable_attempts_on_current: 0,
            waiting_for_gap: false,
            suggested_range: None,
        }
    }

    /// Feeds a live microphone pitch frame with duration `dt_sec`.
    pub fn feed_pitch(
        &mut self,
        measured_hz: Option<f64>,
        dt_sec: f64,
    ) -> Option<RangeExerciseEvent> {
        if !self.active || dt_sec <= 0.0 {
            return None;
        }
        let target_hz = midi_to_hz(self.current_target_midi);
        let in_tune = measured_hz
            .and_then(|hz| cents_error(hz, target_hz))
            .is_some_and(|c| c.abs() <= STABILITY_TOLERANCE_CENTS);

        if self.waiting_for_gap {
            // Require a brief release/silence between attempt 1 and attempt 2 so one
            // single held note is never double-counted as two separate attempts.
            if !in_tune {
                self.waiting_for_gap = false;
                self.current_hold_sec = 0.0;
            }
            return None;
        }

        if in_tune {
            self.current_hold_sec += dt_sec;
            if self.current_hold_sec >= REQUIRED_STABLE_HOLD_SEC {
                self.stable_attempts_on_current += 1;
                self.current_hold_sec = 0.0;
                self.waiting_for_gap = true;

                if self.stable_attempts_on_current >= REQUIRED_STABLE_ATTEMPTS {
                    let confirmed = self.current_target_midi;
                    self.record_confirmed(confirmed);
                    return Some(RangeExerciseEvent::NoteConfirmed {
                        target_midi: confirmed,
                    });
                }
                return Some(RangeExerciseEvent::AttemptCompleted {
                    target_midi: self.current_target_midi,
                    attempt_count: self.stable_attempts_on_current,
                });
            }
        } else {
            self.current_hold_sec = 0.0;
        }
        None
    }

    fn record_confirmed(&mut self, midi: f64) {
        self.lowest_confirmed_midi =
            Some(self.lowest_confirmed_midi.map_or(midi, |low| low.min(midi)));
        self.highest_confirmed_midi = Some(
            self.highest_confirmed_midi
                .map_or(midi, |high| high.max(midi)),
        );
        if let (Some(low), Some(high)) = (self.lowest_confirmed_midi, self.highest_confirmed_midi) {
            self.suggested_range = VocalRange::new(low, high);
        }
    }

    /// Moves one semitone further in the current direction.
    pub fn step_next_semitone(&mut self) {
        self.current_target_midi += match self.direction {
            RangeExerciseDirection::Ascending => 1.0,
            RangeExerciseDirection::Descending => -1.0,
        };
        self.current_hold_sec = 0.0;
        self.stable_attempts_on_current = 0;
        self.waiting_for_gap = false;
    }

    /// Skips the current note or switches from ascending to descending from `start_midi - 1`.
    pub fn skip_or_switch_direction(&mut self) {
        match self.direction {
            RangeExerciseDirection::Ascending => {
                self.direction = RangeExerciseDirection::Descending;
                self.current_target_midi = self.start_midi - 1.0;
                self.current_hold_sec = 0.0;
                self.stable_attempts_on_current = 0;
                self.waiting_for_gap = false;
            }
            RangeExerciseDirection::Descending => {
                self.stop();
            }
        }
    }

    /// Stops the exercise and returns any suggested comfortable range so far.
    pub fn stop(&mut self) -> Option<VocalRange> {
        self.active = false;
        self.suggested_range
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_two_stable_one_second_attempts_before_confirming() {
        let mut ex = RangeExerciseState::start(57.0); // A3 (220 Hz)
        let mut confirmed = false;

        // First 1.0s hold (20 frames of 50ms at 222 Hz, ~+15 cents).
        for _ in 0..20 {
            if let Some(ev) = ex.feed_pitch(Some(222.0), 0.05) {
                assert!(matches!(
                    ev,
                    RangeExerciseEvent::AttemptCompleted {
                        attempt_count: 1,
                        ..
                    }
                ));
            }
        }
        assert_eq!(ex.stable_attempts_on_current, 1);
        assert!(ex.suggested_range.is_none());

        // Brief silence gap between attempts.
        ex.feed_pitch(None, 0.1);

        // Second 1.0s hold (within 50 cents).
        for _ in 0..20 {
            if let Some(RangeExerciseEvent::NoteConfirmed { target_midi }) =
                ex.feed_pitch(Some(218.0), 0.05)
            {
                assert_eq!(target_midi, 57.0);
                confirmed = true;
            }
        }
        assert!(confirmed);
        assert_eq!(
            ex.suggested_range,
            Some(VocalRange {
                low_midi: 57.0,
                high_midi: 57.0
            })
        );
    }

    #[test]
    fn outlier_never_confirms_boundary() {
        let mut ex = RangeExerciseState::start(60.0);
        // Single 0.2s spike at C4 -> not confirmed.
        assert!(ex.feed_pitch(Some(midi_to_hz(60.0)), 0.2).is_none());
        assert!(ex.suggested_range.is_none());
    }
}
