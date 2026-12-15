//! Parity of the ONNX HTDemucs backend with upstream PyTorch demucs.
//!
//! Ignored by default: it needs a local model, ONNX Runtime and a reference
//! separation, none of which are in the repository. Run it with
//!
//! ```text
//! RUSTY_VOICE_SEPARATOR_MANIFEST=/path/to/htdemucs.json \
//! RUSTY_VOICE_SEPARATOR_REFERENCE=/path/to/reference-dir \
//! cargo test -p rusty-voice-separator --features onnx --test model_parity -- --ignored --nocapture
//! ```
//!
//! The manifest names the weights and the ONNX Runtime library (`ort_dylib`,
//! or set `ORT_DYLIB_PATH`). The reference directory holds:
//!
//! - `clip.wav`: a 10 s rights-cleared stereo clip at 44.1 kHz;
//! - `vocals.wav`: upstream demucs output for the same weights, produced once with
//!   `demucs -n htdemucs --shifts 0 --overlap 0.25 --float32 --two-stems vocals clip.wav`
//!   (`--shifts 0` disables the random time shift; the demucs segment must equal
//!   the manifest's `segment_frames`).
//!
//! The reference files stay outside the repository. Record their SHA-256 here
//! when the parity run is first made:
//!
//! - `clip.wav`: not yet recorded (no reference available when this test was written)
//! - `vocals.wav`: not yet recorded
//!
//! The 40 dB threshold is provisional until measured; record the value and
//! tighten or justify it. Without the environment variables the test fails
//! with a `BLOCKED` message: a missing model is never a pass.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use rusty_voice_separator::metrics::sdr_db;
use rusty_voice_separator::{VocalSeparator, load_manifest, load_onnx_separator};

const MIN_SDR_DB: f64 = 40.0;

fn required_path(var: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => panic!("BLOCKED: {var} is not set; model parity was not measured"),
    }
}

/// Reads a WAV file as interleaved stereo `f32`, duplicating mono.
fn read_stereo(path: &Path) -> (Vec<f32>, u32) {
    let mut reader = hound::WavReader::open(path)
        .unwrap_or_else(|e| panic!("BLOCKED: cannot open {}: {e}", path.display()));
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().map(Result::unwrap).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap() as f32 * scale)
                .collect()
        }
    };
    let stereo = match spec.channels {
        1 => samples.iter().flat_map(|&s| [s, s]).collect(),
        2 => samples,
        n => panic!("{}: {n} channels, expected 1 or 2", path.display()),
    };
    (stereo, spec.sample_rate)
}

#[test]
#[ignore = "needs a local model, ONNX Runtime and a demucs reference"]
fn htdemucs_matches_reference_output() {
    let manifest_path = required_path("RUSTY_VOICE_SEPARATOR_MANIFEST");
    let reference_dir = required_path("RUSTY_VOICE_SEPARATOR_REFERENCE");

    let manifest = load_manifest(&manifest_path)
        .unwrap_or_else(|e| panic!("BLOCKED: {}: {e}", manifest_path.display()));
    let separator = load_onnx_separator(&manifest).unwrap_or_else(|e| panic!("BLOCKED: {e}"));

    let (clip, clip_rate_hz) = read_stereo(&reference_dir.join("clip.wav"));
    let (reference, reference_rate_hz) = read_stereo(&reference_dir.join("vocals.wav"));
    assert_eq!(clip_rate_hz, reference_rate_hz, "reference sample rate");
    assert_eq!(clip.len(), reference.len(), "reference length");

    let cancel_flag = AtomicBool::new(false);
    let stems = separator
        .separate_stereo(&clip, clip_rate_hz, &cancel_flag, &mut |_| {})
        .expect("separation succeeds");

    let reference_mono: Vec<f32> = reference
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[l, r]| 0.5 * (l + r))
        .collect();
    let sdr = sdr_db(&reference_mono, &stems.vocal_mono);
    println!(
        "{}: SDR against demucs reference {sdr:.2} dB (threshold {MIN_SDR_DB} dB)",
        stems.algorithm_version
    );
    assert!(sdr >= MIN_SDR_DB, "SDR {sdr:.2} dB below {MIN_SDR_DB} dB");
}
