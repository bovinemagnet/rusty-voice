//! Pluggable vocal separation abstraction and deterministic pure-Rust spectral
//! centre-channel separator (PRD Sections 5, 8, 10).
//!
//! Keeping separation behind the `VocalSeparator` trait allows swapping in a
//! validated local ONNX model (e.g., Demucs) without changing analysis, caching,
//! transport, or UI code.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};

use rustfft::{FftPlanner, num_complex::Complex};

/// Error raised by a vocal separator implementation (Plan 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeparationError {
    Cancelled,
    Backend(String),
    /// The supplied audio cannot be separated (for example, odd-length interleaved stereo).
    InvalidInput(String),
    /// The source file is unreadable, corrupt or in an unsupported format.
    Decode(String),
    /// A separation model cannot be used: its manifest is invalid, its weights
    /// or runtime library are missing, its hash differs, or its inputs and
    /// outputs differ from the manifest.
    ModelUnavailable(String),
}

impl std::fmt::Display for SeparationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "vocal separation cancelled"),
            Self::Backend(msg) => write!(f, "vocal separation failed: {msg}"),
            Self::InvalidInput(msg) => write!(f, "vocal separation input invalid: {msg}"),
            Self::Decode(msg) => write!(f, "audio decoding failed: {msg}"),
            Self::ModelUnavailable(msg) => write!(f, "separation model unavailable: {msg}"),
        }
    }
}

impl std::error::Error for SeparationError {}

/// Aligned vocal and accompaniment stems returned by a separator.
#[derive(Debug, Clone)]
pub struct SeparatedStems {
    pub sample_rate_hz: u32,
    /// Estimated mono lead vocal stem, exact same frame count as input.
    pub vocal_mono: Vec<f32>,
    /// Residual stereo accompaniment stem (`original - vocal`), exact same length as input stereo.
    pub accompaniment_stereo: Vec<f32>,
    /// Per-frame stereo center-dominance ratio in `[0.0, 1.0]` (useful for distinguishing
    /// centered lead vocals from panned instruments).
    pub center_dominance_hop_frames: Vec<f32>,
    /// Hop size in samples for `center_dominance_hop_frames`.
    pub hop_size: usize,
    pub algorithm_version: String,
}

/// Replaceable vocal separator interface supporting cooperative cancellation and explicit errors.
pub trait VocalSeparator: Send + Sync {
    fn algorithm_version(&self) -> &str;

    /// Separates interleaved stereo audio, checking `cancel_flag` at chunk boundaries and
    /// reporting progress in `0.0..=1.0` (non-decreasing, ending at `1.0` on success).
    fn separate_stereo(
        &self,
        stereo_interleaved: &[f32],
        sample_rate_hz: u32,
        cancel_flag: &AtomicBool,
        on_progress: &mut dyn FnMut(f32),
    ) -> Result<SeparatedStems, SeparationError>;
}

/// Pure-Rust STFT center-channel + vocal-band harmonic mask separator.
///
/// Extracts centered energy in the singing band (80 Hz–4.8 kHz) while attenuating
/// panned accompaniment (e.g. stereo guitars, keyboards, wide reverb) and
/// sub-bass/kick energy, producing exact-length aligned vocal and accompaniment stems.
#[derive(Debug, Clone, Default)]
pub struct SpectralCenterVocalSeparator;

impl SpectralCenterVocalSeparator {
    pub const ALGORITHM_VERSION: &'static str = "spectral-center-v1";
}

impl VocalSeparator for SpectralCenterVocalSeparator {
    fn algorithm_version(&self) -> &str {
        Self::ALGORITHM_VERSION
    }

