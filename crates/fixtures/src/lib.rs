//! Deterministic offline audio fixtures, WAV generators (16-bit & 24-bit,
//! mono & stereo, 44.1 & 48 kHz), simulated microphone capture with latency and
//! clock drift, and end-to-end replay harnesses (PRD Sections 8 & 9).

pub mod corpus_eval;

use std::f64::consts::PI;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use rusty_voice_pitch::StreamingPitchTracker;
use rusty_voice_scoring::SingerSample;
use rusty_voice_transport::{DeviceTimingModel, resample_mono};

/// Synthesizes a harmonically rich vocal-like waveform segment with optional vibrato.
#[must_use]
pub fn synth_vocal_tone(
    freq_hz: f64,
    duration_sec: f64,
    sample_rate_hz: u32,
    amp: f32,
    vibrato_cents: f64,
) -> Vec<f32> {
    let frames = (duration_sec * f64::from(sample_rate_hz)).round() as usize;
    let mut out = Vec::with_capacity(frames);
    let mut phase = 0.0_f64;
    for i in 0..frames {
        let t = i as f64 / f64::from(sample_rate_hz);
        let vib_ratio = if vibrato_cents > 0.0 {
            let cents = vibrato_cents * (2.0 * PI * 5.5 * t).sin();
            2.0_f64.powf(cents / 1_200.0)
        } else {
            1.0
        };
        let inst_freq = freq_hz * vib_ratio;
        phase += 2.0 * PI * inst_freq / f64::from(sample_rate_hz);
        let env = ((t / 0.025).min(1.0) * (((duration_sec - t) / 0.025).min(1.0))).max(0.0);
        let s = 0.55 * phase.sin()
            + 0.25 * (2.0 * phase).sin()
            + 0.12 * (3.0 * phase).sin()
            + 0.08 * (4.0 * phase).sin();
        out.push((s * env) as f32 * amp);
    }
    out
}

/// Writes a 16-bit PCM WAV file (mono or stereo) to `path`.
pub fn write_wav_pcm16(
    path: &Path,
    sample_rate_hz: u32,
    channels: u16,
    samples_interleaved: &[f32],
) -> std::io::Result<()> {
    let data_bytes = (samples_interleaved.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let block_align = channels * 2;
    let byte_rate = sample_rate_hz * u32::from(block_align);

    let mut f = BufWriter::new(File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&riff_size.to_le_bytes())?;
    f.write_all(b"WAVE")?;
    f.write_all(b"fmt ")?;
    f.write_all(&16_u32.to_le_bytes())?;
    f.write_all(&1_u16.to_le_bytes())?;
    f.write_all(&channels.to_le_bytes())?;
    f.write_all(&sample_rate_hz.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&block_align.to_le_bytes())?;
    f.write_all(&16_u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    for &s in samples_interleaved {
        let q = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        f.write_all(&q.to_le_bytes())?;
    }
    f.flush()
}

/// Writes a 24-bit PCM WAV file (mono or stereo) to `path` (PRD Section 9 gate).
pub fn write_wav_pcm24(
    path: &Path,
    sample_rate_hz: u32,
    channels: u16,
    samples_interleaved: &[f32],
) -> std::io::Result<()> {
    let data_bytes = (samples_interleaved.len() * 3) as u32;
    let riff_size = 36 + data_bytes;
    let block_align = channels * 3;
    let byte_rate = sample_rate_hz * u32::from(block_align);

    let mut f = BufWriter::new(File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&riff_size.to_le_bytes())?;
    f.write_all(b"WAVE")?;
    f.write_all(b"fmt ")?;
    f.write_all(&16_u32.to_le_bytes())?;
    f.write_all(&1_u16.to_le_bytes())?;
    f.write_all(&channels.to_le_bytes())?;
    f.write_all(&sample_rate_hz.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&block_align.to_le_bytes())?;
    f.write_all(&24_u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    for &s in samples_interleaved {
        let q = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
        let bytes = q.to_le_bytes();
        f.write_all(&bytes[0..3])?;
    }
    f.flush()
}

/// Simulates microphone capture with a known loopback latency, sample-rate
/// conversion (e.g. 44.1 kHz playback -> 48 kHz capture), and optional clock drift,
/// then runs the live YIN tracker and aligns frames via `DeviceTimingModel`.
/// `singer_signal_at_play_sr` is in real time; sample times and durations are in song time.
#[must_use]
pub fn replay_simulated_capture(
    singer_signal_at_play_sr: &[f32],
    play_sr: u32,
    cap_sr: u32,
    delay_sec: f64,
    timing: &DeviceTimingModel,
) -> Vec<SingerSample> {
    let resampled = resample_mono(singer_signal_at_play_sr, play_sr, cap_sr);
    let delay_frames = (delay_sec * f64::from(cap_sr)).round().max(0.0) as usize;
    let mut captured = vec![0.0_f32; delay_frames];
    captured.extend_from_slice(&resampled);

    let mut tracker = StreamingPitchTracker::new(cap_sr);
    let mut samples = Vec::new();
    // Each 10 ms capture frame covers `10 ms × playback speed` of song time.
    let song_duration_sec = 0.010 * timing.playback_speed();
    tracker.push_samples(&captured, |frame| {
        let song_sec = timing.capture_frame_to_song_sec(frame.center_frame);
        samples.push(SingerSample {
            time_sec: song_sec,
            duration_sec: song_duration_sec,
            freq_hz: frame.estimate.freq_hz,
            input_valid: true,
            clipped: frame.estimate.clipped,
        });
    });
    samples
}

/// Builds Standard MIDI File bytes by hand, so MIDI reader tests do not depend on
/// the app's own writer (Plan 13). Each track is a list of delta ticks and raw
/// event bytes; the end-of-track event is added.
#[must_use]
pub fn smf_bytes(format: u16, ticks_per_beat: u16, tracks: &[Vec<(u32, Vec<u8>)>]) -> Vec<u8> {
    let mut out = b"MThd\0\0\0\x06".to_vec();
    out.extend(format.to_be_bytes());
    out.extend((tracks.len() as u16).to_be_bytes());
    out.extend(ticks_per_beat.to_be_bytes());
    for track in tracks {
        let mut body = Vec::new();
        for (delta, event) in track {
            // Variable-length quantity: seven bits per byte, most significant first.
            let mut shift = 21;
            while shift > 0 && delta >> shift == 0 {
                shift -= 7;
            }
            while shift > 0 {
                body.push(0x80 | (delta >> shift & 0x7F) as u8);
                shift -= 7;
            }
            body.push((delta & 0x7F) as u8);
            body.extend(event);
        }
        body.extend([0, 0xFF, 0x2F, 0]);
        out.extend(b"MTrk");
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(body);
    }
    out
}
