//! File front-end: decodes WAV, FLAC and MP3 files into interleaved stereo
//! `f32` and feeds them to a [`VocalSeparator`]. Source files are only read.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::{SeparatedStems, SeparationError, VocalSeparator};

/// A fully decoded source file, upmixed to interleaved stereo.
#[derive(Debug, Clone)]
pub struct DecodedSource {
    pub sample_rate_hz: u32,
    /// Channel count of the file itself (1 or 2).
    pub source_channels: u16,
    /// Interleaved `[L0, R0, L1, R1, ...]` at `sample_rate_hz`.
    pub stereo_interleaved: Vec<f32>,
}

/// Returns the lower-cased extension when it is one of `wav`, `flac` or `mp3`.
fn supported_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    matches!(ext.as_str(), "wav" | "flac" | "mp3").then_some(ext)
}

fn decode_err(context: &str, e: impl std::fmt::Display) -> SeparationError {
    SeparationError::Decode(format!("{context}: {e}"))
}

/// Decodes a WAV, FLAC or MP3 file to interleaved stereo `f32`.
///
/// Mono is upmixed to identical left and right channels; more than two
/// channels is rejected. MP3 encoder delay and padding are trimmed (gapless).
/// `cancel_flag` is checked between packets.
pub fn decode_file(
    path: &Path,
    cancel_flag: &AtomicBool,
) -> Result<DecodedSource, SeparationError> {
    let ext = supported_extension(path).ok_or_else(|| {
        SeparationError::Decode(format!(
            "unsupported file type (expected .wav, .flac or .mp3): {}",
            path.display()
        ))
    })?;
    let file = File::open(path).map_err(|e| decode_err("cannot open file", e))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(&ext);

    let format_opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut probed = symphonia::default::get_probe()
        .format(&hint, mss, &format_opts, &MetadataOptions::default())
        .map_err(|e| decode_err("unrecognised or corrupt audio", e))?;

    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| SeparationError::Decode("no audio track found".into()))?;
    let params = track.codec_params.clone();
    let track_id = track.id;
    let sample_rate_hz = params
        .sample_rate
        .ok_or_else(|| SeparationError::Decode("unknown sample rate".into()))?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(|e| decode_err("unsupported codec", e))?;

    let mut stereo_interleaved: Vec<f32> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut source_channels = 0_usize;

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(SeparationError::Cancelled);
        }
        let packet = match probed.format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(decode_err("read error", e)),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = decoder
            .decode(&packet)
            .map_err(|e| decode_err("corrupt audio data", e))?;
        let spec = *decoded.spec();
        let channels = spec.channels.count();
        if channels == 0 || channels > 2 {
            return Err(SeparationError::InvalidInput(format!(
                "{channels}-channel audio is not supported (mono or stereo only)"
            )));
        }
        source_channels = channels;

        let capacity = decoded.capacity() as u64;
        let buf = sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(capacity, spec));
        if (buf.capacity() as u64) < capacity {
            *buf = SampleBuffer::<f32>::new(capacity, spec);
        }
        buf.copy_interleaved_ref(decoded);
        if channels == 1 {
            stereo_interleaved.extend(buf.samples().iter().flat_map(|&s| [s, s]));
        } else {
            stereo_interleaved.extend_from_slice(buf.samples());
        }
    }

    if stereo_interleaved.is_empty() {
        return Err(SeparationError::Decode(
            "file contains no decodable audio".into(),
        ));
    }
    Ok(DecodedSource {
        sample_rate_hz,
        source_channels: source_channels as u16,
        stereo_interleaved,
    })
}

/// Decodes `path` and separates it. Decoding reports no progress;
/// `on_progress` is passed straight to the separator.
pub fn separate_file(
    path: &Path,
    separator: &dyn VocalSeparator,
    cancel_flag: &AtomicBool,
    on_progress: &mut dyn FnMut(f32),
) -> Result<SeparatedStems, SeparationError> {
    let source = decode_file(path, cancel_flag)?;
    separator.separate_stereo(
        &source.stereo_interleaved,
        source.sample_rate_hz,
        cancel_flag,
        on_progress,
    )
}
