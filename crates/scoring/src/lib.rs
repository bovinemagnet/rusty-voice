//! Deterministic pitch math, vocal range fitting, profile guidance, and
//! phrase scoring for Rusty Voice.
//!
//! This crate has zero UI or audio device dependencies so every calculation
//! can be tested deterministically and reused identically by offline fixtures
//! and the desktop application.

pub mod fit;
pub mod model;
pub mod octave;
pub mod onset;
pub mod pitch_math;
pub mod profile;
pub mod progress;
pub mod session;
pub mod tempo;
pub mod time;
pub mod warmup;

pub use fit::{
    Excursion, FitSummary, PhraseDemand, RangeEndpoint, RangeSummary, ShiftEvaluation,
    compute_fit_summary, compute_range_summary, evaluate_shift,
};
pub use model::{
    AttemptFault, ConfidenceClass, Difficulty, NoteEvent, NoteSource, PitchFrame, SingerProfile,
    VocalRange,
};
pub use octave::{
    MAX_OCTAVE_SHIFT, MIN_OCTAVE_SHIFT, octave_context_suffix, octave_readout, range_fit_readout,
    target_shift,
};
pub use onset::{
    OnsetCoaching, OnsetConfig, OnsetDetail, OnsetSummary, OnsetVerdict, history_timing_suffix,
    score_onsets, timing_readout,
};
pub use pitch_math::{
    cents_error, format_deviation_feedback, hz_to_midi, midi_cents_error, midi_to_hz,
    midi_to_note_name, parse_note_name,
};
pub use profile::{
    REQUIRED_STABLE_ATTEMPTS, REQUIRED_STABLE_HOLD_SEC, RangeExerciseDirection, RangeExerciseEvent,
    RangeExerciseState,
};
pub use progress::{
    PhraseProgress, Trend, TrendDirection, TrendStatus, fastest_passing_speed, pitch_trend,
    pitch_trend_readout, tempo_reached_readout, timing_trend, timing_trend_readout,
};
pub use session::{
    CoachingPrompt, NoteScoreDetail, PhraseScoreSummary, ScoringConfig, SingerSample,
    detect_playback_leakage, score_phrase,
};
pub use tempo::TempoLadder;
pub use time::SamplePosition;
pub use warmup::{
    WARMUP_HOLD_SEC, WARMUP_PATTERN, WARMUP_SPAN_SEMITONES, WarmupEvent, WarmupState, WarmupStep,
    warmup_prompt, warmup_steps, warmup_summary, warmup_unavailable_reason,
};
