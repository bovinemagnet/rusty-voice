//! Real-time CPAL audio device discovery, lock-free playback and capture
//! streams, microphone permission/lifecycle handling, loopback calibration,
//! and device-loss recovery (AUD-01..04, Section 7 & 8).
//!
//! Real-time invariant: CPAL callbacks only read/write bounded preallocated
//! lock-free ring buffers and atomics. Zero heap allocations, blocking locks,
//! file I/O, logging, or inference ever execute inside an audio callback.

pub mod devices;
pub mod engine;

pub use devices::{AudioDeviceInfo, DeviceInventory, enumerate_devices};
pub use engine::{AudioCommand, AudioEngine, AudioEvent, AudioTelemetry, MicStatus};