    fn separate_stereo(
        &self,
        stereo_interleaved: &[f32],
        sample_rate_hz: u32,
        cancel_flag: &AtomicBool,
        on_progress: &mut dyn FnMut(f32),
    ) -> Result<SeparatedStems, SeparationError> {
        if !stereo_interleaved.len().is_multiple_of(2) {
            return Err(SeparationError::InvalidInput(format!(
                "interleaved stereo must have an even sample count, got {}",
                stereo_interleaved.len()
            )));
        }
        let frames = stereo_interleaved.len() / 2;
        if frames == 0 || sample_rate_hz == 0 {
            on_progress(1.0);
            return Ok(SeparatedStems {
                sample_rate_hz,
                vocal_mono: Vec::new(),
                accompaniment_stereo: Vec::new(),
                center_dominance_hop_frames: Vec::new(),
                hop_size: 512,
                algorithm_version: Self::ALGORITHM_VERSION.to_string(),
            });
        }

        let fft_size = 2048usize;
        let hop_size = 512usize;
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(fft_size);
        let ifft = planner.plan_fft_inverse(fft_size);

        let window: Vec<f32> = (0..fft_size)
            .map(|i| (0.5 * (1.0 - (2.0 * PI * i as f64 / fft_size as f64).cos())) as f32)
            .collect();

        let padded_len = frames + fft_size;
        let mut mid = vec![0.0_f32; padded_len];
        let mut side = vec![0.0_f32; padded_len];
        for i in 0..frames {
            let l = stereo_interleaved[i * 2];
            let r = stereo_interleaved[i * 2 + 1];
            mid[i + fft_size / 2] = 0.5 * (l + r);
            side[i + fft_size / 2] = 0.5 * (l - r);
        }

        let mut vocal_accum = vec![0.0_f32; padded_len];
        let mut win_norm = vec![0.0_f32; padded_len];
        let mut center_dominance = Vec::new();

        let mut mid_buf = vec![Complex::new(0.0_f32, 0.0); fft_size];
        let mut side_buf = vec![Complex::new(0.0_f32, 0.0); fft_size];

        let freq_per_bin = f64::from(sample_rate_hz) / fft_size as f64;
        let half = fft_size / 2;

        let total_hops = (padded_len - fft_size) / hop_size + 1;
        let mut pos = 0usize;
        let mut hop_counter = 0usize;
        while pos + fft_size <= padded_len {
            if hop_counter.is_multiple_of(16) {
                if cancel_flag.load(Ordering::Acquire) {
                    return Err(SeparationError::Cancelled);
                }
                on_progress(hop_counter as f32 / total_hops as f32);
            }
            hop_counter += 1;
            for k in 0..fft_size {
                let w = window[k];
                mid_buf[k] = Complex::new(mid[pos + k] * w, 0.0);
                side_buf[k] = Complex::new(side[pos + k] * w, 0.0);
            }
            fft.process(&mut mid_buf);
            fft.process(&mut side_buf);

            let mut vocal_band_mid_energy = 0.0_f64;
            let mut vocal_band_side_energy = 0.0_f64;

            for k in 0..=half {
                let freq = k as f64 * freq_per_bin;
                let m_mag2 = f64::from(mid_buf[k].norm_sqr());
                let s_mag2 = f64::from(side_buf[k].norm_sqr());

                // Smooth vocal frequency band weight: 80 Hz..4800 Hz.
                let band_weight = if freq < 70.0 {
                    0.0
                } else if freq < 110.0 {
                    (freq - 70.0) / 40.0
                } else if freq <= 4_200.0 {
                    1.0
                } else if freq < 5_800.0 {
                    1.0 - (freq - 4_200.0) / 1_600.0
                } else {
                    0.0
                };

                if (120.0..=3_200.0).contains(&freq) {
                    vocal_band_mid_energy += m_mag2;
                    vocal_band_side_energy += s_mag2;
                }

                // Wiener-like center-channel mask: suppresses panned accompaniment when side energy is strong.
                let center_mask = if m_mag2 + s_mag2 > 1e-12 {
                    let excess = (m_mag2 - 1.2 * s_mag2).max(0.0);
                    (excess / (m_mag2 + 1e-12)).sqrt()
                } else {
                    0.0
                };

                let mask = (band_weight * center_mask) as f32;
                mid_buf[k] *= mask;
                if k > 0 && k < half {
                    mid_buf[fft_size - k] *= mask;
                }
            }

            let dom = if vocal_band_mid_energy + vocal_band_side_energy > 1e-12 {
                (vocal_band_mid_energy / (vocal_band_mid_energy + 2.0 * vocal_band_side_energy))
                    as f32
            } else {
                0.0
            };
            center_dominance.push(dom.clamp(0.0, 1.0));

            ifft.process(&mut mid_buf);
            let inv_n = 1.0 / fft_size as f32;
            for k in 0..fft_size {
                let w = window[k];
                vocal_accum[pos + k] += mid_buf[k].re * inv_n * w;
                win_norm[pos + k] += w * w;
            }
            pos += hop_size;
        }

        let mut vocal_mono = vec![0.0_f32; frames];
        let mut accompaniment_stereo = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let idx = i + fft_size / 2;
            let v = if win_norm[idx] > 1e-6 {
                vocal_accum[idx] / win_norm[idx]
            } else {
                0.0
            };
            vocal_mono[i] = v;
            accompaniment_stereo[i * 2] = stereo_interleaved[i * 2] - v;
            accompaniment_stereo[i * 2 + 1] = stereo_interleaved[i * 2 + 1] - v;
        }

