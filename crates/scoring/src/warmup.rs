//! Scale warm-ups generated from the singer's comfortable range (PRD P1,
//! Plan 12).
//!
//! A five-note scale pattern climbs one semitone per repetition inside the
//! comfortable range. The singer advances by holding each note in tune; there
//! is no timer, so progress depends only on the pitch frames fed in.

use crate::model::VocalRange;
use crate::pitch_math::{cents_error, midi_to_hz, midi_to_note_name};
use crate::profile::STABILITY_TOLERANCE_CENTS;

/// Semitones above the root for one repetition: up a fifth and back.
pub const WARMUP_PATTERN: [i8; 9] = [0, 2, 4, 5, 7, 5, 4, 2, 0];
/// Highest pattern note above the root; the whole pattern must fit the range.
pub const WARMUP_SPAN_SEMITONES: i8 = 7;
/// Continuous in-tune time (real seconds) that matches one note.
pub const WARMUP_HOLD_SEC: f64 = 0.5;

/// One note of a generated warm-up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WarmupStep {
    /// Repetition index from 0; each repetition starts a semitone higher.
    pub repetition: usize,
    /// Position within `WARMUP_PATTERN`, from 0.
    pub note_in_pattern: usize,
    pub target_midi: f64,
}

/// Generates the warm-up for `range`: roots climb by semitone from the
/// rounded-up low note while the pattern still fits under the rounded-down
/// high note. Empty when the range is narrower than a fifth.
#[must_use]
pub fn warmup_steps(range: VocalRange) -> Vec<WarmupStep> {
    let low = range.low_midi.ceil();
    let high = range.high_midi.floor();
    let span = f64::from(WARMUP_SPAN_SEMITONES);
    let mut steps = Vec::new();
    let mut root = low;
    let mut repetition = 0;
    while root + span <= high {
        for (note_in_pattern, offset) in WARMUP_PATTERN.iter().enumerate() {
            steps.push(WarmupStep {
                repetition,
                note_in_pattern,
                target_midi: root + f64::from(*offset),
            });
        }
        root += 1.0;
        repetition += 1;
    }
    steps
}

/// What a fed frame or a skip changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarmupEvent {
    /// The current note was matched or skipped and the next note is current.
    NoteMatched,
    /// The last note was matched or skipped; the warm-up is no longer active.
    Finished,
}

/// Progress through one generated warm-up.
#[derive(Debug, Clone)]
pub struct WarmupState {
    pub active: bool,
    pub hold_sec: f64,
    pub matched: usize,
    pub skipped: usize,
    steps: Vec<WarmupStep>,
    current: usize,
}

impl WarmupState {
    /// Starts a warm-up for `range`, or `None` when no repetition fits.
    #[must_use]
    pub fn start(range: VocalRange) -> Option<Self> {
        let steps = warmup_steps(range);
        if steps.is_empty() {
            return None;
        }
        Some(Self {
            active: true,
            hold_sec: 0.0,
            matched: 0,
            skipped: 0,
            steps,
            current: 0,
        })
    }

    /// The note to sing now, or `None` once finished.
    #[must_use]
    pub fn current_step(&self) -> Option<&WarmupStep> {
        if self.active {
            self.steps.get(self.current)
        } else {
            None
        }
    }

    /// Whether the current note is the first of a repetition (its root).
    #[must_use]
    pub fn starts_repetition(&self) -> bool {
        self.current_step().is_some_and(|s| s.note_in_pattern == 0)
    }

    #[must_use]
    pub fn total_notes(&self) -> usize {
        self.steps.len()
    }

    #[must_use]
    pub fn total_repetitions(&self) -> usize {
        self.steps.last().map_or(0, |s| s.repetition + 1)
    }

    /// Feeds one live pitch frame lasting `dt_sec` real seconds.
    pub fn feed_pitch(&mut self, measured_hz: Option<f64>, dt_sec: f64) -> Option<WarmupEvent> {
        let target_midi = self.current_step()?.target_midi;
        if dt_sec <= 0.0 {
            return None;
        }
        let in_tune = measured_hz
            .and_then(|hz| cents_error(hz, midi_to_hz(target_midi)))
            .is_some_and(|c| c.abs() <= STABILITY_TOLERANCE_CENTS);
        if !in_tune {
            self.hold_sec = 0.0;
            return None;
        }
        self.hold_sec += dt_sec;
        // Frame durations are floats; allow for rounding in their sum.
        if self.hold_sec + 1e-9 < WARMUP_HOLD_SEC {
            return None;
        }
        self.matched += 1;
        Some(self.advance())
    }

