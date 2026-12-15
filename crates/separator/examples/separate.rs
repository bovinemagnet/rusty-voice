//! Separates vocals from a WAV, FLAC or MP3 file using the spectral backend.
//!
//! Usage: `separate <input> <out-dir>`; writes `vocals.wav` (mono, 32-bit float)
//! and `accompaniment.wav` (stereo, 32-bit float) into `<out-dir>`.
//! Exit codes: 0 success, 1 failure, 2 usage error.

use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use rusty_voice_separator::{SeparatedStems, SpectralCenterVocalSeparator, separate_file};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, out_dir] = args.as_slice() else {
        eprintln!("usage: separate <input> <out-dir>");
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

    match run(input, out_dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(input: &Path, out_dir: &Path) -> Result<(), String> {
    let never = AtomicBool::new(false);
    let mut last_percent = u32::MAX;
    let stems = separate_file(
        input,
        &SpectralCenterVocalSeparator,
        &never,
        &mut |p: f32| {
            let percent = (p.clamp(0.0, 1.0) * 100.0) as u32;
            if percent != last_percent {
                last_percent = percent;
                eprint!("\rseparating: {percent:3}%");
            }
        },
    )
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
