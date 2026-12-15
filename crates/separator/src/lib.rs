//! Standalone vocal separation: the fallible, progress-reporting `VocalSeparator`
//! trait and a deterministic pure-Rust spectral centre-channel backend.
//!
//! This crate has no dependency on other Rusty Voice crates so it can be
//! extracted as an independent module.

mod engine;
#[cfg(feature = "files")]
mod files;
pub mod metrics;
mod resample;
mod spectral;

pub use engine::{ModelRunner, SegmentEngine};
pub use spectral::{SeparatedStems, SeparationError, SpectralCenterVocalSeparator, VocalSeparator};

#[cfg(feature = "files")]
pub use files::{DecodedSource, decode_file, separate_file};
