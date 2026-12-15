//! Duration-preserving pitch shifter (PRA-03: >= ±6 semitones).
//!
//! Uses a phase-vocoder overlap-add engine (`rustfft`) for non-zero semitone
//! shifts and exact zero-latency bypass when `semitones == 0`.

use std::f64::consts::PI;
use std::sync::Arc;

use rustfft::{Fft, FftPlanner, num_complex::Complex};

/// Minimum supported semitone shift.
pub const MIN_PITCH_SHIFT_SEMITONES: i8 = -12;
/// Maximum supported semitone shift.
pub const MAX_PITCH_SHIFT_SEMITONES: i8 = 12;

/// Streaming duration-preserving phase-vocoder pitch shifter for one channel.
pub struct PitchShifter {
    fft_size: usize,
    hop_size: usize,
    semitones: i8,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    in_fifo: Vec<f32>,
    out_fifo: Vec<f32>,
    output_accum: Vec<f32>,
    last_phase: Vec<f32>,
    sum_phase: Vec<f32>,
    ana_mag: Vec<f32>,
    ana_freq: Vec<f32>,
    syn_mag: Vec<f32>,
    syn_freq: Vec<f32>,
    fft_buf: Vec<Complex<f32>>,
    rover: usize,
}

impl std::fmt::Debug for PitchShifter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PitchShifter")
            .field("fft_size", &self.fft_size)
            .field("hop_size", &self.hop_size)
            .field("semitones", &self.semitones)
            .finish()
    }
}

impl PitchShifter {
    /// Creates a pitch shifter with 2048-point FFT and 4x overlap (512-sample hop).
    #[must_use]
    pub fn new(fft_size: usize, oversampling: usize) -> Self {
        let fft_size = fft_size.next_power_of_two().max(512);
        let oversampling = oversampling.max(4);
        let hop_size = fft_size / oversampling;
        let half = fft_size / 2 + 1;

        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(fft_size);
        let ifft = planner.plan_fft_inverse(fft_size);

        let window: Vec<f32> = (0..fft_size)
            .map(|i| {
                let phase = 2.0 * PI * i as f64 / fft_size as f64;
                (0.5 * (1.0 - phase.cos())) as f32
            })
            .collect();

        Self {
            fft_size,
            hop_size,
            semitones: 0,
            fft,
            ifft,
            window,
            in_fifo: vec![0.0; fft_size],
            out_fifo: vec![0.0; fft_size],
            output_accum: vec![0.0; fft_size * 2],
            last_phase: vec![0.0; half],
            sum_phase: vec![0.0; half],
            ana_mag: vec![0.0; half],
            ana_freq: vec![0.0; half],
            syn_mag: vec![0.0; half],
            syn_freq: vec![0.0; half],
            fft_buf: vec![Complex::new(0.0, 0.0); fft_size],
            rover: fft_size - hop_size,
        }
    }

    /// Sets the pitch shift in integer semitones (clamped to ±12).
    pub fn set_semitones(&mut self, semitones: i8) {
        let clamped = semitones.clamp(MIN_PITCH_SHIFT_SEMITONES, MAX_PITCH_SHIFT_SEMITONES);
        if clamped != self.semitones {
            self.semitones = clamped;
            self.reset();
        }
    }

    /// Returns the active semitone shift.
    #[must_use]
    pub const fn semitones(&self) -> i8 {
        self.semitones
    }

