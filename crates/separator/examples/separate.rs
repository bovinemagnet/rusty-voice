//! Separates vocals from a WAV, FLAC or MP3 file.
//!
//! Usage: `separate [--model <manifest.json>] <input> <out-dir>`; writes
//! `vocals.wav` (mono, 32-bit float) and `accompaniment.wav` (stereo, 32-bit
//! float) into `<out-dir>`. Without `--model` the spectral backend is used;
//! `--model` needs the `onnx` feature and never falls back to the spectral backend.
//! Exit codes: 0 success, 1 failure, 2 usage error or blocked.

use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use rusty_voice_separator::{
    SeparatedStems, SpectralCenterVocalSeparator, VocalSeparator, separate_file,
};

const USAGE: &str = "usage: separate [--model <manifest.json>] <input> <out-dir>";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let model = if args.first().map(String::as_str) == Some("--model") {
        if args.len() < 2 {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
        let manifest = args.remove(1);
        args.remove(0);
        Some(manifest)
    } else {
        None
    };
    let [input, out_dir] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let (input, out_dir) = (Path::new(input), Path::new(out_dir));

    // Refuse an output directory that contains the input so the source can never be overwritten.
    if let (Ok(input_abs), Ok(out_abs)) = (input.canonicalize(), out_dir.canonicalize())
        && input_abs.starts_with(&out_abs)
    {
        eprintln!(
            "error: output directory {} contains the input file; choose a different directory",
            out_dir.display()
        );
        return ExitCode::from(2);
    }

    let separator: Box<dyn VocalSeparator> = match model {
        None => Box::new(SpectralCenterVocalSeparator),
        Some(manifest) => match load_model(Path::new(&manifest)) {
            Ok(separator) => separator,
            Err((code, message)) => {
                eprintln!("{message}");
                return ExitCode::from(code);
            }
        },
    };

    match run(input, out_dir, separator.as_ref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Loads the ONNX model described by `manifest`; errors carry the exit code.
#[cfg(feature = "onnx")]
fn load_model(manifest: &Path) -> Result<Box<dyn VocalSeparator>, (u8, String)> {
    let manifest =
        rusty_voice_separator::load_manifest(manifest).map_err(|e| (1, format!("error: {e}")))?;
    let separator = rusty_voice_separator::load_onnx_separator(&manifest)
        .map_err(|e| (1, format!("error: {e}")))?;
    eprintln!("model: {}", separator.algorithm_version());
    Ok(Box::new(separator))
}

#[cfg(not(feature = "onnx"))]
fn load_model(_manifest: &Path) -> Result<Box<dyn VocalSeparator>, (u8, String)> {
    Err((2, "blocked: built without the onnx feature".to_string()))
}

fn run(input: &Path, out_dir: &Path, separator: &dyn VocalSeparator) -> Result<(), String> {
    let never = AtomicBool::new(false);
    let mut last_percent = u32::MAX;
    let stems = separate_file(input, separator, &never, &mut |p: f32| {
        let percent = (p.clamp(0.0, 1.0) * 100.0) as u32;
        if percent != last_percent {
            last_percent = percent;
            eprint!("\rseparating: {percent:3}%");
        }
    })
    .map_err(|e| e.to_string())?;
    eprintln!();

    std::fs::create_dir_all(out_dir).map_err(|e| format!("cannot create output directory: {e}"))?;
    write_stems(&stems, out_dir).map_err(|e| format!("cannot write output: {e}"))?;
    println!(
        "wrote {} and {}",
        out_dir.join("vocals.wav").display(),
        out_dir.join("accompaniment.wav").display()
    );
    Ok(())
}

fn write_stems(stems: &SeparatedStems, out_dir: &Path) -> Result<(), hound::Error> {
    write_wav(
        &out_dir.join("vocals.wav"),
        1,
        stems.sample_rate_hz,
        &stems.vocal_mono,
    )?;
    write_wav(
        &out_dir.join("accompaniment.wav"),
        2,
        stems.sample_rate_hz,
        &stems.accompaniment_stereo,
    )
}

fn write_wav(
    path: &Path,
    channels: u16,
    sample_rate_hz: u32,
    samples: &[f32],
) -> Result<(), hound::Error> {
    let spec = hound::WavSpec {
        channels,
        sample_rate: sample_rate_hz,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        writer.write_sample(s)?;
    }
    writer.finalize()
}
