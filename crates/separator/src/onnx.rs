//! Opt-in ONNX Runtime backend (`onnx` feature) with the HTDemucs adapter.
//!
//! [`load_onnx_separator`] checks the weights against the manifest's SHA-256,
//! loads ONNX Runtime from the manifest's `ort_dylib` or an absolute
//! `ORT_DYLIB_PATH` (never downloaded, never searched for), opens the session, and compares
//! the graph's inputs and outputs with the manifest before any audio runs.
//! ONNX Runtime telemetry is disabled when the environment is created, so
//! nothing leaves the machine (PRD §8).
//!
//! [`OnnxRunner`] is a [`ModelRunner`]: the [`SegmentEngine`] owns
//! normalisation, segmentation and resampling, and hands the runner one
//! normalised stereo segment at a time.
//!
//! # HTDemucs I/O (STFT outside the graph)
//!
//! For [`ModelFamily::HtDemucsHybrid`], with `N = segment_frames`,
//! `T = ceil(N / 1024)` and `S` sources, the manifest names in role order are:
//!
//! - inputs: waveform `[1, 2, N]`, spectrogram `[1, 4, 2048, T]` laid out as
//!   left real, left imaginary, right real, right imaginary (demucs `_magnitude`
//!   with complex-as-channels);
//! - outputs: time branch `[1, S, 2, N]`, frequency branch `[1, S, 4, 2048, T]`
//!   in the input spectrogram layout (demucs `_mask` with complex-as-channels).
//!
//! The vocal estimate is the time branch plus the iSTFT (`_ispec`) of the
//! frequency branch for source `vocals_source_index`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::{Outlet, Tensor, TensorElementType, ValueType};
use rustfft::num_complex::Complex;
use sha2::{Digest, Sha256};

use crate::SeparationError;
use crate::engine::{ModelRunner, SegmentEngine};
use crate::manifest::{ModelFamily, ModelManifest, algorithm_version, verify_weights};
use crate::stft::{istft, stft};

/// HTDemucs STFT size and hop (demucs `htdemucs.py`: `nfft=4096`, `hop_length=nfft // 4`).
const N_FFT: usize = 4096;
const HOP: usize = N_FFT / 4;
/// Frequency bins after dropping the Nyquist bin.
const BINS: usize = N_FFT / 2;
/// Spectrogram channels: real and imaginary parts of left and right.
const SPEC_CHANNELS: usize = 4;

/// ONNX Runtime allows one environment per process; it is created on first
/// use from the first runtime library loaded and shared afterwards.
static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);

/// Names and shapes of a graph's inputs or outputs.
type TensorShapes = Vec<(String, Vec<i64>)>;

fn unavailable(msg: impl Into<String>) -> SeparationError {
    SeparationError::ModelUnavailable(msg.into())
}

fn backend(msg: impl Into<String>) -> SeparationError {
    SeparationError::Backend(msg.into())
}

/// [`ModelRunner`] backed by an ONNX Runtime session.
pub struct OnnxRunner {
    /// `Session::run` takes `&mut self` in `ort` 2.0.0-rc.15; segments run one
    /// at a time, so the lock is never contended.
    session: Mutex<Session>,
    family: ModelFamily,
    sample_rate_hz: u32,
    segment_frames: usize,
    vocals_source_index: usize,
    input_names: Vec<String>,
    output_names: Vec<String>,
}

impl ModelRunner for OnnxRunner {
    fn model_sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    fn segment_frames(&self) -> usize {
        self.segment_frames
    }

    fn run_segment(
        &self,
        left: &[f32],
        right: &[f32],
    ) -> Result<(Vec<f32>, Vec<f32>), SeparationError> {
        match self.family {
            ModelFamily::HtDemucsHybrid => self.run_htdemucs(left, right),
        }
    }
}

