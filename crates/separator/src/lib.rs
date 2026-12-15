//! Standalone vocal separation: the fallible, progress-reporting `VocalSeparator`
//! trait, a deterministic pure-Rust spectral centre-channel backend and, with
//! the opt-in `onnx` feature, a local ONNX model backend (HTDemucs).
//!
//! This crate has no dependency on other Rusty Voice crates so it can be
//! extracted as an independent module.

use std::ops::RangeInclusive;

#[cfg(feature = "files")]
pub mod corpus;
mod engine;
#[cfg(feature = "files")]
mod files;
mod manifest;
pub mod metrics;
#[cfg(feature = "onnx")]
mod onnx;
mod resample;
mod spectral;
mod stft;

pub use engine::{ModelRunner, SegmentEngine};
pub use manifest::{ModelFamily, ModelManifest, load_manifest};
#[cfg(feature = "onnx")]
pub use onnx::{OnnxRunner, load_onnx_separator};
pub use spectral::{SeparatedStems, SeparationError, SpectralCenterVocalSeparator, VocalSeparator};

#[cfg(feature = "files")]
pub use files::{DecodedSource, decode_file, separate_file};

/// Input and model sample rates, in hertz, that the segment engine, the file
/// front-end and model manifests accept. Bounding the rate bounds the
/// resampler's buffers: an extreme or near-prime rate would otherwise size
/// them to gigabytes.
pub const SUPPORTED_SAMPLE_RATES_HZ: RangeInclusive<u32> = 8_000..=384_000;
