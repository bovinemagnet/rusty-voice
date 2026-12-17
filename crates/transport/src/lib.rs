//! Playback transport, sample-accurate clock synchronisation, calibration,
//! duration-preserving pitch shifting, stem mixing, and resampling
//! (PRD Sections 4 & 7: AUD-03, PRA-01..04).

pub mod calibration;
pub mod clock;
pub mod engine;
pub mod pitch_shift;
pub mod resample;

pub use calibration::{
    CalibrationResult, CalibrationSignal, estimate_loopback_offset, generate_calibration_signal,
};
pub use clock::{DeviceRouteSignature, DeviceTimingModel, LatencyComponents};
pub use engine::{
    AudioSource, LoopRegion, MAX_PLAYBACK_SPEED, MIN_PLAYBACK_SPEED, PracticeMode, ReferenceTone,
    TransportBlockMeta, TransportEngine,
};
pub use pitch_shift::PitchShifter;
pub use resample::{resample_linear_cubic, resample_mono};