impl OnnxRunner {
    fn run_htdemucs(
        &self,
        left: &[f32],
        right: &[f32],
    ) -> Result<(Vec<f32>, Vec<f32>), SeparationError> {
        let n = left.len();
        let spectrograms = [stft(left, N_FFT, HOP), stft(right, N_FFT, HOP)];
        let frames = spectrograms[0].len();
        let spec = pack_spectrogram([&spectrograms[0], &spectrograms[1]]);
        drop(spectrograms);
        let mix: Vec<f32> = left.iter().chain(right).copied().collect();

        let tensor_err = |e: ort::Error| backend(format!("cannot build model input: {e}"));
        let mix = Tensor::from_array(([1, 2, n], mix)).map_err(tensor_err)?;
        let spec =
            Tensor::from_array(([1, SPEC_CHANNELS, BINS, frames], spec)).map_err(tensor_err)?;

        let mut session = self
            .session
            .lock()
            .map_err(|_| backend("ONNX session lock poisoned"))?;
        let outputs = session
            .run(ort::inputs![
                self.input_names[0].as_str() => mix,
                self.input_names[1].as_str() => spec,
            ])
            .map_err(|e| backend(format!("ONNX inference failed: {e}")))?;
        let time = self.output_data(&outputs, 0, &[2, n as i64])?;
        let freq = self.output_data(
            &outputs,
            1,
            &[SPEC_CHANNELS as i64, BINS as i64, frames as i64],
        )?;
        let [vocal_left, vocal_right] = unpack_vocals(time, freq, self.vocals_source_index, n);
        Ok((vocal_left, vocal_right))
    }

    /// Data of output `role`, checking its shape is `[1, S, inner...]` with
    /// `S > vocals_source_index`.
    fn output_data<'a>(
        &self,
        outputs: &'a ort::session::SessionOutputs<'_>,
        role: usize,
        inner: &[i64],
    ) -> Result<&'a [f32], SeparationError> {
        let name = &self.output_names[role];
        let value = outputs
            .get(name)
            .ok_or_else(|| backend(format!("model produced no output {name}")))?;
        let (shape, data) = value
            .try_extract_tensor::<f32>()
            .map_err(|e| backend(format!("output {name} is not a float32 tensor: {e}")))?;
        let sources = shape.get(1).copied().unwrap_or(0);
        if shape.len() != inner.len() + 2
            || shape[0] != 1
            || shape[2..] != *inner
            || sources <= self.vocals_source_index as i64
        {
            return Err(backend(format!(
                "output {name} has shape {:?}, expected [1, S > {}, {inner:?}]",
                &shape[..],
                self.vocals_source_index
            )));
        }
        Ok(data)
    }
}

/// Loads an ONNX separation model described by `manifest` (see [`crate::load_manifest`]).
///
/// Returns [`SeparationError::ModelUnavailable`] when the weights are missing
/// or differ from the manifest's SHA-256, when no ONNX Runtime library is
/// configured or it fails to load, or when the graph's inputs and outputs
/// differ from the manifest.
pub fn load_onnx_separator(
    manifest: &ModelManifest,
) -> Result<SegmentEngine<OnnxRunner>, SeparationError> {
    load_with(manifest, open_session)
}

/// [`load_onnx_separator`] with the session opener injected, so the checks
/// that precede it can be tested without ONNX Runtime.
fn load_with(
    manifest: &ModelManifest,
    open: impl FnOnce(&ModelManifest) -> Result<(Session, String), SeparationError>,
) -> Result<SegmentEngine<OnnxRunner>, SeparationError> {
    manifest.validate()?;
    verify_weights(manifest)?;
    let (session, runtime_version) = open(manifest)?;
    let inputs = outlet_shapes(session.inputs())?;
    let outputs = outlet_shapes(session.outputs())?;
    check_io(manifest, &inputs, &outputs)?;
    let runner = OnnxRunner {
        session: Mutex::new(session),
        family: manifest.family,
        sample_rate_hz: manifest.sample_rate_hz,
        segment_frames: manifest.segment_frames,
        vocals_source_index: manifest.vocals_source_index,
        input_names: manifest.input_names.clone(),
        output_names: manifest.output_names.clone(),
    };
    Ok(SegmentEngine::new(
        runner,
        manifest.overlap,
        algorithm_version(manifest, &runtime_version),
    ))
}

fn open_session(manifest: &ModelManifest) -> Result<(Session, String), SeparationError> {
    let dylib = resolve_ort_dylib(manifest, std::env::var_os("ORT_DYLIB_PATH"))?;
    let environment = environment(&dylib)?;
    // Safe now: the runtime library is loaded, so `ort::info` cannot panic.
    let version = runtime_version(ort::info());
    let session = Session::builder(&environment)
        .map_err(|e| unavailable(format!("cannot configure ONNX session: {e}")))?
        .commit_from_file(&manifest.file)
        .map_err(|e| {
            unavailable(format!(
                "cannot load model {}: {e}",
                manifest.file.display()
            ))
        })?;
    Ok((session, version))
}

