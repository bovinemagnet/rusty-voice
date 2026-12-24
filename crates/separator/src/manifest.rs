//! Model manifest: describes a local separation model file, its licence and
//! provenance, its expected inputs and outputs, and the ONNX Runtime library
//! to load it with. Weights are never bundled or downloaded; the manifest
//! points at a file the user already has and pins it by SHA-256.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::engine::MAX_OVERLAP;
use crate::{SUPPORTED_SAMPLE_RATES_HZ, SeparationError};

/// Manifest schema this crate understands.
const SCHEMA_VERSION: u32 = 1;

/// Longest accepted manifest id.
const MAX_ID_LEN: usize = 48;

/// Largest accepted `segment_frames`. Far above any real model, and small
/// enough that the frame count never wraps when given to the runtime as `i64`.
const MAX_SEGMENT_FRAMES: usize = 1 << 24;

/// Model architecture, which fixes the pre- and post-processing around the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ModelFamily {
    /// Hybrid Transformer Demucs exported with the STFT and iSTFT outside the
    /// graph: inputs are the waveform and its complex-as-channels spectrogram,
    /// outputs are the time-branch waveforms and the frequency-branch spectrograms.
    /// JSON: `"HtDemucsHybrid"`.
    HtDemucsHybrid,
}

/// JSON manifest of a local separation model.
///
/// Relative `file` and `ort_dylib` paths are resolved against the manifest's
/// directory, made absolute, by [`load_manifest`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelManifest {
    /// Must be `1`.
    pub schema_version: u32,
    /// Short identifier matching `^[a-z0-9-]{1,48}$`; it becomes part of the
    /// algorithm version and of cache file names.
    pub id: String,
    pub family: ModelFamily,
    /// The `.onnx` weights file.
    pub file: PathBuf,
    /// Lower-case hexadecimal SHA-256 of `file`.
    pub sha256: String,
    /// Licence of the weights, for example `MIT`.
    pub licence: String,
    pub licence_url: String,
    /// Where the weights came from and how they were exported.
    pub provenance: String,
    /// Sample rate the model expects, in hertz; within
    /// [`SUPPORTED_SAMPLE_RATES_HZ`](crate::SUPPORTED_SAMPLE_RATES_HZ).
    pub sample_rate_hz: u32,
    /// Frames per model segment, at `sample_rate_hz`; `1..=16_777_216` (`1 << 24`).
    pub segment_frames: usize,
    /// Fraction of each segment shared with its neighbour, in `0.0..=0.99`
    /// (the segment engine's maximum).
    pub overlap: f32,
    /// Index of the vocals source in the model outputs.
    pub vocals_source_index: usize,
    /// Graph input names in role order; for [`ModelFamily::HtDemucsHybrid`]
    /// `[waveform, spectrogram]`.
    pub input_names: Vec<String>,
    /// Graph output names in role order; for [`ModelFamily::HtDemucsHybrid`]
    /// `[time branch, frequency branch]`.
    pub output_names: Vec<String>,
    /// ONNX Runtime shared library; when absent, `ORT_DYLIB_PATH` is used.
    /// Either must resolve to an absolute path; the library is never searched for.
    #[serde(default)]
    pub ort_dylib: Option<PathBuf>,
}

fn unavailable(msg: impl Into<String>) -> SeparationError {
    SeparationError::ModelUnavailable(msg.into())
}

/// Reads and validates a model manifest. Does not open the weights.
pub fn load_manifest(path: &Path) -> Result<ModelManifest, SeparationError> {
    let json = std::fs::read_to_string(path)
        .map_err(|e| unavailable(format!("cannot read manifest {}: {e}", path.display())))?;
    // Resolve against an absolute directory so a relative `ort_dylib` never
    // reaches the dynamic loader as a bare name it would search for.
    let absolute = std::path::absolute(path)
        .map_err(|e| unavailable(format!("cannot resolve manifest {}: {e}", path.display())))?;
    let base_dir = absolute.parent().unwrap_or(Path::new("/"));
    parse_manifest(&json, base_dir)
}

/// Parses and validates manifest JSON, resolving relative paths against `base_dir`.
pub(crate) fn parse_manifest(
    json: &str,
    base_dir: &Path,
) -> Result<ModelManifest, SeparationError> {
    let mut manifest: ModelManifest =
        serde_json::from_str(json).map_err(|e| unavailable(format!("invalid manifest: {e}")))?;
    manifest.validate()?;
    manifest.sha256.make_ascii_lowercase();
    manifest.file = base_dir.join(&manifest.file);
    manifest.ort_dylib = manifest.ort_dylib.map(|p| base_dir.join(p));
    Ok(manifest)
}

