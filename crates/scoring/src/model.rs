use serde::{Deserialize, Serialize};

use crate::pitch_math::midi_to_note_name;

/// Reliability classification of an analysed note or passage (ANA-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConfidenceClass {
    /// Usable, well-supported lead vocal target.
    Reliable,
    /// Overlapping vocals, harmony, or uncertain lead requiring review.
    Ambiguous,
    /// Instrumental, accompaniment, or insufficient vocal evidence.
    InsufficientEvidence,
}

/// Origin of a note event in a melody revision (ANA-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteSource {
    Automatic,
    UserEdited,
    UserInserted,
}

/// A simplified melody target event on the song timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteEvent {
    pub id: u64,
    /// Start time in seconds relative to source start.
    pub start_sec: f64,
    /// End time in seconds relative to source start.
    pub end_sec: f64,
    /// Start frame in integer samples at `sample_rate_hz`.
    pub start_frame: i64,
    /// End frame in integer samples at `sample_rate_hz`.
    pub end_frame: i64,
    /// Sample rate in Hz associated with frame fields.
    pub sample_rate_hz: u32,
    /// Representative pitch centre in fractional MIDI notes.
    pub midi_center: f64,
    /// Reliability category.
    pub confidence: ConfidenceClass,
    /// Raw estimator confidence in `[0.0, 1.0]` (not calibrated probability).
    pub confidence_score: f32,
    /// True if the singer marked this event as accompaniment / excluded.
    pub excluded: bool,
    /// True if the singer explicitly approved an ambiguous note.
    pub user_approved: bool,
    /// Origin of this event.
    pub source: NoteSource,
}

impl NoteEvent {
    /// Constructs a note event with consistent frame indices for the given sample rate.
    #[must_use]
    pub fn new(
        id: u64,
        start_sec: f64,
        end_sec: f64,
        sample_rate_hz: u32,
        midi_center: f64,
        confidence: ConfidenceClass,
        confidence_score: f32,
    ) -> Self {
        let start_frame = (start_sec * f64::from(sample_rate_hz)).round() as i64;
        let end_frame = (end_sec * f64::from(sample_rate_hz)).round() as i64;
        Self {
            id,
            start_sec,
            end_sec,
            start_frame,
            end_frame,
            sample_rate_hz,
            midi_center,
            confidence,
            confidence_score,
            excluded: false,
            user_approved: false,
            source: NoteSource::Automatic,
        }
    }

    /// Duration in seconds (never negative).
    #[must_use]
    pub fn duration_sec(&self) -> f64 {
        (self.end_sec - self.start_sec).max(0.0)
    }

    /// Whether this note is eligible for scoring and range fit calculations.
    /// Includes `Reliable` targets and manually approved notes that are not excluded.
    #[must_use]
    pub fn is_eligible(&self) -> bool {
        if self.excluded || self.duration_sec() <= 0.0 {
            return false;
        }
        self.confidence == ConfidenceClass::Reliable || self.user_approved
    }

    /// Whether this note represents candidate vocal time (reliable or ambiguous, not excluded).
    #[must_use]
    pub fn is_candidate_vocal(&self) -> bool {
        if self.excluded || self.duration_sec() <= 0.0 {
            return false;
        }
        self.confidence != ConfidenceClass::InsufficientEvidence || self.user_approved
    }

    /// Shifted MIDI pitch for a semitone offset `s`.
    #[must_use]
    pub fn shifted_midi(&self, semitone_shift: i8) -> f64 {
        self.midi_center + f64::from(semitone_shift)
    }
}

/// Raw frame-level pitch contour sample (e.g. 10 ms hop) preserved separately
/// from simplified note events (ANA-03).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PitchFrame {
    /// Timestamp in seconds at the centre of the analysis window.
    pub time_sec: f64,
    /// Sample frame index at `sample_rate_hz`.
    pub frame_index: i64,
    /// Sample rate in Hz.
    pub sample_rate_hz: u32,
    /// Estimated fundamental frequency in Hz, or `None` if unvoiced/silent.
    pub freq_hz: Option<f64>,
    /// Fractional MIDI equivalent of `freq_hz`.
    pub midi: Option<f64>,
    /// Voicing indicator in `[0.0, 1.0]`.
    pub voicing: f32,
    /// Estimator confidence in `[0.0, 1.0]`.
    pub confidence: f32,
    /// Whether the input frame clipped.
    pub clipped: bool,
}