/// The process-wide ONNX Runtime environment, loading `dylib` on first use.
/// Later calls reuse the first library loaded, whatever `dylib` they pass.
fn environment(dylib: &Path) -> Result<Environment, SeparationError> {
    let mut slot = ENVIRONMENT
        .lock()
        .map_err(|_| backend("ONNX Runtime environment lock poisoned"))?;
    if let Some(environment) = slot.as_ref() {
        return Ok(environment.clone());
    }
    // `init_from` must come before any other `ort` call: without it `ort`
    // panics when the library is missing instead of returning an error.
    let environment = ort::init_from(dylib)
        .map_err(|e| {
            unavailable(format!(
                "cannot load ONNX Runtime library {}: {e}",
                dylib.display()
            ))
        })?
        // `ort` enables ONNX Runtime telemetry by default. PRD §8 keeps
        // inference local-first: nothing about the user's audio or usage
        // leaves the machine, so telemetry is always switched off.
        .with_telemetry(false)
        .build()
        .map_err(|e| unavailable(format!("cannot create ONNX Runtime environment: {e}")))?;
    *slot = Some(environment.clone());
    Ok(environment)
}

/// The runtime library: the manifest's `ort_dylib`, else `ORT_DYLIB_PATH`.
/// The path must be absolute: a relative one, above all a bare file name,
/// would let the dynamic loader search the system for a library.
fn resolve_ort_dylib(
    manifest: &ModelManifest,
    env_path: Option<OsString>,
) -> Result<PathBuf, SeparationError> {
    let path = match (&manifest.ort_dylib, env_path) {
        (Some(path), _) => path.clone(),
        (None, Some(path)) if !path.is_empty() => PathBuf::from(path),
        _ => {
            return Err(unavailable(
                "no ONNX Runtime library: set ort_dylib in the manifest or ORT_DYLIB_PATH",
            ));
        }
    };
    if !path.is_absolute() {
        return Err(unavailable(format!(
            "ONNX Runtime library path {} must be absolute",
            path.display()
        )));
    }
    Ok(path)
}

/// `major.minor` of the loaded runtime from its build information
/// (`git-branch=rel-1.31.0`), or `build-{first 8 hex digits of its SHA-256}` for builds
/// not cut from a release branch, so that two of them are not taken for the same runtime.
fn runtime_version(build_info: &str) -> String {
    let version = build_info.split("rel-").nth(1).and_then(|rest| {
        let mut parts = rest.split('.');
        let major = parts.next()?;
        let minor: String = parts
            .next()?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        (numeric(major) && numeric(&minor)).then(|| format!("{major}.{minor}"))
    });
    version.unwrap_or_else(|| {
        let digest = Sha256::digest(build_info);
        let hex: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
        format!("build-{hex}")
    })
}

/// Names and shapes of float32 tensor inputs or outputs; dynamic dimensions are `-1`.
fn outlet_shapes(outlets: &[Outlet]) -> Result<TensorShapes, SeparationError> {
    outlets
        .iter()
        .map(|outlet| match outlet.dtype() {
            ValueType::Tensor {
                ty: TensorElementType::Float32,
                shape,
                ..
            } => Ok((outlet.name().to_string(), shape.to_vec())),
            other => Err(unavailable(format!(
                "model tensor {} is {other:?}, expected a float32 tensor",
                outlet.name()
            ))),
        })
        .collect()
}

