//! File front-end tests: WAV, FLAC and MP3 decoding, rejection of other
//! formats, and read-only behaviour of `separate_file`.
//!
//! The WAV and FLAC byte writers are self-contained copies so this crate has
//! no dependency on other Rusty Voice crates.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use rusty_voice_separator::{
    SeparationError, SpectralCenterVocalSeparator, decode_file, separate_file,
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn synth_i16_tone(freq_hz: f64, sr: u32, frames: usize, channels: usize) -> Vec<i16> {
    let mut out = Vec::with_capacity(frames * channels);
    for i in 0..frames {
        let t = i as f64 / f64::from(sr);
        let s =
            ((2.0 * std::f64::consts::PI * freq_hz * t).sin() * 0.4 * f64::from(i16::MAX)) as i16;
        for _ in 0..channels {
            out.push(s);
        }
    }
    out
}

fn write_wav_pcm(path: &Path, sr: u32, channels: u16, bits: u16, samples_i16: &[i16]) {
    let bytes_per_sample = (bits / 8) as usize;
    let data_bytes = (samples_i16.len() * bytes_per_sample) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sr * u32::from(channels) * u32::from(bits / 8);
    let block_align = channels * (bits / 8);

    let mut f = fs::File::create(path).unwrap();
    f.write_all(b"RIFF").unwrap();
    f.write_all(&riff_size.to_le_bytes()).unwrap();
    f.write_all(b"WAVE").unwrap();
    f.write_all(b"fmt ").unwrap();
    f.write_all(&16_u32.to_le_bytes()).unwrap();
    f.write_all(&1_u16.to_le_bytes()).unwrap();
    f.write_all(&channels.to_le_bytes()).unwrap();
    f.write_all(&sr.to_le_bytes()).unwrap();
    f.write_all(&byte_rate.to_le_bytes()).unwrap();
    f.write_all(&block_align.to_le_bytes()).unwrap();
    f.write_all(&bits.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &s in samples_i16 {
        if bits == 16 {
            f.write_all(&s.to_le_bytes()).unwrap();
        } else if bits == 24 {
            let v = i32::from(s) << 8;
            let b = v.to_le_bytes();
            f.write_all(&b[0..3]).unwrap();
        }
    }
}

fn crc8_flac(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn crc16_flac(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x8005;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Writes a valid minimal 16-bit verbatim-subframe FLAC file with Vorbis Comment tags.
fn write_minimal_flac(
    path: &Path,
    sr: u32,
    channels: u8,
    block_size: u16,
    title: &str,
    artist: &str,
) {
    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");

    // 1. STREAMINFO metadata block (type 0, not last -> 0x00, len 34)
    out.push(0x00);
    out.extend_from_slice(&[0x00, 0x00, 34]);
    out.extend_from_slice(&block_size.to_be_bytes()); // min block size
    out.extend_from_slice(&block_size.to_be_bytes()); // max block size
    out.extend_from_slice(&[0, 0, 0]); // min frame size unknown
    out.extend_from_slice(&[0, 0, 0]); // max frame size unknown

    // 20-bit sample rate | 3-bit (ch-1) | 5-bit (bps-1 = 15) | 36-bit total samples
    let total_samples = u64::from(block_size);
    let packed: u64 = (u64::from(sr) << 44)
        | (u64::from(channels - 1) << 41)
        | (15_u64 << 36)
        | (total_samples & 0x000F_FFFF_FFFF);
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]); // MD5 = 0 (unset)

    // 2. VORBIS_COMMENT metadata block (type 4, last -> 0x84)
    let mut vc = Vec::new();
    let vendor = b"rusty-voice-test";
    vc.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    vc.extend_from_slice(vendor);
    let comments = [format!("TITLE={title}"), format!("ARTIST={artist}")];
    vc.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for c in &comments {
        let cb = c.as_bytes();
        vc.extend_from_slice(&(cb.len() as u32).to_le_bytes());
        vc.extend_from_slice(cb);
    }
    let vc_len = vc.len() as u32;
    out.push(0x84); // last=1, type=4 (VORBIS_COMMENT)
    out.push(((vc_len >> 16) & 0xFF) as u8);
    out.push(((vc_len >> 8) & 0xFF) as u8);
    out.push((vc_len & 0xFF) as u8);
    out.extend_from_slice(&vc);

    // 3. Single FLAC audio frame with verbatim 16-bit subframes.
    let mut frame = Vec::new();
    frame.push(0xFF);
    frame.push(0xF8); // sync + fixed blocksize
    // Block size code: 0x06 (get 8-bit bs-1) or 0x07 (get 16-bit bs-1), sample rate code: 0x0A (48k) or 0x09 (44.1k)
    let sr_code: u8 = match sr {
        44_100 => 0x09,
        48_000 => 0x0A,
        _ => panic!("unsupported test sr"),
    };
    frame.push((0x07 << 4) | sr_code);
    // Channel assignment: 0 = mono, 1 = left/right stereo; sample size = 4 (16-bit); reserved 0
    let ch_assign = channels - 1;
    frame.push((ch_assign << 4) | (0x04 << 1));
    frame.push(0x00); // UTF-8 coded frame number 0
    frame.extend_from_slice(&(block_size - 1).to_be_bytes()); // 16-bit blocksize - 1
    let hdr_crc = crc8_flac(&frame);
    frame.push(hdr_crc);

    // Subframes (verbatim: header byte = 0b0_000001_0 = 0x02, followed by raw big-endian i16 samples)
    let tone = synth_i16_tone(220.0, sr, usize::from(block_size), 1);
    for _ch in 0..channels {
        frame.push(0x02); // 0 padding bit, 000001 verbatim, 0 no wasted bits
        for &s in &tone {
            frame.extend_from_slice(&s.to_be_bytes());
        }
    }
    let frame_crc = crc16_flac(&frame);
    frame.extend_from_slice(&frame_crc.to_be_bytes());
    out.extend_from_slice(&frame);

    fs::write(path, out).unwrap();
}

fn mp3_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/tone_a4_44k1_cbr128.mp3")
}