/// Practice difficulty setting determining hit tolerance in cents (Section 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Difficulty {
    Beginner,
    #[default]
    Standard,
    Advanced,
}

impl Difficulty {
    /// Tolerance band in cents around target pitch.
    #[must_use]
    pub const fn tolerance_cents(self) -> f64 {
        match self {
            Self::Beginner => 50.0,
            Self::Standard => 35.0,
            Self::Advanced => 20.0,
        }
    }

    /// Real-time tolerance in seconds for a phrase entry to count as on time.
    #[must_use]
    pub const fn onset_tolerance_sec(self) -> f64 {
        match self {
            Self::Beginner => 0.120,
            Self::Standard => 0.080,
            Self::Advanced => 0.050,
        }
    }

    /// Human-readable label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Beginner => "Beginner (±50¢)",
            Self::Standard => "Standard (±35¢)",
            Self::Advanced => "Advanced (±20¢)",
        }
    }
}

/// Inclusive pitch span in fractional MIDI notes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VocalRange {
    pub low_midi: f64,
    pub high_midi: f64,
}

impl VocalRange {
    /// Creates a vocal range if `low_midi <= high_midi` and both are finite.
    #[must_use]
    pub fn new(low_midi: f64, high_midi: f64) -> Option<Self> {
        if !low_midi.is_finite() || !high_midi.is_finite() || low_midi > high_midi {
            return None;
        }
        Some(Self {
            low_midi,
            high_midi,
        })
    }

    /// Semitone span from low to high inclusive of endpoints difference.
    #[must_use]
    pub fn span_semitones(self) -> f64 {
        self.high_midi - self.low_midi
    }

    /// Whether `midi` lies within `[low_midi, high_midi]`.
    #[must_use]
    pub fn contains(self, midi: f64) -> bool {
        midi >= self.low_midi && midi <= self.high_midi
    }

    /// Distance in semitones outside the range (0.0 if inside).
    #[must_use]
    pub fn distance_outside(self, midi: f64) -> f64 {
        if midi < self.low_midi {
            self.low_midi - midi
        } else if midi > self.high_midi {
            midi - self.high_midi
        } else {
            0.0
        }
    }

    /// Human-readable range label such as `"A2–C4"`.
    #[must_use]
    pub fn label(self) -> String {
        format!(
            "{}–{}",
            midi_to_note_name(self.low_midi),
            midi_to_note_name(self.high_midi)
        )
    }
}

/// Local singer profile storing observed and confirmed comfortable spans separately (PRO-01).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SingerProfile {
    pub id: String,
    pub name: String,
    pub observed_range: Option<VocalRange>,
    pub comfortable_range: Option<VocalRange>,
    pub assessment_date_utc: Option<String>,
}

impl SingerProfile {
    /// Creates a new profile with no ranges yet (skip profiling allowed).
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            observed_range: None,
            comfortable_range: None,
            assessment_date_utc: None,
        }
    }

    /// Records a manual comfortable range entry without requiring microphone permission (PRO-01).
    pub fn set_comfortable_range(&mut self, range: VocalRange, timestamp_utc: Option<String>) {
        self.comfortable_range = Some(range);
        if timestamp_utc.is_some() {
            self.assessment_date_utc = timestamp_utc;
        }
    }

    /// Records an observed pitch measurement. Never expands `comfortable_range`
    /// automatically, satisfying PRO-01 ("A single outlier never expands the comfortable range").
    pub fn record_observed_pitch(&mut self, midi: f64) {
        if !midi.is_finite() {
            return;
        }
        match &mut self.observed_range {
            Some(obs) => {
                if midi < obs.low_midi {
                    obs.low_midi = midi;
                }
                if midi > obs.high_midi {
                    obs.high_midi = midi;
                }
            }
            None => {
                self.observed_range = Some(VocalRange {
                    low_midi: midi,
                    high_midi: midi,
                });
            }
        }
    }
}

/// Faults that can affect or interrupt an attempt (AUD-04, SCO-01).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttemptFault {
    DeviceLoss,
    StreamDiscontinuity,
    MicrophoneDenied,
    PlaybackLeakageDetected,
}
