//! Pitch conversion and cent-deviation helpers.

/// Concert A4 reference frequency in Hz.
pub const A4_HZ: f64 = 440.0;
/// MIDI note number for A4.
pub const A4_MIDI: f64 = 69.0;

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Converts a positive frequency in Hz into a fractional MIDI note number:
/// `m = 69 + 12 * log2(f / 440)`.
#[must_use]
pub fn hz_to_midi(freq_hz: f64) -> Option<f64> {
    if !freq_hz.is_finite() || freq_hz <= 0.0 {
        return None;
    }
    Some(A4_MIDI + 12.0 * (freq_hz / A4_HZ).log2())
}

/// Converts a fractional MIDI note number into a frequency in Hz.
#[must_use]
pub fn midi_to_hz(midi: f64) -> f64 {
    A4_HZ * 2.0_f64.powf((midi - A4_MIDI) / 12.0)
}

/// Computes signed error in cents: `1200 * log2(measured_hz / target_hz)`.
/// Positive is sharp, negative is flat. Preserves octave offsets (`±1200`).
#[must_use]
pub fn cents_error(measured_hz: f64, target_hz: f64) -> Option<f64> {
    if !measured_hz.is_finite() || !target_hz.is_finite() || measured_hz <= 0.0 || target_hz <= 0.0
    {
        return None;
    }
    Some(1_200.0 * (measured_hz / target_hz).log2())
}

/// Computes signed error in cents directly from fractional MIDI values.
#[must_use]
pub fn midi_cents_error(measured_midi: f64, target_midi: f64) -> f64 {
    (measured_midi - target_midi) * 100.0
}

/// Formats the nearest pitch class and octave for a MIDI value (e.g. `69.0 -> "A4"`).
#[must_use]
pub fn midi_to_note_name(midi: f64) -> String {
    let rounded = midi.round() as i32;
    let pitch_class = rounded.rem_euclid(12) as usize;
    let octave = rounded.div_euclid(12) - 1;
    format!("{}{}", NOTE_NAMES[pitch_class], octave)
}

/// Parses a note name such as `"A2"`, `"C#4"`, `"Db4"`, `"F♯3"`, or `"B♭3"` into a MIDI note.
#[must_use]
pub fn parse_note_name(input: &str) -> Option<f64> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let mut chars = s.chars().peekable();
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let accidental = match chars.peek() {
        Some('#') | Some('♯') => {
            chars.next();
            1
        }
        Some('b') | Some('B') | Some('♭') => {
            chars.next();
            -1
        }
        _ => 0,
    };
    let octave_str: String = chars.collect();
    let octave: i32 = octave_str.parse().ok()?;
    let midi = (octave + 1) * 12 + base + accidental;
    Some(f64::from(midi))
}

/// Formats live directional pitch feedback matching the PRD practice screen format,
/// e.g. `"A3 ↓ 48 cents"` when 48 cents flat or `"A3 ↑ 18 cents"` when sharp.
#[must_use]
pub fn format_deviation_feedback(target_midi: f64, cents: f64) -> String {
    let note = midi_to_note_name(target_midi);
    let rounded = cents.round() as i32;
    if rounded == 0 {
        format!("{note} ✓ 0 cents")
    } else if rounded > 0 {
        format!("{note} ↑ {rounded} cents")
    } else {
        format!("{note} ↓ {} cents", rounded.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mandatory_regression_pitch_conversions() {
        // PRD Section 9: A2 = 110 Hz, A3 = 220 Hz, A4 = 440 Hz.
        assert!((hz_to_midi(110.0).unwrap() - 45.0).abs() < 1e-9);
        assert!((hz_to_midi(220.0).unwrap() - 57.0).abs() < 1e-9);
        assert!((hz_to_midi(440.0).unwrap() - 69.0).abs() < 1e-9);

        assert!((midi_to_hz(45.0) - 110.0).abs() < 1e-9);
        assert!((midi_to_hz(57.0) - 220.0).abs() < 1e-9);
        assert!((midi_to_hz(69.0) - 440.0).abs() < 1e-9);

        assert_eq!(midi_to_note_name(45.0), "A2");
        assert_eq!(midi_to_note_name(57.0), "A3");
        assert_eq!(midi_to_note_name(69.0), "A4");

        // A3 against A4 is an octave low (-1200 cents).
        assert!((cents_error(220.0, 440.0).unwrap() - (-1_200.0)).abs() < 1e-9);
        // Steady octave above is +1200 cents.
        assert!((cents_error(880.0, 440.0).unwrap() - 1_200.0).abs() < 1e-9);

        // Non-positive frequencies return None.
        assert!(hz_to_midi(0.0).is_none());
        assert!(hz_to_midi(-100.0).is_none());
    }

    #[test]
    fn prd_example_a3_214hz_is_48_cents_flat() {
        // PRD Section 3: target A3 (220 Hz), input 214 Hz -> ~48 cents flat.
        let err = cents_error(214.0, 220.0).unwrap();
        assert!((err - (-47.87)).abs() < 0.2);
        let text = format_deviation_feedback(57.0, err);
        assert_eq!(text, "A3 ↓ 48 cents");
    }

    #[test]
    fn parse_note_names() {
        assert_eq!(parse_note_name("A2"), Some(45.0));
        assert_eq!(parse_note_name("C4"), Some(60.0));
        assert_eq!(parse_note_name("C#4"), Some(61.0));
        assert_eq!(parse_note_name("Db4"), Some(61.0));
        assert_eq!(parse_note_name("B♭3"), Some(58.0));
        assert_eq!(parse_note_name("invalid"), None);
    }
}
