//! Deliberate octave practice (PRD P1): the singer chooses to sing a melody one
//! octave below or above where it is written. Only the targets move; playback
//! keeps the key shift, and octave errors stay visible (PRD section 6).

use crate::fit::ShiftEvaluation;

/// Lowest practised octave relative to the written melody.
pub const MIN_OCTAVE_SHIFT: i8 = -1;
/// Highest practised octave relative to the written melody.
pub const MAX_OCTAVE_SHIFT: i8 = 1;

/// Semitone shift of the singer's targets: the key shift plus 12 per octave.
#[must_use]
pub fn target_shift(key_shift: i8, octave_shift: i8) -> i8 {
    key_shift + 12 * octave_shift
}

/// Readout of the practised octave, e.g. `Sing: 1 octave lower`.
#[must_use]
pub fn octave_readout(octave_shift: i8) -> String {
    match octave_shift {
        0 => "Sing: as written".into(),
        o if o < 0 => format!(
            "Sing: {} octave{} lower",
            -o,
            if o == -1 { "" } else { "s" }
        ),
        o => format!("Sing: {o} octave{} higher", if o == 1 { "" } else { "s" }),
    }
}

/// Context suffix for history messages, e.g. `, 1 octave lower`; empty as written.
#[must_use]
pub fn octave_context_suffix(octave_shift: i8) -> String {
    if octave_shift == 0 {
        return String::new();
    }
    let readout = octave_readout(octave_shift);
    format!(", {}", readout.trim_start_matches("Sing: "))
}

/// Readout of the range fit at the practised key and octave.
#[must_use]
pub fn range_fit_readout(fit: &ShiftEvaluation) -> String {
    format!(
        "Range fit: {:.0}% of target time in your comfortable range",
        fit.fit_ratio * 100.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fit::evaluate_shift;
    use crate::model::{ConfidenceClass, NoteEvent, VocalRange};
    use crate::session::{ScoringConfig, SingerSample, score_phrase};

    fn a3_note() -> NoteEvent {
        NoteEvent::new(1, 0.0, 1.0, 48_000, 57.0, ConfidenceClass::Reliable, 0.95)
    }

    fn sung(freq_hz: f64) -> Vec<SingerSample> {
        (0..100)
            .map(|i| SingerSample {
                time_sec: f64::from(i) * 0.01,
                duration_sec: 0.01,
                freq_hz: Some(freq_hz),
                input_valid: true,
                clipped: false,
            })
            .collect()
    }

    fn config(semitone_shift: i8) -> ScoringConfig {
        ScoringConfig {
            semitone_shift,
            ..ScoringConfig::default()
        }
    }

    #[test]
    fn target_shift_adds_twelve_per_octave() {
        assert_eq!(target_shift(0, 0), 0);
        assert_eq!(target_shift(2, -1), -10);
        assert_eq!(target_shift(-6, 1), 6);
        assert_eq!(target_shift(-6, -1), -18);
    }

    #[test]
    fn octave_below_scores_a_sung_octave_below() {
        let s = score_phrase(&[a3_note()], &sung(110.0), config(target_shift(0, -1)), &[]);
        assert!(s.overall_score.unwrap() > 99.0, "{s:?}");
    }

    #[test]
    fn singing_as_written_at_octave_up_is_an_octave_flat() {
        let s = score_phrase(&[a3_note()], &sung(220.0), config(target_shift(0, 1)), &[]);
        assert_eq!(s.hit_sec, 0.0);
        assert!(
            (s.median_cents_bias.unwrap() + 1200.0).abs() < 1e-6,
            "{s:?}"
        );
    }

    #[test]
    fn octave_readout_wording() {
        assert_eq!(octave_readout(0), "Sing: as written");
        assert_eq!(octave_readout(-1), "Sing: 1 octave lower");
        assert_eq!(octave_readout(1), "Sing: 1 octave higher");
    }

    #[test]
    fn octave_context_suffix_wording() {
        assert_eq!(octave_context_suffix(0), "");
        assert_eq!(octave_context_suffix(-1), ", 1 octave lower");
        assert_eq!(octave_context_suffix(1), ", 1 octave higher");
    }

    #[test]
    fn range_fit_readout_wording() {
        // A2..C4 holds the A3 note as written and an octave down, not an octave up.
        let range = VocalRange::new(45.0, 60.0).unwrap();
        let as_written = evaluate_shift(&[a3_note()], range, target_shift(0, 0));
        assert_eq!(
            range_fit_readout(&as_written),
            "Range fit: 100% of target time in your comfortable range"
        );
        let up = evaluate_shift(&[a3_note()], range, target_shift(0, 1));
        assert_eq!(
            range_fit_readout(&up),
            "Range fit: 0% of target time in your comfortable range"
        );
    }
}