    /// Algorithmic latency in samples (0 when bypassed at 0 semitones).
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        if self.semitones == 0 {
            0
        } else {
            self.fft_size - self.hop_size
        }
    }

    /// Clears internal buffers (called on seek, loop wrap, or key change).
    pub fn reset(&mut self) {
        self.in_fifo.fill(0.0);
        self.out_fifo.fill(0.0);
        self.output_accum.fill(0.0);
        self.last_phase.fill(0.0);
        self.sum_phase.fill(0.0);
        self.rover = self.fft_size - self.hop_size;
    }

    /// Processes `input` into `output` (same length, preserving duration).
    /// When `semitones == 0`, performs an exact copy so returning to 0 restores
    /// original playback (PRA-03).
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let len = input.len().min(output.len());
        if self.semitones == 0 {
            output[..len].copy_from_slice(&input[..len]);
            return;
        }

        let pitch_factor = 2.0_f64.powf(f64::from(self.semitones) / 12.0);
        let in_fifo_latency = self.fft_size - self.hop_size;
        let half = self.fft_size / 2;
        let osamp = (self.fft_size / self.hop_size) as f64;
        let freq_per_bin = 1.0 / self.fft_size as f64;
        let expected_phase = 2.0 * PI * self.hop_size as f64 / self.fft_size as f64;
        let norm = 2.0 / (self.fft_size as f32 * (osamp as f32) * 0.5);

        for i in 0..len {
            self.in_fifo[self.rover] = input[i];
            output[i] = self.out_fifo[self.rover - in_fifo_latency];
            self.rover += 1;

            if self.rover >= self.fft_size {
                self.rover = in_fifo_latency;

                // Window and forward FFT
                for k in 0..self.fft_size {
                    self.fft_buf[k] = Complex::new(self.in_fifo[k] * self.window[k], 0.0);
                }
                self.fft.process(&mut self.fft_buf);

                // Analysis
                for k in 0..=half {
                    let re = f64::from(self.fft_buf[k].re);
                    let im = f64::from(self.fft_buf[k].im);
                    let mag = 2.0 * (re * re + im * im).sqrt();
                    let phase = im.atan2(re);

                    let mut delta = phase - f64::from(self.last_phase[k]);
                    self.last_phase[k] = phase as f32;
                    delta -= k as f64 * expected_phase;

                    let mut qpd = (delta / PI) as i64;
                    if qpd >= 0 {
                        qpd += qpd & 1;
                    } else {
                        qpd -= qpd & 1;
                    }
                    delta -= PI * qpd as f64;

                    let bin_dev = osamp * delta / (2.0 * PI);
                    let true_freq = (k as f64 + bin_dev) * freq_per_bin;

                    self.ana_mag[k] = mag as f32;
                    self.ana_freq[k] = true_freq as f32;
                }

                // Pitch-shift bins
                self.syn_mag.fill(0.0);
                self.syn_freq.fill(0.0);
                for k in 0..=half {
                    let dst = ((k as f64) * pitch_factor).round() as usize;
                    if dst <= half {
                        self.syn_mag[dst] += self.ana_mag[k];
                        self.syn_freq[dst] = (f64::from(self.ana_freq[k]) * pitch_factor) as f32;
                    }
                }

                // Synthesis
                for k in 0..=half {
                    let mag = f64::from(self.syn_mag[k]);
                    let mut tmp = f64::from(self.syn_freq[k]) / freq_per_bin - k as f64;
                    tmp = 2.0 * PI * tmp / osamp;
                    tmp += k as f64 * expected_phase;
                    self.sum_phase[k] = (f64::from(self.sum_phase[k]) + tmp) as f32;
                    let phase = f64::from(self.sum_phase[k]);
                    self.fft_buf[k] =
                        Complex::new((mag * phase.cos()) as f32, (mag * phase.sin()) as f32);
                }
                for k in (half + 1)..self.fft_size {
                    self.fft_buf[k] = Complex::new(0.0, 0.0);
                }

                // Inverse FFT and overlap-add
                self.ifft.process(&mut self.fft_buf);
                for k in 0..self.fft_size {
                    self.output_accum[k] += self.window[k] * self.fft_buf[k].re * norm;
                }
                for k in 0..self.hop_size {
                    self.out_fifo[k] = self.output_accum[k];
                }
                self.output_accum
                    .copy_within(self.hop_size..self.fft_size + self.hop_size, 0);
                self.output_accum[self.fft_size..].fill(0.0);
                self.in_fifo.copy_within(self.hop_size..self.fft_size, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_shift_is_bit_exact_bypass() {
        let mut shifter = PitchShifter::new(2048, 4);
        let input: Vec<f32> = (0..4096).map(|i| (i as f32 * 0.01).sin()).collect();
        let mut output = vec![0.0; input.len()];
        shifter.process(&input, &mut output);
        assert_eq!(input, output);
        assert_eq!(shifter.latency_samples(), 0);
    }

    #[test]
    fn plus_two_semitones_shifts_a3_to_b3_preserving_length() {
        let sr = 48_000_u32;
        let n = 24_000; // 0.5 seconds
        let a3_hz = 220.0_f64;
        let expected_b3_hz = a3_hz * 2.0_f64.powf(2.0 / 12.0); // ~246.94 Hz
        let input: Vec<f32> = (0..n)
            .map(|i| (2.0 * PI * a3_hz * i as f64 / f64::from(sr)).sin() as f32 * 0.5)
            .collect();
        let mut output = vec![0.0_f32; n];

        let mut shifter = PitchShifter::new(2048, 4);
        shifter.set_semitones(2);
        shifter.process(&input, &mut output);
        assert_eq!(output.len(), input.len());

        // Measure dominant frequency in the steady tail using zero crossings.
        let tail = &output[8_000..22_000];
        let mut crossings = 0usize;
        for w in tail.windows(2) {
            if w[0] <= 0.0 && w[1] > 0.0 {
                crossings += 1;
            }
        }
        let dur_sec = tail.len() as f64 / f64::from(sr);
        let measured_hz = crossings as f64 / dur_sec;
        assert!(
            (measured_hz - expected_b3_hz).abs() < 6.0,
            "expected B3 ~{expected_b3_hz:.2} Hz, measured {measured_hz:.2} Hz"
        );
    }
}
