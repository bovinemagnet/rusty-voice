//! Short-time Fourier transform with the HTDemucs conventions of demucs
//! `htdemucs.py` `_spec` / `_ispec` and `spec.py` `spectro` / `ispectro`.
//!
//! `_spec` reflect-pads the signal by `3 * hop / 2` on the left and enough
//! on the right to reach a multiple of `hop`, runs `torch.stft` (periodic
//! Hann of `n_fft`, `normalized=True`, `center=True`), drops the Nyquist bin
//! and keeps frames `2..2 + le`, where `le = ceil(len / hop)`. `_ispec` puts
//! back a zero Nyquist bin and two zero frames on each side, runs
//! `torch.istft` and trims `3 * hop / 2` samples from the front.
//!
//! The kept frames never reach `torch.stft`'s own centre padding, so it is
//! not materialised here. As in demucs, the pair is not an identity: near
//! either end the dropped edge frames still count in the iSTFT window
//! envelope, and content in the dropped Nyquist bin is lost. Away from the
//! edges it is exact for signals without Nyquist content.

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

/// Complex spectrogram of one channel as `n_fft / 2` bins (Nyquist dropped)
/// per frame, then `ceil(x.len() / hop)` frames: `[frame][bin]`.
///
/// # Panics
///
/// Panics unless `hop * 4 == n_fft`, as demucs asserts.
#[cfg_attr(not(feature = "onnx"), allow(dead_code))]
pub(crate) fn stft(x: &[f32], n_fft: usize, hop: usize) -> Vec<Vec<Complex<f32>>> {
    assert_eq!(hop * 4, n_fft, "demucs requires hop == n_fft / 4");
    if x.is_empty() {
        return Vec::new();
    }
    let frames = x.len().div_ceil(hop);
    let pad = edge_pad(hop);
    let padded = pad1d_reflect(x, pad, pad + frames * hop - x.len());
    let window = hann(n_fft);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n_fft);
    let scale = 1.0 / (n_fft as f32).sqrt();
    let mut buffer = vec![Complex::new(0.0, 0.0); n_fft];
    // Frame k of `_spec` is `torch.stft` frame k + 2, which starts at `k * hop`
    // in the demucs-padded signal.
    (0..frames)
        .map(|k| {
            let start = k * hop;
            for ((b, &s), &w) in buffer
                .iter_mut()
                .zip(&padded[start..start + n_fft])
                .zip(&window)
            {
                *b = Complex::new(s * w, 0.0);
            }
            fft.process(&mut buffer);
            buffer[..n_fft / 2].iter().map(|&c| c * scale).collect()
        })
        .collect()
}

/// Inverse of [`stft`] following demucs `_ispec`; returns `length` samples.
///
/// # Panics
///
/// Panics unless `hop * 4 == n_fft` and every frame has `n_fft / 2` bins.
#[cfg_attr(not(feature = "onnx"), allow(dead_code))]
pub(crate) fn istft(
    frames: &[Vec<Complex<f32>>],
    n_fft: usize,
    hop: usize,
    length: usize,
) -> Vec<f32> {
    assert_eq!(hop * 4, n_fft, "demucs requires hop == n_fft / 4");
    let bins = n_fft / 2;
    let window = hann(n_fft);
    let fft = FftPlanner::<f32>::new().plan_fft_inverse(n_fft);
    // `normalized=True` multiplies by sqrt(n_fft); the inverse FFT is unscaled.
    let scale = (n_fft as f32).sqrt() / n_fft as f32;
    // Overlap-add domain of `torch.istft`: `_ispec` adds two zero frames on
    // each side, so frame k of `frames` starts at `(k + 2) * hop`.
    let total_frames = frames.len() + 4;
    let mut signal = vec![0.0_f32; (total_frames - 1) * hop + n_fft];
    let mut envelope = vec![0.0_f32; signal.len()];
    for j in 0..total_frames {
        for (e, &w) in envelope[j * hop..j * hop + n_fft].iter_mut().zip(&window) {
            *e += w * w;
        }
    }
    let mut buffer = vec![Complex::new(0.0, 0.0); n_fft];
    for (k, frame) in frames.iter().enumerate() {
        assert_eq!(frame.len(), bins, "frame {k} must have n_fft / 2 bins");
        // Hermitian spectrum with a zero Nyquist bin; the real part of the
        // complex inverse equals `irfft`, which ignores the DC imaginary part.
        buffer[..bins].copy_from_slice(frame);
        buffer[bins] = Complex::new(0.0, 0.0);
        for b in 1..bins {
            buffer[n_fft - b] = frame[b].conj();
        }
        fft.process(&mut buffer);
        let start = (k + 2) * hop;
        for ((out, c), &w) in signal[start..start + n_fft]
            .iter_mut()
            .zip(&buffer)
            .zip(&window)
        {
            *out += c.re * scale * w;
        }
    }
    // Skip `torch.istft`'s centre padding (n_fft / 2) and `_ispec`'s pad.
    let offset = n_fft / 2 + edge_pad(hop);
    (0..length)
        .map(|n| {
            let i = n + offset;
            match (signal.get(i), envelope.get(i)) {
                (Some(&s), Some(&e)) if e > ENVELOPE_FLOOR => s / e,
                _ => 0.0,
            }
        })
        .collect()
}

