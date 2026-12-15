//! Real-time CPAL audio device discovery, lock-free playback and capture
//! streams, microphone permission/lifecycle handling, loopback calibration,
//! presentation-clock timing, and device-loss recovery (AUD-01..04, Section 7 & 8).
//!
//! Real-time invariant: CPAL callbacks only read/write bounded preallocated
//! lock-free ring buffers and atomics. Zero heap allocations, blocking locks,
//! file I/O, logging, or inference ever execute inside an audio callback.

pub mod devices;
pub mod engine;
pub mod negotiation;

pub use devices::{AudioDeviceInfo, DeviceInventory, enumerate_devices};
pub use engine::{
    ActiveInputStream, ActiveOutputStream, AudioBackend, AudioCommand, AudioEngine, AudioError,
    AudioEvent, AudioTelemetry, AudioWorkerCore, CapturedSample, LivePitchPoint, MicStatus,
    MonitorSample, OutputFrame, OutputPresentationEvent, SharedCallbackState,
};
pub use negotiation::{
    BufferSizeCapability, CandidateStreamRange, NegotiatedSampleFormat, NegotiatedStreamConfig,
    PREFERRED_BUFFER_FRAMES, negotiate_input_config, negotiate_output_config,
};