    /// Skips the current note.
    pub fn skip(&mut self) -> Option<WarmupEvent> {
        self.current_step()?;
        self.skipped += 1;
        Some(self.advance())
    }

    /// Stops early, keeping the counts for the summary.
    pub fn stop(&mut self) {
        self.active = false;
        self.hold_sec = 0.0;
    }

    fn advance(&mut self) -> WarmupEvent {
        self.hold_sec = 0.0;
        self.current += 1;
        if self.current >= self.steps.len() {
            self.active = false;
            WarmupEvent::Finished
        } else {
            WarmupEvent::NoteMatched
        }
    }
}

/// `Warm-up: sing D3 (repetition 2 of 9, note 3 of 9)`, or the summary once finished.
#[must_use]
pub fn warmup_prompt(state: &WarmupState) -> String {
    let Some(step) = state.current_step() else {
        return warmup_summary(state);
    };
    format!(
        "Warm-up: sing {} (repetition {} of {}, note {} of {})",
        midi_to_note_name(step.target_midi),
        step.repetition + 1,
        state.total_repetitions(),
        step.note_in_pattern + 1,
        WARMUP_PATTERN.len()
    )
}

/// `Warm-up: 70 of 81 notes matched, 11 skipped`.
#[must_use]
pub fn warmup_summary(state: &WarmupState) -> String {
    format!(
        "Warm-up: {} of {} notes matched, {} skipped",
        state.matched,
        state.total_notes(),
        state.skipped
    )
}