fn sha256(path: &Path) -> Vec<u8> {
    Sha256::digest(fs::read(path).unwrap()).to_vec()
}

fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}

#[test]
fn wav_16_and_24_bit_decode_at_44100_and_48000() {
    let tmp = TempDir::new().unwrap();
    for sr in [44_100_u32, 48_000] {
        for bits in [16_u16, 24] {
            let frames = 1_000;
            let samples = synth_i16_tone(440.0, sr, frames, 2);
            let path = tmp.path().join(format!("t_{sr}_{bits}.wav"));
            write_wav_pcm(&path, sr, 2, bits, &samples);
            let decoded = decode_file(&path, &no_cancel()).unwrap();
            assert_eq!(decoded.sample_rate_hz, sr);
            assert_eq!(decoded.source_channels, 2);
            assert_eq!(decoded.stereo_interleaved.len(), frames * 2);
            let expected = f32::from(samples[20]) / 32768.0;
            let got = decoded.stereo_interleaved[20];
            assert!(
                (got - expected).abs() < 1e-4,
                "{bits}-bit {sr} Hz: {got} vs {expected}"
            );
        }
    }
}

#[test]
fn flac_stereo_decodes_exact_frames() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("t.flac");
    write_minimal_flac(&path, 44_100, 2, 4096, "t", "a");
    let decoded = decode_file(&path, &no_cancel()).unwrap();
    assert_eq!(decoded.sample_rate_hz, 44_100);
    assert_eq!(decoded.source_channels, 2);
    assert_eq!(decoded.stereo_interleaved.len(), 4096 * 2);
}

#[test]
fn mono_wav_upmixes_to_identical_channels() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("mono.wav");
    write_wav_pcm(&path, 48_000, 1, 16, &synth_i16_tone(330.0, 48_000, 500, 1));
    let decoded = decode_file(&path, &no_cancel()).unwrap();
    assert_eq!(decoded.source_channels, 1);
    assert_eq!(decoded.stereo_interleaved.len(), 1_000);
    assert!(
        decoded
            .stereo_interleaved
            .as_chunks::<2>()
            .0
            .iter()
            .all(|[l, r]| l == r)
    );
}

#[test]
fn mp3_gapless_length_matches_source() {
    let decoded = decode_file(&mp3_fixture(), &no_cancel()).unwrap();
    assert_eq!(decoded.sample_rate_hz, 44_100);
    assert_eq!(decoded.stereo_interleaved.len() / 2, 44_100);
}

#[test]
fn corrupt_file_is_decode_error() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("bad.wav");
    fs::write(&path, b"this is not audio at all, just text").unwrap();
    assert!(matches!(
        decode_file(&path, &no_cancel()),
        Err(SeparationError::Decode(_))
    ));
}

#[test]
fn wav_with_absurd_sample_rate_is_decode_error() {
    // Mono 16-bit keeps the header's byte rate (2 * rate) within `u32`.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("absurd_rate.wav");
    write_wav_pcm(&path, 1_000_000_007, 1, 16, &[1_000_i16; 20]);

    match decode_file(&path, &no_cancel()) {
        Err(SeparationError::Decode(msg)) => {
            assert!(
                msg.contains("1000000007"),
                "message {msg:?} should name the rate"
            );
        }
        other => panic!("expected Decode naming the rate, got {other:?}"),
    }
}

#[test]
fn ogg_extension_is_rejected() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("t.ogg");
    fs::write(&path, b"OggS").unwrap();
    assert!(matches!(
        decode_file(&path, &no_cancel()),
        Err(SeparationError::Decode(_))
    ));
}

#[test]
fn source_bytes_unchanged_after_separate_file() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("s.wav");
    write_wav_pcm(
        &path,
        44_100,
        2,
        16,
        &synth_i16_tone(440.0, 44_100, 8_192, 2),
    );
    let before = sha256(&path);
    let stems = separate_file(
        &path,
        &SpectralCenterVocalSeparator,
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(stems.vocal_mono.len(), 8_192);
    assert_eq!(sha256(&path), before);
}