/// `torch.istft` rejects envelopes below this; the Hann overlap at a quarter
/// hop never comes close.
const ENVELOPE_FLOOR: f32 = 1e-11;

/// demucs `_spec` / `_ispec` edge padding: `hop // 2 * 3`.
fn edge_pad(hop: usize) -> usize {
    hop / 2 * 3
}

/// Periodic Hann window, as `torch.hann_window(n)`.
fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let s = (std::f64::consts::PI * i as f64 / n as f64).sin();
            (s * s) as f32
        })
        .collect()
}

/// demucs `hdemucs.pad1d` with `mode="reflect"`: inputs no longer than the
/// padding are first extended with zeros on the right, then on the left, so
/// the reflection is defined.
fn pad1d_reflect(x: &[f32], left: usize, right: usize) -> Vec<f32> {
    let max_pad = left.max(right);
    let (mut left, mut right) = (left, right);
    let mut base = x.to_vec();
    if x.len() <= max_pad {
        let extra = max_pad - x.len() + 1;
        let extra_right = right.min(extra);
        let extra_left = extra - extra_right;
        left -= extra_left;
        right -= extra_right;
        base = std::iter::repeat_n(0.0, extra_left)
            .chain(x.iter().copied())
            .chain(std::iter::repeat_n(0.0, extra_right))
            .collect();
    }
    let n = base.len() as isize;
    (-(left as isize)..n + right as isize)
        .map(|i| {
            let reflected = if i < 0 {
                -i
            } else if i >= n {
                2 * (n - 1) - i
            } else {
                i
            };
            base[reflected as usize]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const N_FFT: usize = 4096;
    const HOP: usize = 1024;

    /// Deterministic noise smoothed by `[1, 2, 1] / 4`, which has a double zero
    /// at Nyquist: demucs drops the Nyquist bin, so content there cannot survive
    /// the round trip.
    fn lcg_noise(len: usize) -> Vec<f32> {
        let mut state = 0x1234_5678_u32;
        let white: Vec<f32> = (0..len + 2)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect();
        white
            .windows(3)
            .map(|w| 0.25 * w[0] + 0.5 * w[1] + 0.25 * w[2])
            .collect()
    }

    #[test]
    fn stft_istft_round_trip_is_exact() {
        // Not a multiple of the hop, so the right-hand padding is exercised.
        let len = 20_000;
        let x = lcg_noise(len);

        let spec = stft(&x, N_FFT, HOP);
        assert_eq!(spec.len(), len.div_ceil(HOP));
        assert!(spec.iter().all(|frame| frame.len() == N_FFT / 2));

        let y = istft(&spec, N_FFT, HOP, len);
        assert_eq!(y.len(), len);

        // Exact at least one window from either end, where every overlapping
        // frame is kept and none reaches the reflect padding (whose kinks put
        // energy in the dropped Nyquist bin).
        for n in N_FFT..len - N_FFT {
            assert!(
                (y[n] - x[n]).abs() <= 1e-5,
                "sample {n}: {} vs {}",
                y[n],
                x[n]
            );
        }
        // demucs convention: at the first sample only the two kept frames of the
        // four overlapping ones contribute, and they carry half the envelope.
        assert!((y[0] - 0.5 * x[0]).abs() <= 1e-5, "{} vs {}", y[0], x[0]);
    }

    /// Start, in input samples, of the window of `_spec` frame `k`. That frame is
    /// `torch.stft` frame `k + 2` of the signal reflect-padded by `3 * hop / 2`
    /// on the left and centre-padded by `n_fft / 2`, so it starts at
    /// `(k + 2) * hop - n_fft / 2 - 3 * hop / 2 = k * hop - 3 * hop / 2`.
    fn frame_start(k: usize) -> f64 {
        k as f64 * HOP as f64 - 1.5 * HOP as f64
    }

    #[test]
    fn stft_of_impulse_matches_demucs_framing_window_and_sign() {
        // For a unit impulse at sample m, frame k windows x[s_k .. s_k + N] with
        // s_k = frame_start(k). With the periodic Hann w[i] = sin²(πi / N),
        // `normalized=True` (1 / sqrt(N)) and torch's forward kernel e^{-j2πbi/N}:
        //   z[k][b] = w[m - s_k] / sqrt(N) · e^{-j2πb(m - s_k)/N}  if s_k <= m < s_k + N,
        //   z[k][b] = 0 otherwise.
        // The impulse is far from both ends, so the reflect padding holds no copy of it.
        let len = 16 * HOP;
        let m = 5_000;
        let mut x = vec![0.0_f32; len];
        x[m] = 1.0;

        let spec = stft(&x, N_FFT, HOP);

        let n = N_FFT as f64;
        let mut frames_hit = 0;
        for (k, frame) in spec.iter().enumerate() {
            let offset = m as f64 - frame_start(k);
            let inside = (0.0..n).contains(&offset);
            frames_hit += usize::from(inside && offset > 0.0);
            for (b, &got) in frame.iter().enumerate() {
                let expected = if inside {
                    let w = (std::f64::consts::PI * offset / n).sin().powi(2);
                    let phase = -2.0 * std::f64::consts::PI * b as f64 * offset / n;
                    Complex::new(w * phase.cos(), w * phase.sin()) / n.sqrt()
                } else {
                    Complex::new(0.0, 0.0)
                };
                let error = Complex::new(f64::from(got.re), f64::from(got.im)) - expected;
                assert!(
                    error.norm() <= 1e-6,
                    "frame {k} bin {b}: {got} vs {expected}"
                );
            }
        }
        assert_eq!(
            frames_hit, 4,
            "a hop of N / 4 puts the impulse in four frames"
        );
    }

    #[test]
    fn stft_of_bin_centred_cosine_has_demucs_magnitude_and_phase() {
        // x[n] = A cos(2π b0 n / N). In frame k the windowed segment is
        // A cos(2π b0 i / N + θ_k) with θ_k = 2π b0 s_k / N. Its positive-frequency
        // half (A/2) e^{jθ_k} e^{j2π b0 i/N} transforms to (A/2) e^{jθ_k} W(b - b0),
        // where the periodic Hann has W(0) = N/2, W(±1) = -N/4 and W = 0 elsewhere;
        // the negative-frequency half lands at -b0 ± 1, far away. After 1 / sqrt(N):
        //   z[k][b0] = A sqrt(N) / 4 · e^{jθ_k},  z[k][b0 ± 1] = -A sqrt(N) / 8 · e^{jθ_k},
        // and every other bin is zero. For b0 = 101, θ_k = π/4 + kπ/2 (mod 2π), so the
        // imaginary part is non-zero and changes sign if the spectrum is conjugated.
        let len = 16 * HOP;
        let (amplitude, b0) = (0.5, 101);
        let n = N_FFT as f64;
        let x: Vec<f32> = (0..len)
            .map(|i| {
                (amplitude * (2.0 * std::f64::consts::PI * b0 as f64 * i as f64 / n).cos()) as f32
            })
            .collect();

        let spec = stft(&x, N_FFT, HOP);

        // Interior frames only: the window lies inside the signal, away from the padding.
        let interior =
            (0..spec.len()).filter(|&k| frame_start(k) >= 0.0 && frame_start(k) + n <= len as f64);
        let mut checked = 0;
        for k in interior {
            // θ_k = 2π b0 s_k / N, which is π/4 + kπ/2 (mod 2π) for b0 = 101.
            let theta = 2.0 * std::f64::consts::PI * b0 as f64 * frame_start(k) / n;
            assert!(
                theta.sin().abs() > 0.7,
                "frame {k}: imaginary part must be non-zero"
            );
            let peak = Complex::from_polar(amplitude * n.sqrt() / 4.0, theta);
            for (b, &got) in spec[k].iter().enumerate() {
                let expected = match b.abs_diff(b0) {
                    0 => peak,
                    1 => -peak / 2.0,
                    _ => Complex::new(0.0, 0.0),
                };
                let error = Complex::new(f64::from(got.re), f64::from(got.im)) - expected;
                assert!(
                    error.norm() <= 2e-4,
                    "frame {k} bin {b}: {got} vs {expected}"
                );
            }
            checked += 1;
        }
        assert_eq!(checked, 12, "frames 2..=13 lie inside the signal");
    }
}