impl ModelManifest {
    /// Checks the fields that do not need the weights file.
    pub(crate) fn validate(&self) -> Result<(), SeparationError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(unavailable(format!(
                "manifest schema_version {} is not supported (expected {SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        let id_ok = (1..=MAX_ID_LEN).contains(&self.id.len())
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !id_ok {
            return Err(unavailable(format!(
                "manifest id {:?} must match ^[a-z0-9-]{{1,{MAX_ID_LEN}}}$",
                self.id
            )));
        }
        for (field, value) in [
            ("licence", &self.licence),
            ("licence_url", &self.licence_url),
            ("provenance", &self.provenance),
        ] {
            if value.trim().is_empty() {
                return Err(unavailable(format!("manifest {field} must not be empty")));
            }
        }
        if self.sha256.len() != 64 || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(unavailable("manifest sha256 must be 64 hexadecimal digits"));
        }
        if !SUPPORTED_SAMPLE_RATES_HZ.contains(&self.sample_rate_hz) {
            return Err(unavailable(format!(
                "manifest sample_rate_hz {} must be in {}..={}",
                self.sample_rate_hz,
                SUPPORTED_SAMPLE_RATES_HZ.start(),
                SUPPORTED_SAMPLE_RATES_HZ.end()
            )));
        }
        if !(1..=MAX_SEGMENT_FRAMES).contains(&self.segment_frames) {
            return Err(unavailable(format!(
                "manifest segment_frames {} must be in 1..={MAX_SEGMENT_FRAMES}",
                self.segment_frames
            )));
        }
        if !(0.0..=MAX_OVERLAP).contains(&self.overlap) {
            return Err(unavailable(format!(
                "manifest overlap {} must be in 0.0..={MAX_OVERLAP}",
                self.overlap
            )));
        }
        Ok(())
    }
}

/// Hex-encoded SHA-256 of the file at `path`, streamed so large weights and
/// corpus assets are never held in memory. Shared with the corpus loader.
#[cfg_attr(not(any(feature = "onnx", feature = "files")), allow(dead_code))]
pub(crate) fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut reader = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Outcome of [`check_file_sha256`]; each caller maps it into its own error type.
#[cfg_attr(not(any(feature = "onnx", feature = "files")), allow(dead_code))]
pub(crate) enum FileCheck {
    Matches,
    Missing(std::io::Error),
    Unreadable(std::io::Error),
    Mismatch { actual: String },
}

/// Hashes the file at `path` and compares it, ignoring case, with `expected`.
/// Shared by weights verification and the corpus loader.
#[cfg_attr(not(any(feature = "onnx", feature = "files")), allow(dead_code))]
pub(crate) fn check_file_sha256(path: &Path, expected: &str) -> FileCheck {
    match sha256_file(path) {
        Ok(actual) if actual.eq_ignore_ascii_case(expected) => FileCheck::Matches,
        Ok(actual) => FileCheck::Mismatch { actual },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileCheck::Missing(e),
        Err(e) => FileCheck::Unreadable(e),
    }
}

/// Checks that the weights file exists and matches the manifest's SHA-256.
/// Runs before any runtime library or session is touched.
#[cfg_attr(not(feature = "onnx"), allow(dead_code))]
pub(crate) fn verify_weights(manifest: &ModelManifest) -> Result<(), SeparationError> {
    let file = &manifest.file;
    match check_file_sha256(file, &manifest.sha256) {
        FileCheck::Matches => Ok(()),
        FileCheck::Missing(e) => Err(unavailable(format!("model file {}: {e}", file.display()))),
        FileCheck::Unreadable(e) => Err(unavailable(format!(
            "cannot read model file {}: {e}",
            file.display()
        ))),
        FileCheck::Mismatch { actual } => Err(unavailable(format!(
            "model file {} has sha256 {actual}, manifest expects {}",
            file.display(),
            manifest.sha256
        ))),
    }
}

/// Algorithm version of a model backend: `{id}+w{first 8 hex digits of sha256}+ov{overlap}
/// +sr{sample rate}+seg{segment frames}+src{vocals source index}+ort{runtime version}`.
/// It names cached stems, so it holds every setting that changes them.
/// Expects a manifest that passed validation.
#[cfg_attr(not(feature = "onnx"), allow(dead_code))]
pub(crate) fn algorithm_version(manifest: &ModelManifest, runtime_version: &str) -> String {
    format!(
        "{}+w{}+ov{}+sr{}+seg{}+src{}+ort{runtime_version}",
        manifest.id,
        manifest.sha256[..8].to_ascii_lowercase(),
        manifest.overlap,
        manifest.sample_rate_hz,
        manifest.segment_frames,
        manifest.vocals_source_index
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A valid manifest as JSON, for tests to modify.
    pub(crate) fn valid_manifest_json() -> serde_json::Value {
        serde_json::json!({
            "schema_version": 1,
            "id": "htdemucs-4s",
            "family": "HtDemucsHybrid",
            "file": "htdemucs.onnx",
            "sha256": format!("1a2b3c4d{}", "0".repeat(56)),
            "licence": "MIT",
            "licence_url": "https://github.com/adefossez/demucs/blob/main/LICENSE",
            "provenance": "demucs 4.1.0 htdemucs, STFT-outside-graph export",
            "sample_rate_hz": 44_100,
            "segment_frames": 343_980,
            "overlap": 0.25,
            "vocals_source_index": 3,
            "input_names": ["mix", "spec"],
            "output_names": ["time", "spec_out"]
        })
    }

    pub(crate) fn parse(value: &serde_json::Value) -> Result<ModelManifest, SeparationError> {
        parse_manifest(&value.to_string(), Path::new("/models"))
    }

    fn assert_unavailable_mentions(result: Result<ModelManifest, SeparationError>, word: &str) {
        match result {
            Err(SeparationError::ModelUnavailable(msg)) => {
                assert!(
                    msg.contains(word),
                    "message {msg:?} should mention {word:?}"
                );
            }
            other => panic!("expected ModelUnavailable mentioning {word:?}, got {other:?}"),
        }
    }

    #[test]
    fn valid_manifest_parses_and_resolves_paths() {
        let mut json = valid_manifest_json();
        json["ort_dylib"] = "lib/libonnxruntime.dylib".into();

        let manifest = parse(&json).expect("valid manifest");

        assert_eq!(manifest.family, ModelFamily::HtDemucsHybrid);
        assert_eq!(manifest.file, Path::new("/models/htdemucs.onnx"));
        assert_eq!(
            manifest.ort_dylib.as_deref(),
            Some(Path::new("/models/lib/libonnxruntime.dylib"))
        );
    }

    #[test]
    fn relative_manifest_path_resolves_to_absolute_paths() {
        // A temporary directory under the working directory, named relatively.
        let dir = tempfile::Builder::new()
            .prefix(".manifest-test")
            .tempdir_in(".")
            .unwrap();
        let cwd = std::env::current_dir().unwrap();
        let relative_dir = dir.path().strip_prefix(&cwd).unwrap();
        let manifest_path = relative_dir.join("htdemucs.json");
        assert!(manifest_path.is_relative(), "{}", manifest_path.display());
        let mut json = valid_manifest_json();
        json["ort_dylib"] = "libonnxruntime.dylib".into();
        std::fs::write(&manifest_path, json.to_string()).unwrap();

        let manifest = load_manifest(&manifest_path).expect("valid manifest");

        let base = cwd.join(relative_dir);
        assert!(manifest.file.is_absolute(), "{}", manifest.file.display());
        assert_eq!(manifest.file, base.join("htdemucs.onnx"));
        assert_eq!(
            manifest.ort_dylib.as_deref(),
            Some(base.join("libonnxruntime.dylib").as_path())
        );
    }

    #[test]
    fn manifest_requires_licence_and_provenance() {
        for field in ["licence", "licence_url", "provenance"] {
            for blank in ["", "   "] {
                let mut json = valid_manifest_json();
                json[field] = blank.into();
                assert_unavailable_mentions(parse(&json), field);
            }
            let mut json = valid_manifest_json();
            json.as_object_mut().unwrap().remove(field);
            assert_unavailable_mentions(parse(&json), field);
        }
    }

    #[test]
    fn manifest_id_rejects_path_characters() {
        let too_long = "a".repeat(MAX_ID_LEN + 1);
        for id in [
            "",
            "../evil",
            "a/b",
            "a\\b",
            "a.b",
            "a b",
            "HTDemucs",
            "htdemucs+ft",
            too_long.as_str(),
        ] {
            let mut json = valid_manifest_json();
            json["id"] = id.into();
            assert_unavailable_mentions(parse(&json), "id");
        }
        for id in ["htdemucs-4s", "a", "0-9", &"z".repeat(MAX_ID_LEN)] {
            let mut json = valid_manifest_json();
            json["id"] = id.into();
            assert!(parse(&json).is_ok(), "id {id:?} should be accepted");
        }
    }

    #[test]
    fn manifest_rejects_malformed_hash_and_values() {
        let cases: [(&str, serde_json::Value); 6] = [
            ("sha256", "1a2b".into()),
            ("sha256", "g".repeat(64).into()),
            ("schema_version", 2.into()),
            ("segment_frames", 0.into()),
            ("sample_rate_hz", 0.into()),
            ("overlap", 1.0.into()),
        ];
        for (field, value) in cases {
            let mut json = valid_manifest_json();
            json[field] = value;
            assert_unavailable_mentions(parse(&json), field);
        }
    }

    #[test]
    fn manifest_rejects_sample_rate_outside_supported_range() {
        for rate in [7_999, 384_001, 1_000_000_007] {
            let mut json = valid_manifest_json();
            json["sample_rate_hz"] = rate.into();
            assert_unavailable_mentions(parse(&json), "sample_rate_hz");
        }
        for rate in [8_000, 384_000] {
            let mut json = valid_manifest_json();
            json["sample_rate_hz"] = rate.into();
            assert!(parse(&json).is_ok(), "{rate} Hz should be accepted");
        }
    }

    #[test]
    fn manifest_rejects_overlap_above_engine_maximum() {
        // The engine clamps overlap to 0.99; a larger value would put an
        // overlap into the algorithm version that the engine never uses.
        for overlap in [0.995, 0.999_9] {
            let mut json = valid_manifest_json();
            json["overlap"] = overlap.into();
            assert_unavailable_mentions(parse(&json), "overlap");
        }
        let mut json = valid_manifest_json();
        json["overlap"] = 0.99.into();
        assert!(parse(&json).is_ok(), "overlap 0.99 should be accepted");
    }

    #[test]
    fn manifest_rejects_segment_frames_above_maximum() {
        // `usize::MAX` would wrap to -1, the graph's dynamic-dimension wildcard.
        for frames in [(1_u64 << 24) + 1, u64::MAX] {
            let mut json = valid_manifest_json();
            json["segment_frames"] = frames.into();
            assert_unavailable_mentions(parse(&json), "segment_frames");
        }
        let mut json = valid_manifest_json();
        json["segment_frames"] = (1_u64 << 24).into();
        assert!(parse(&json).is_ok(), "1 << 24 frames should be accepted");
    }

    #[test]
    fn version_string_encodes_weights_and_settings() {
        let manifest = parse(&valid_manifest_json()).unwrap();
        let version = algorithm_version(&manifest, "1.31");
        assert_eq!(
            version,
            "htdemucs-4s+w1a2b3c4d+ov0.25+sr44100+seg343980+src3+ort1.31"
        );

        // Stems made with one of these changed must not be taken for the others.
        let changes: [fn(&mut ModelManifest); 5] = [
            |m| m.sha256 = format!("ffffffff{}", "0".repeat(56)),
            |m| m.overlap = 0.5,
            |m| m.sample_rate_hz = 48_000,
            |m| m.segment_frames = 343_981,
            |m| m.vocals_source_index = 2,
        ];
        for change in changes {
            let mut other = manifest.clone();
            change(&mut other);
            assert_ne!(algorithm_version(&other, "1.31"), version);
        }
        assert_ne!(algorithm_version(&manifest, "1.32"), version);
    }

    #[test]
    fn longest_version_string_fits_the_stem_cache() {
        let mut json = valid_manifest_json();
        json["id"] = "a".repeat(MAX_ID_LEN).into();
        json["segment_frames"] = MAX_SEGMENT_FRAMES.into();
        let mut manifest = parse(&json).unwrap();
        manifest.vocals_source_index = usize::MAX;
        // Written without an exponent, so the smallest overlap is the longest.
        manifest.overlap = f32::from_bits(1);
        // The cache refuses versions over 256 bytes and adds 32 to make a file name,
        // which most file systems limit to 255.
        let len = algorithm_version(&manifest, "build-01234567").len();
        assert!(len <= 200, "{len} bytes");
    }
}
