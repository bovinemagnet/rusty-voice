//! Read-only audio probing and decoding via Symphonia for FLAC, MP3 (CBR/VBR),
//! and PCM WAV (LIB-01, LIB-02).

use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTagKey};
use symphonia::core::probe::Hint;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("I/O error opening audio file: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported or corrupt audio container/codec: {0}")]
    Symphonia(#[from] SymphoniaError),
    #[error("no playable audio track found in file")]
    NoAudioTrack,
    #[error("audio file produced zero decoded frames")]
    EmptyAudio,
    #[error("audio decoding cancelled")]
    Cancelled,
}

/// Extracted track metadata with filename fallback (LIB-02).
#[derive(Debug, Clone)]
pub struct TrackMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: f64,
    pub sample_rate_hz: u32,
    pub channels: usize,
    pub format_label: String,
}

/// Full decoded stereo `f32` PCM buffer with explicit sample rate and decoder padding.
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub sample_rate_hz: u32,
    pub source_channels: usize,
    /// Interleaved stereo `[L0, R0, L1, R1, ...]` at `sample_rate_hz`.
    pub stereo_interleaved: Vec<f32>,
    /// Decoder delay/padding frames reported by codec (if any) for Section 7.3 alignment.
    pub decoder_padding_frames: u32,
}

/// Returns `true` if `path` has a supported P0 extension (`flac`, `mp3`, `wav`).
#[must_use]
pub fn is_supported_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "flac" | "mp3" | "wav"))
}

/// Probes metadata and validates playability of an audio file read-only (LIB-01, LIB-02).
pub fn probe_audio_file(path: &Path) -> Result<TrackMetadata, DecodeError> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }

    let mut probed = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    )?;

    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();

    let mut collect_tags = |meta_rev: &symphonia::core::meta::MetadataRevision| {
        for tag in meta_rev.tags() {
            match tag.std_key {
                Some(StandardTagKey::TrackTitle) if title.is_empty() => {
                    title = tag.value.to_string();
                }
                Some(StandardTagKey::Artist) if artist.is_empty() => {
                    artist = tag.value.to_string();
                }
                Some(StandardTagKey::Album) if album.is_empty() => {
                    album = tag.value.to_string();
                }
                _ => {}
            }
        }
    };

    if let Some(meta) = probed.metadata.get()
        && let Some(rev) = meta.current()
    {
        collect_tags(rev);
    }
    if let Some(rev) = probed.format.metadata().current() {
        collect_tags(rev);
    }

    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or(DecodeError::NoAudioTrack)?;

    let params = track.codec_params.clone();
    let track_id = track.id;
    let sample_rate_hz = params.sample_rate.ok_or(DecodeError::NoAudioTrack)?;
    let channels = params.channels.map_or(2, |c| c.count());

    // Validate that at least one packet decodes cleanly so broken/corrupt files are caught early.
    let mut decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default())?;
    let mut decoded_any = false;
    let mut counted_frames: u64 = 0;

    let known_n_frames = params.n_frames;
    if let Some(n_frames) = known_n_frames {
        // Still verify the first audio packet decodes cleanly.
        while let Ok(packet) = probed.format.next_packet() {
            if packet.track_id() != track_id {
                continue;
            }
            let decoded = decoder.decode(&packet)?;
            if decoded.frames() > 0 {
                decoded_any = true;
                break;
            }
        }
        counted_frames = n_frames;
    } else {
        // VBR MP3 without Xing header: scan packets to compute accurate duration.
        loop {
            match probed.format.next_packet() {
                Ok(packet) => {
                    if packet.track_id() != track_id {
                        continue;
                    }
                    match decoder.decode(&packet) {
                        Ok(decoded) => {
                            if decoded.frames() > 0 {
                                decoded_any = true;
                                counted_frames += decoded.frames() as u64;
                            }
                        }
                        Err(SymphoniaError::DecodeError(_)) => continue,
                        Err(e) => return Err(DecodeError::Symphonia(e)),
                    }
                }
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => break,
                Err(e) => return Err(DecodeError::Symphonia(e)),
            }
        }
    }

    if !decoded_any {
        return Err(DecodeError::EmptyAudio);
    }

    let duration_sec = counted_frames as f64 / f64::from(sample_rate_hz);
    if title.trim().is_empty() {
        title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled")
            .to_string();
    }
    if artist.trim().is_empty() {
        artist = "Unknown Artist".to_string();
    }

    let format_label = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_else(|| "AUDIO".to_string());

    Ok(TrackMetadata {
        title,
        artist,
        album,
        duration_sec,
        sample_rate_hz,
        channels,
        format_label,
    })
}

/// Decodes an entire audio file read-only into interleaved stereo `f32` PCM.
pub fn decode_audio_file(path: &Path) -> Result<DecodedAudio, DecodeError> {
    decode_audio_file_cancellable(path, || false)
}

/// Decodes an audio file read-only into interleaved stereo `f32` PCM while
/// cooperatively checking `should_cancel` between packets so cancellation and
/// shutdown interrupt decoding promptly (Plan 3).
pub fn decode_audio_file_cancellable<F>(
    path: &Path,
    mut should_cancel: F,
) -> Result<DecodedAudio, DecodeError>
where
    F: FnMut() -> bool,
{
    if should_cancel() {
        return Err(DecodeError::Cancelled);
    }
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }

    let mut probed = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    )?;

    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or(DecodeError::NoAudioTrack)?;

    let params = track.codec_params.clone();
    let track_id = track.id;
    let sample_rate_hz = params.sample_rate.ok_or(DecodeError::NoAudioTrack)?;
    let source_channels = params.channels.map_or(2, |c| c.count());
    let decoder_padding_frames = params.delay.unwrap_or(0);

    let mut decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default())?;
    let mut stereo_interleaved: Vec<f32> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut packet_count = 0usize;

    loop {
        if packet_count.is_multiple_of(4) && should_cancel() {
            return Err(DecodeError::Cancelled);
        }
        packet_count += 1;
        let packet = match probed.format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(DecodeError::Symphonia(e)),
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(DecodeError::Symphonia(e)),
        };

        let spec = *decoded.spec();
        let ch_count = spec.channels.count().max(1);
        let capacity = decoded.capacity() as u64;

        let buf = sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(capacity, spec));
        if (buf.capacity() as u64) < capacity {
            *buf = SampleBuffer::<f32>::new(capacity, spec);
        }
        buf.copy_interleaved_ref(decoded);
        let samples = buf.samples();
        let frames = samples.len() / ch_count;

        stereo_interleaved.reserve(frames * 2);
        for f in 0..frames {
            if ch_count == 1 {
                let s = samples[f];
                stereo_interleaved.push(s);
                stereo_interleaved.push(s);
            } else {
                stereo_interleaved.push(samples[f * ch_count]);
                stereo_interleaved.push(samples[f * ch_count + 1]);
            }
        }
    }

    if stereo_interleaved.is_empty() {
        return Err(DecodeError::EmptyAudio);
    }

    Ok(DecodedAudio {
        sample_rate_hz,
        source_channels,
        stereo_interleaved,
        decoder_padding_frames,
    })
}