/// Compares the graph's inputs and outputs with the manifest's names, in role order,
/// and with the shapes the model family requires.
fn check_io(
    manifest: &ModelManifest,
    inputs: &[(String, Vec<i64>)],
    outputs: &[(String, Vec<i64>)],
) -> Result<(), SeparationError> {
    match manifest.family {
        ModelFamily::HtDemucsHybrid => {
            let n = manifest.segment_frames as i64;
            let frames = manifest.segment_frames.div_ceil(HOP) as i64;
            let (bins, spec) = (BINS as i64, SPEC_CHANNELS as i64);
            // -1 stands for the number of sources, which the manifest does not fix.
            check_roles(
                "input",
                &manifest.input_names,
                inputs,
                &[vec![1, 2, n], vec![1, spec, bins, frames]],
            )?;
            check_roles(
                "output",
                &manifest.output_names,
                outputs,
                &[vec![1, -1, 2, n], vec![1, -1, spec, bins, frames]],
            )?;
            for sources in outputs.iter().filter_map(|(_, shape)| shape.get(1)) {
                if *sources >= 0 && manifest.vocals_source_index as i64 >= *sources {
                    return Err(unavailable(format!(
                        "manifest vocals_source_index {} is out of range for {sources} sources",
                        manifest.vocals_source_index
                    )));
                }
            }
            Ok(())
        }
    }
}

