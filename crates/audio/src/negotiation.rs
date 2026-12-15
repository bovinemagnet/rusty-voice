//! CPAL-independent audio stream configuration negotiation (Plan 2, AUD-01/03).
//!
//! Selecting sample format, sample rate, channel count, and buffer frames through
//! pure functions lets unit tests verify mixed 44.1/48 kHz routing, variable
//! buffer sizes, and unsupported format errors without real audio hardware.

use serde::{Deserialize, Serialize};

/// Supported sample representations negotiated with the audio backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NegotiatedSampleFormat {
    F32,
    I16,
    U16,
    Unsupported,
}

impl NegotiatedSampleFormat {
    #[must_use]
    pub const fn priority(self) -> u8 {
        match self {
            Self::F32 => 3,
            Self::I16 => 2,
            Self::U16 => 1,
            Self::Unsupported => 0,
        }
    }
}

/// Supported buffer size capability reported by a device range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BufferSizeCapability {
    Range { min: u32, max: u32 },
    Unknown,
}

/// One candidate device configuration range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidateStreamRange {
    pub channels: u16,
    pub min_sample_rate_hz: u32,
    pub max_sample_rate_hz: u32,
    pub buffer_size: BufferSizeCapability,
    pub sample_format: NegotiatedSampleFormat,
}

/// Selected stream configuration parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NegotiatedStreamConfig {
    pub channels: u16,
    pub sample_rate_hz: u32,
    pub buffer_frames: Option<u32>,
    pub sample_format: NegotiatedSampleFormat,
}

/// Preferred low-latency buffer frame target (~5.3 ms at 48 kHz).
pub const PREFERRED_BUFFER_FRAMES: u32 = 256;

/// Negotiates an output stream config preferring `preferred_rate_hz` (48 kHz / 44.1 kHz),
/// stereo (`channels >= 2`), F32 > I16 > U16, and a bounded low-latency buffer when supported.
pub fn negotiate_output_config(
    candidates: &[CandidateStreamRange],
    preferred_rate_hz: u32,
    preferred_buffer_frames: u32,
) -> Result<NegotiatedStreamConfig, String> {
    let mut best: Option<(i32, NegotiatedStreamConfig)> = None;

    for c in candidates {
        if c.sample_format == NegotiatedSampleFormat::Unsupported || c.channels == 0 {
            continue;
        }
        let Some(sr) = pick_sample_rate(
            c.min_sample_rate_hz,
            c.max_sample_rate_hz,
            preferred_rate_hz,
        ) else {
            continue;
        };
        let buffer_frames = match c.buffer_size {
            BufferSizeCapability::Range { min, max } if min <= max && max > 0 => {
                Some(preferred_buffer_frames.clamp(min, max))
            }
            _ => None,
        };
        let mut score = i32::from(c.sample_format.priority()) * 100;
        if sr == preferred_rate_hz {
            score += 60;
        } else if sr == 48_000 || sr == 44_100 {
            score += 40;
        }
        if c.channels == 2 {
            score += 30;
        } else if c.channels > 2 {
            score += 15;
        }
        if buffer_frames.is_some() {
            score += 10;
        }

        let cfg = NegotiatedStreamConfig {
            channels: c.channels,
            sample_rate_hz: sr,
            buffer_frames,
            sample_format: c.sample_format,
        };
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, cfg));
        }
    }

    best.map(|(_, cfg)| cfg).ok_or_else(|| {
        "no supported output stream configuration (requires F32, I16, or U16 PCM)".into()
    })
}