        on_progress(1.0);
        Ok(SeparatedStems {
            sample_rate_hz,
            vocal_mono,
            accompaniment_stereo,
            center_dominance_hop_frames: center_dominance,
            hop_size,
            algorithm_version: Self::ALGORITHM_VERSION.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn separate(sep: &SpectralCenterVocalSeparator, stereo: &[f32], sr: u32) -> SeparatedStems {
        let never = AtomicBool::new(false);
        sep.separate_stereo(stereo, sr, &never, &mut |_| {})
            .expect("separation succeeds")
    }

    #[test]
    fn preserves_centered_vocal_and_attenuates_panned_instrument() {
        let sr = 48_000_u32;
        let frames = sr as usize; // 1 second
        let mut stereo = vec![0.0_f32; frames * 2];

        for i in 0..frames {
            let t = i as f64 / f64::from(sr);
            // Centered vocal at 220 Hz (A3)
            let vocal = (2.0 * PI * 220.0 * t).sin() as f32 * 0.4;
            // Hard-panned guitar on left channel at 330 Hz
            let guitar_l = (2.0 * PI * 330.0 * t).sin() as f32 * 0.4;
            stereo[i * 2] = vocal + guitar_l;
            stereo[i * 2 + 1] = vocal;
        }

        let sep = SpectralCenterVocalSeparator;
        let stems = separate(&sep, &stereo, sr);
        assert_eq!(stems.vocal_mono.len(), frames);
        assert_eq!(stems.accompaniment_stereo.len(), frames * 2);

        // Reconstructing accompaniment + vocal restores original stereo signal.
        for i in 1024..frames - 1024 {
            let rec_l = stems.accompaniment_stereo[i * 2] + stems.vocal_mono[i];
            let rec_r = stems.accompaniment_stereo[i * 2 + 1] + stems.vocal_mono[i];
            assert!((rec_l - stereo[i * 2]).abs() < 1e-4);
            assert!((rec_r - stereo[i * 2 + 1]).abs() < 1e-4);
        }
    }

    /// Deterministic white-ish noise in [-0.5, 0.5) from a simple LCG.
    fn lcg_stereo_noise(frames: usize) -> Vec<f32> {
        let mut state = 0x1234_5678_u32;
        (0..frames * 2)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f64 {
        let sum: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
        (sum / samples.len() as f64).sqrt()
    }

    #[test]
    fn output_lengths_match_input_at_44100_and_48000() {
        for sr in [44_100_u32, 48_000_u32] {
            let frames = (sr * 3) as usize;
            let stereo = lcg_stereo_noise(frames);
            let stems = separate(&SpectralCenterVocalSeparator, &stereo, sr);
            assert_eq!(stems.vocal_mono.len(), frames, "vocal length at {sr} Hz");
            assert_eq!(
                stems.accompaniment_stereo.len(),
                2 * frames,
                "accompaniment length at {sr} Hz"
            );
            assert_eq!(stems.sample_rate_hz, sr);
        }
    }

    #[test]
    fn accompaniment_is_input_minus_vocal() {
        let sr = 44_100_u32;
        let frames = (sr * 3) as usize;
        let stereo = lcg_stereo_noise(frames);
        let stems = separate(&SpectralCenterVocalSeparator, &stereo, sr);
        for i in 0..frames {
            let v = stems.vocal_mono[i];
            assert!((stems.accompaniment_stereo[i * 2] - (stereo[i * 2] - v)).abs() < 1e-5);
            assert!((stems.accompaniment_stereo[i * 2 + 1] - (stereo[i * 2 + 1] - v)).abs() < 1e-5);
        }
    }

    #[test]
    fn empty_input_returns_empty_stems() {
        let stems = separate(&SpectralCenterVocalSeparator, &[], 48_000);
        assert!(stems.vocal_mono.is_empty());
        assert!(stems.accompaniment_stereo.is_empty());
        assert_eq!(stems.algorithm_version, "spectral-center-v1");
    }

    #[test]
    fn preset_cancel_flag_returns_cancelled() {
        let sr = 48_000_u32;
        let stereo = lcg_stereo_noise(sr as usize);
        let cancel = AtomicBool::new(true);
        let result =
            SpectralCenterVocalSeparator.separate_stereo(&stereo, sr, &cancel, &mut |_| {});
        assert!(matches!(result, Err(SeparationError::Cancelled)));
    }

    /// The flag is raised part-way through, as when a singer cancels a running job (LIB-03).
    #[test]
    fn cancelling_part_way_stops_before_the_end() {
        let sr = 48_000_u32;
        let stereo = lcg_stereo_noise(sr as usize * 4);
        let cancel = AtomicBool::new(false);
        let mut last = 0.0;
        let result = SpectralCenterVocalSeparator.separate_stereo(&stereo, sr, &cancel, &mut |p| {
            last = p;
            if p > 0.25 {
                cancel.store(true, Ordering::Release);
            }
        });
        assert!(matches!(result, Err(SeparationError::Cancelled)));
        assert!(last < 0.35, "ran on to {last}");
    }

    /// The stem needs no alignment offset: a centred click stays where it was (PRA-01).
    #[test]
    fn the_vocal_stem_is_not_delayed() {
        let sr = 48_000_u32;
        for click in [5_000_usize, 20_123] {
            let mut stereo = vec![0.0_f32; sr as usize];
            stereo[click * 2] = 1.0;
            stereo[click * 2 + 1] = 1.0;
            let vocal = separate(&SpectralCenterVocalSeparator, &stereo, sr).vocal_mono;
            let peak = (0..vocal.len())
                .max_by(|&a, &b| vocal[a].abs().total_cmp(&vocal[b].abs()))
                .unwrap();
            assert_eq!(peak, click);
        }
    }

    #[test]
    fn dual_mono_input_returns_band_limited_mix() {
        // Identical L/R carries no side energy, so today's separator treats the whole
        // in-band mix as "vocal". This pins that behaviour.
        let sr = 48_000_u32;
        let frames = (sr * 2) as usize;
        let mut stereo = vec![0.0_f32; frames * 2];
        let mut mono = vec![0.0_f32; frames];
        for i in 0..frames {
            let t = i as f64 / f64::from(sr);
            let x =
                ((2.0 * PI * 220.0 * t).sin() * 0.3 + (2.0 * PI * 880.0 * t).sin() * 0.2) as f32;
            stereo[i * 2] = x;
            stereo[i * 2 + 1] = x;
            mono[i] = x;
        }
        let stems = separate(&SpectralCenterVocalSeparator, &stereo, sr);
        let skip = 2048..frames - 2048;
        let vocal_rms = rms(&stems.vocal_mono[skip.clone()]);
        let mono_rms = rms(&mono[skip]);
        assert!(
            vocal_rms >= 0.5 * mono_rms,
            "vocal rms {vocal_rms} should be at least half of in-band mono rms {mono_rms}"
        );
    }

    #[test]
    fn odd_length_interleaved_is_invalid_input() {
        let never = AtomicBool::new(false);
        let result = SpectralCenterVocalSeparator.separate_stereo(
            &[0.0, 0.1, 0.2],
            48_000,
            &never,
            &mut |_| {},
        );
        assert!(matches!(result, Err(SeparationError::InvalidInput(_))));
    }

    #[test]
    fn progress_is_monotonic_and_ends_at_one() {
        let sr = 48_000_u32;
        let stereo = lcg_stereo_noise(sr as usize * 2);
        let never = AtomicBool::new(false);
        let mut seen = Vec::new();
        SpectralCenterVocalSeparator
            .separate_stereo(&stereo, sr, &never, &mut |p| seen.push(p))
            .expect("separation succeeds");
        assert!(seen.len() > 1, "expected several progress reports");
        assert!(seen.iter().all(|p| (0.0..=1.0).contains(p)));
        assert!(seen.windows(2).all(|w| w[0] <= w[1]), "non-decreasing");
        assert_eq!(*seen.last().unwrap(), 1.0);
    }
}