/// Why no warm-up can start for `range`, or `None` when one can.
#[must_use]
pub fn warmup_unavailable_reason(range: Option<VocalRange>) -> Option<String> {
    match range {
        None => Some("Save a comfortable range to generate a warm-up.".into()),
        Some(r) if warmup_steps(r).is_empty() => {
            Some("Your comfortable range is narrower than a fifth, so no warm-up fits.".into())
        }
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(low: f64, high: f64) -> VocalRange {
        VocalRange::new(low, high).unwrap()
    }

    fn hold(state: &mut WarmupState, midi: f64, secs: f64) -> Option<WarmupEvent> {
        let frames = (secs / 0.01).round() as usize;
        let mut last = None;
        for _ in 0..frames {
            if let Some(ev) = state.feed_pitch(Some(midi_to_hz(midi)), 0.01) {
                last = Some(ev);
            }
        }
        last
    }

    #[test]
    fn a2_to_c4_gives_nine_repetitions_from_a2_to_f3() {
        let steps = warmup_steps(range(45.0, 60.0));
        assert_eq!(steps.len(), 81);
        assert_eq!(steps[0].target_midi, 45.0);
        assert_eq!(steps[4].target_midi, 52.0, "a fifth above the root");
        assert_eq!(steps[8].target_midi, 45.0, "back down to the root");
        assert_eq!((steps[9].repetition, steps[9].target_midi), (1, 46.0));
        let last_root = steps.iter().rfind(|s| s.note_in_pattern == 0).unwrap();
        assert_eq!((last_root.repetition, last_root.target_midi), (8, 53.0));
        assert!(steps.iter().all(|s| (45.0..=60.0).contains(&s.target_midi)));
    }

    #[test]
    fn span_of_exactly_a_fifth_gives_one_repetition() {
        let state = WarmupState::start(range(45.0, 52.0)).unwrap();
        assert_eq!(state.total_repetitions(), 1);
        assert_eq!(state.total_notes(), 9);
        assert_eq!(warmup_unavailable_reason(Some(range(45.0, 52.0))), None);
    }

    #[test]
    fn span_under_a_fifth_gives_no_steps_and_a_reason() {
        assert!(warmup_steps(range(45.0, 51.0)).is_empty());
        assert!(WarmupState::start(range(45.0, 51.0)).is_none());
        assert_eq!(
            warmup_unavailable_reason(Some(range(45.0, 51.0))).as_deref(),
            Some("Your comfortable range is narrower than a fifth, so no warm-up fits.")
        );
        assert_eq!(
            warmup_unavailable_reason(None).as_deref(),
            Some("Save a comfortable range to generate a warm-up.")
        );
    }

    #[test]
    fn fractional_range_rounds_inward() {
        // 44.6–52.4 rounds to 45–52: one repetition from A2, never below 44.6.
        let steps = warmup_steps(range(44.6, 52.4));
        assert_eq!(steps.len(), 9);
        assert_eq!(steps[0].target_midi, 45.0);
        // 44.6–51.9 rounds to 45–51: too narrow.
        assert!(warmup_steps(range(44.6, 51.9)).is_empty());
    }

    #[test]
    fn holding_in_tune_for_half_a_second_matches_the_note() {
        let mut s = WarmupState::start(range(45.0, 52.0)).unwrap();
        assert_eq!(hold(&mut s, 45.0, 0.49), None);
        assert_eq!(s.matched, 0);
        // +40 cents is inside the ±50 cent tolerance.
        assert_eq!(hold(&mut s, 45.4, 0.01), Some(WarmupEvent::NoteMatched));
        assert_eq!(s.matched, 1);
        assert_eq!(s.current_step().unwrap().target_midi, 47.0);
        assert_eq!(s.hold_sec, 0.0);
    }

    #[test]
    fn out_of_tune_frame_resets_the_hold() {
        let mut s = WarmupState::start(range(45.0, 52.0)).unwrap();
        hold(&mut s, 45.0, 0.4);
        s.feed_pitch(Some(midi_to_hz(45.6)), 0.01); // +60 cents
        assert_eq!(s.hold_sec, 0.0);
        hold(&mut s, 45.0, 0.4);
        s.feed_pitch(None, 0.01); // unvoiced
        assert_eq!(s.hold_sec, 0.0);
        assert_eq!(s.matched, 0);
    }

    #[test]
    fn holding_the_previous_note_never_matches_the_next() {
        let mut s = WarmupState::start(range(45.0, 52.0)).unwrap();
        hold(&mut s, 45.0, 0.5);
        assert_eq!(s.matched, 1);
        hold(&mut s, 45.0, 3.0);
        assert_eq!(s.matched, 1, "A2 held on must not match B2");
    }

    #[test]
    fn skip_counts_and_advances() {
        let mut s = WarmupState::start(range(45.0, 52.0)).unwrap();
        hold(&mut s, 45.0, 0.3);
        assert_eq!(s.skip(), Some(WarmupEvent::NoteMatched));
        assert_eq!((s.matched, s.skipped), (0, 1));
        assert_eq!(s.current_step().unwrap().target_midi, 47.0);
        assert_eq!(s.hold_sec, 0.0);
    }

    #[test]
    fn last_note_finishes_and_deactivates() {
        let mut s = WarmupState::start(range(45.0, 53.0)).unwrap();
        assert_eq!(s.total_repetitions(), 2);
        for _ in 0..9 {
            s.skip();
        }
        assert!(
            s.starts_repetition(),
            "second repetition begins on its root"
        );
        assert_eq!(s.current_step().unwrap().target_midi, 46.0);
        for _ in 0..8 {
            assert_eq!(s.skip(), Some(WarmupEvent::NoteMatched));
        }
        assert_eq!(hold(&mut s, 46.0, 0.5), Some(WarmupEvent::Finished));
        assert!(!s.active);
        assert!(s.current_step().is_none());
        assert_eq!(s.skip(), None);
        assert_eq!(s.feed_pitch(Some(midi_to_hz(46.0)), 0.5), None);
        assert_eq!((s.matched, s.skipped), (1, 17));
    }

    #[test]
    fn prompt_and_summary_wording() {
        let mut s = WarmupState::start(range(45.0, 60.0)).unwrap();
        assert_eq!(
            warmup_prompt(&s),
            "Warm-up: sing A2 (repetition 1 of 9, note 1 of 9)"
        );
        for _ in 0..11 {
            s.skip();
        }
        assert_eq!(
            warmup_prompt(&s),
            "Warm-up: sing D3 (repetition 2 of 9, note 3 of 9)"
        );
        hold(&mut s, 50.0, 0.5);
        s.stop();
        assert_eq!(
            warmup_summary(&s),
            "Warm-up: 1 of 81 notes matched, 11 skipped"
        );
        assert_eq!(warmup_prompt(&s), warmup_summary(&s));
    }
}