/// Negotiates an input stream config ensuring `requested_channel` is reachable when possible,
/// preferring `preferred_rate_hz`, F32 > I16 > U16, and explicit buffer frames when supported.
pub fn negotiate_input_config(
    candidates: &[CandidateStreamRange],
    requested_channel: u16,
    preferred_rate_hz: u32,
    preferred_buffer_frames: u32,
) -> Result<NegotiatedStreamConfig, String> {
    let mut best: Option<(i32, NegotiatedStreamConfig)> = None;

    for c in candidates {
        if c.sample_format == NegotiatedSampleFormat::Unsupported || c.channels == 0 {
            continue;
        }
        let Some(sr) = pick_sample_rate(
            c.min_sample_rate_hz,
            c.max_sample_rate_hz,
            preferred_rate_hz,
        ) else {
            continue;
        };
        let buffer_frames = match c.buffer_size {
            BufferSizeCapability::Range { min, max } if min <= max && max > 0 => {
                Some(preferred_buffer_frames.clamp(min, max))
            }
            _ => None,
        };
        let mut score = i32::from(c.sample_format.priority()) * 100;
        if c.channels > requested_channel {
            score += 80;
        }
        if sr == preferred_rate_hz {
            score += 50;
        } else if sr == 48_000 || sr == 44_100 {
            score += 35;
        }
        if buffer_frames.is_some() {
            score += 10;
        }

        let cfg = NegotiatedStreamConfig {
            channels: c.channels,
            sample_rate_hz: sr,
            buffer_frames,
            sample_format: c.sample_format,
        };
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, cfg));
        }
    }

    best.map(|(_, cfg)| cfg).ok_or_else(|| {
        "no supported input stream configuration (requires F32, I16, or U16 PCM)".into()
    })
}

fn pick_sample_rate(min_hz: u32, max_hz: u32, preferred_hz: u32) -> Option<u32> {
    if max_hz == 0 || min_hz > max_hz {
        return None;
    }
    for &target in &[preferred_hz, 48_000, 44_100] {
        if target > 0 && target >= min_hz && target <= max_hz {
            return Some(target);
        }
    }
    Some(max_hz.clamp(min_hz, max_hz))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_f32_and_preferred_rate_and_clamps_buffer_size() {
        let ranges = [
            CandidateStreamRange {
                channels: 2,
                min_sample_rate_hz: 44_100,
                max_sample_rate_hz: 48_000,
                buffer_size: BufferSizeCapability::Range {
                    min: 128,
                    max: 1024,
                },
                sample_format: NegotiatedSampleFormat::I16,
            },
            CandidateStreamRange {
                channels: 2,
                min_sample_rate_hz: 44_100,
                max_sample_rate_hz: 96_000,
                buffer_size: BufferSizeCapability::Range {
                    min: 512,
                    max: 2048,
                },
                sample_format: NegotiatedSampleFormat::F32,
            },
        ];
        let cfg = negotiate_output_config(&ranges, 48_000, 256).unwrap();
        assert_eq!(cfg.sample_format, NegotiatedSampleFormat::F32);
        assert_eq!(cfg.sample_rate_hz, 48_000);
        assert_eq!(cfg.buffer_frames, Some(512));
    }

    #[test]
    fn rejects_unsupported_formats_and_handles_unknown_buffer_sizes() {
        let unsupported = [CandidateStreamRange {
            channels: 2,
            min_sample_rate_hz: 48_000,
            max_sample_rate_hz: 48_000,
            buffer_size: BufferSizeCapability::Unknown,
            sample_format: NegotiatedSampleFormat::Unsupported,
        }];
        assert!(negotiate_output_config(&unsupported, 48_000, 256).is_err());

        let unknown_buf = [CandidateStreamRange {
            channels: 4,
            min_sample_rate_hz: 44_100,
            max_sample_rate_hz: 44_100,
            buffer_size: BufferSizeCapability::Unknown,
            sample_format: NegotiatedSampleFormat::I16,
        }];
        let cfg = negotiate_input_config(&unknown_buf, 2, 48_000, 256).unwrap();
        assert_eq!(cfg.sample_rate_hz, 44_100);
        assert_eq!(cfg.channels, 4);
        assert_eq!(cfg.buffer_frames, None);
    }
}