/// Matches the graph's tensors to the manifest's names in role order and
/// checks each shape; `-1` on either side matches any dimension.
fn check_roles(
    kind: &str,
    names: &[String],
    actual: &[(String, Vec<i64>)],
    expected: &[Vec<i64>],
) -> Result<(), SeparationError> {
    let graph_names = || {
        actual
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if names.len() != expected.len() || actual.len() != expected.len() {
        return Err(unavailable(format!(
            "model {kind}s [{}] do not match manifest {kind}_names {names:?} ({} expected)",
            graph_names(),
            expected.len()
        )));
    }
    for (name, want) in names.iter().zip(expected) {
        let (_, shape) = actual
            .iter()
            .find(|(actual_name, _)| actual_name == name)
            .ok_or_else(|| {
                unavailable(format!(
                    "manifest {kind} {name} is not in the model (model has [{}])",
                    graph_names()
                ))
            })?;
        let matches = shape.len() == want.len()
            && shape
                .iter()
                .zip(want)
                .all(|(&got, &want)| got == want || got < 0 || want < 0);
        if !matches {
            return Err(unavailable(format!(
                "model {kind} {name} has shape {shape:?}, expected {want:?}"
            )));
        }
    }
    Ok(())
}

/// Packs left and right spectrograms (`[frame][bin]`) into the `[4, BINS, T]`
/// complex-as-channels layout of demucs `_magnitude`.
fn pack_spectrogram(channels: [&[Vec<Complex<f32>>]; 2]) -> Vec<f32> {
    let frames = channels[0].len();
    let plane = BINS * frames;
    let mut packed = vec![0.0_f32; SPEC_CHANNELS * plane];
    for (c, spectrogram) in channels.iter().enumerate() {
        let (re, im) = packed[2 * c * plane..(2 * c + 2) * plane].split_at_mut(plane);
        for (t, frame) in spectrogram.iter().enumerate() {
            for (f, z) in frame.iter().enumerate() {
                re[f * frames + t] = z.re;
                im[f * frames + t] = z.im;
            }
        }
    }
    packed
}

/// Vocal estimate for each channel from the time-branch output `[1, S, 2, n]`
/// and frequency-branch output `[1, S, 4, BINS, T]`: time branch plus iSTFT.
fn unpack_vocals(
    time: &[f32],
    freq: &[f32],
    vocals_source_index: usize,
    n: usize,
) -> [Vec<f32>; 2] {
    let frames = n.div_ceil(HOP);
    let plane = BINS * frames;
    let time = &time[vocals_source_index * 2 * n..(vocals_source_index + 1) * 2 * n];
    let freq = &freq[vocals_source_index * SPEC_CHANNELS * plane..][..SPEC_CHANNELS * plane];
    std::array::from_fn(|c| {
        let (re, im) = freq[2 * c * plane..(2 * c + 2) * plane].split_at(plane);
        let spectrogram: Vec<Vec<Complex<f32>>> = (0..frames)
            .map(|t| {
                (0..BINS)
                    .map(|f| Complex::new(re[f * frames + t], im[f * frames + t]))
                    .collect()
            })
            .collect();
        istft(&spectrogram, N_FFT, HOP, n)
            .iter()
            .zip(&time[c * n..(c + 1) * n])
            .map(|(spectral, temporal)| spectral + temporal)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Write;

    use super::*;
    use crate::manifest::tests::{parse, valid_manifest_json};

    fn manifest_for(file: &std::path::Path, sha256: &str) -> ModelManifest {
        let mut json = valid_manifest_json();
        json["file"] = file.to_str().unwrap().into();
        json["sha256"] = sha256.into();
        parse(&json).expect("valid manifest")
    }

    fn assert_unavailable_mentions<T>(result: Result<T, SeparationError>, word: &str) {
        match result {
            Err(SeparationError::ModelUnavailable(msg)) => {
                assert!(
                    msg.contains(word),
                    "message {msg:?} should mention {word:?}"
                );
            }
            Err(other) => panic!("expected ModelUnavailable mentioning {word:?}, got {other:?}"),
            Ok(_) => panic!("expected ModelUnavailable mentioning {word:?}, got Ok"),
        }
    }

    fn lcg_noise(len: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect()
    }

    /// Names and shapes of a well-formed HTDemucs export for the test manifest.
    fn htdemucs_io(sources: i64) -> (TensorShapes, TensorShapes) {
        let n = 343_980;
        let t = 336;
        (
            vec![
                ("mix".to_string(), vec![1, 2, n]),
                ("spec".to_string(), vec![1, 4, 2048, t]),
            ],
            vec![
                ("time".to_string(), vec![1, sources, 2, n]),
                ("spec_out".to_string(), vec![1, sources, 4, 2048, t]),
            ],
        )
    }

    #[test]
    fn hash_mismatch_is_rejected_before_load() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"not the expected weights").unwrap();
        let manifest = manifest_for(file.path(), &"0".repeat(64));
        let opened = Cell::new(false);

        let result = load_with(&manifest, |_| {
            opened.set(true);
            Err(backend("session opened"))
        });

        assert_unavailable_mentions(result, "sha256");
        assert!(!opened.get(), "the session must not be created");
    }

    #[test]
    fn missing_model_file_is_model_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent.onnx");
        let manifest = manifest_for(&missing, &"0".repeat(64));

        assert_unavailable_mentions(load_onnx_separator(&manifest), "absent.onnx");
    }

    #[test]
    fn missing_runtime_library_is_model_unavailable() {
        let mut manifest = manifest_for(std::path::Path::new("/models/m.onnx"), &"0".repeat(64));

        assert_unavailable_mentions(resolve_ort_dylib(&manifest, None), "ORT_DYLIB_PATH");
        assert_unavailable_mentions(
            resolve_ort_dylib(&manifest, Some(OsString::new())),
            "ORT_DYLIB_PATH",
        );
        // Platform-absolute paths (a leading `/` is not absolute on Windows).
        let env_lib = std::env::temp_dir()
            .join("env")
            .join("libonnxruntime.dylib");
        let manifest_lib = std::env::temp_dir()
            .join("manifest")
            .join("libonnxruntime.dylib");
        assert_eq!(
            resolve_ort_dylib(&manifest, Some(env_lib.clone().into())).unwrap(),
            env_lib
        );
        manifest.ort_dylib = Some(manifest_lib.clone());
        assert_eq!(
            resolve_ort_dylib(&manifest, Some(env_lib.into())).unwrap(),
            manifest_lib,
            "the manifest wins over the environment"
        );
    }

    #[test]
    fn relative_runtime_library_is_never_searched_for() {
        let mut manifest = manifest_for(std::path::Path::new("/models/m.onnx"), &"0".repeat(64));

        // A bare leaf name would make the dynamic loader search the system paths.
        assert_unavailable_mentions(
            resolve_ort_dylib(&manifest, Some("libonnxruntime.dylib".into())),
            "absolute",
        );
        assert_unavailable_mentions(
            resolve_ort_dylib(&manifest, Some("lib/libonnxruntime.dylib".into())),
            "absolute",
        );
        manifest.ort_dylib = Some(PathBuf::from("libonnxruntime.dylib"));
        assert_unavailable_mentions(resolve_ort_dylib(&manifest, None), "absolute");
    }

    #[test]
    fn runtime_version_reads_release_branch() {
        assert_eq!(
            runtime_version(
                "ORT Build Info: git-branch=rel-1.31.0, git-commit-id=26250ae, build type=Release"
            ),
            "1.31"
        );
    }

    #[test]
    fn runtimes_without_a_release_branch_are_told_apart() {
        let one = runtime_version("ORT Build Info: git-branch=main, git-commit-id=26250ae");
        let other = runtime_version("ORT Build Info: git-branch=main, git-commit-id=9c1f3d2");
        assert_ne!(one, other);
        assert_eq!(one.len(), "build-01234567".len(), "{one}");
        assert!(one.starts_with("build-"), "{one}");
    }

    #[test]
    fn manifest_io_mismatch_is_typed_error() {
        let manifest = parse(&valid_manifest_json()).unwrap();
        let (inputs, outputs) = htdemucs_io(4);
        check_io(&manifest, &inputs, &outputs).expect("matching I/O");

        // Dynamic dimensions are accepted.
        let (mut dynamic_inputs, mut dynamic_outputs) = htdemucs_io(-1);
        dynamic_inputs[0].1[2] = -1;
        dynamic_outputs[1].1[4] = -1;
        check_io(&manifest, &dynamic_inputs, &dynamic_outputs).expect("dynamic dimensions");

        // A name the graph does not have.
        let mut renamed = inputs.clone();
        renamed[1].0 = "magspec".to_string();
        assert_unavailable_mentions(check_io(&manifest, &renamed, &outputs), "spec");

        // Output roles swapped in the manifest.
        let mut swapped = manifest.clone();
        swapped.output_names.reverse();
        assert_unavailable_mentions(check_io(&swapped, &inputs, &outputs), "shape");

        // A graph exported for a different segment length.
        let (short_inputs, short_outputs) = {
            let (mut i, mut o) = htdemucs_io(4);
            i[0].1[2] = 44_100;
            o[0].1[3] = 44_100;
            (i, o)
        };
        assert_unavailable_mentions(check_io(&manifest, &short_inputs, &short_outputs), "shape");

        // Vocals index beyond the model's sources.
        let (two_in, two_out) = htdemucs_io(2);
        assert_unavailable_mentions(
            check_io(&manifest, &two_in, &two_out),
            "vocals_source_index",
        );

        // An extra graph input the manifest does not describe.
        let mut extra = inputs.clone();
        extra.push(("shift".to_string(), vec![1]));
        assert_unavailable_mentions(check_io(&manifest, &extra, &outputs), "input");
    }

    #[test]
    fn htdemucs_unpacking_sums_time_and_frequency_branches() {
        let n = 8 * HOP;
        let left = lcg_noise(n, 1);
        let right = lcg_noise(n, 2);
        let (left_spec, right_spec) = (stft(&left, N_FFT, HOP), stft(&right, N_FFT, HOP));
        let frames = left_spec.len();
        let packed = pack_spectrogram([&left_spec, &right_spec]);
        assert_eq!(packed.len(), SPEC_CHANNELS * BINS * frames);
        // Layout [channel][bin][frame], channels left re, left im, right re, right im.
        let at = |c: usize, f: usize, t: usize| packed[(c * BINS + f) * frames + t];
        assert_eq!(at(0, 5, 3), left_spec[3][5].re);
        assert_eq!(at(1, 5, 3), left_spec[3][5].im);
        assert_eq!(at(2, 7, 1), right_spec[1][7].re);
        assert_eq!(at(3, 7, 1), right_spec[1][7].im);

        // Two sources; the vocals (index 1) carry the mixture spectrogram plus a
        // constant time branch, the other source is junk that must be ignored.
        let sources = 2;
        let mut time = vec![9.0_f32; sources * 2 * n];
        time[2 * n..3 * n].fill(0.1);
        time[3 * n..4 * n].fill(0.2);
        let mut freq = vec![9.0_f32; sources * packed.len()];
        freq[packed.len()..].copy_from_slice(&packed);

        let [vocal_left, vocal_right] = unpack_vocals(&time, &freq, 1, n);

        // The frequency branch goes through `_ispec`, so compare with the
        // round trip of each channel rather than the input itself.
        let left_round_trip = istft(&left_spec, N_FFT, HOP, n);
        let right_round_trip = istft(&right_spec, N_FFT, HOP, n);
        assert_eq!((vocal_left.len(), vocal_right.len()), (n, n));
        for i in 0..n {
            assert!(
                (vocal_left[i] - (left_round_trip[i] + 0.1)).abs() <= 1e-6,
                "left {i}"
            );
            assert!(
                (vocal_right[i] - (right_round_trip[i] + 0.2)).abs() <= 1e-6,
                "right {i}"
            );
        }
    }
}
