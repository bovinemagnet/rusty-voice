//! Low-latency monophonic YIN pitch tracker for live microphone audio
//! (PRD Sections 6 & 8).
//!
//! Designed for zero heap allocations in the detection hot path, 60–1,200 Hz
//! vocal range including low voices (G2, A2), silence/unvoiced suppression,
//! and clipping detection.

use rusty_voice_scoring::hz_to_midi;
use serde::{Deserialize, Serialize};

/// Default minimum vocal fundamental frequency in Hz (PRD Section 6).
pub const DEFAULT_MIN_FREQ_HZ: f64 = 60.0;
/// Default maximum vocal fundamental frequency in Hz (PRD Section 6).
pub const DEFAULT_MAX_FREQ_HZ: f64 = 1_200.0;
/// Default YIN cumulative mean normalized difference threshold.
pub const DEFAULT_YIN_THRESHOLD: f32 = 0.15;
/// Default RMS silence gate (~ -46 dBFS).
pub const DEFAULT_RMS_GATE: f32 = 0.005;
/// Peak amplitude considered clipping.
pub const CLIPPING_THRESHOLD: f32 = 0.995;

/// Configuration for the YIN pitch detector.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct YinConfig {
    pub sample_rate_hz: u32,
    /// Analysis window size in samples. Must cover >= 2 cycles of `min_freq_hz`.
    pub window_size: usize,
    pub min_freq_hz: f64,
    pub max_freq_hz: f64,
    /// YIN CMNDF dip threshold (lower = stricter voicing).
    pub threshold: f32,
    /// Minimum RMS amplitude to consider a frame voiced.
    pub rms_gate: f32,
}

impl YinConfig {
    /// Creates a recommended low-latency vocal configuration for `sample_rate_hz`.
    #[must_use]
    pub fn for_sample_rate(sample_rate_hz: u32) -> Self {
        // Ensure at least 2.1 cycles of 60 Hz fit inside the window.
        let min_samples = ((f64::from(sample_rate_hz) / DEFAULT_MIN_FREQ_HZ) * 2.1).ceil() as usize;
        let window_size = min_samples.next_power_of_two().max(2048);
        Self {
            sample_rate_hz,
            window_size,
            min_freq_hz: DEFAULT_MIN_FREQ_HZ,
            max_freq_hz: DEFAULT_MAX_FREQ_HZ,
            threshold: DEFAULT_YIN_THRESHOLD,
            rms_gate: DEFAULT_RMS_GATE,
        }
    }
}

/// Result of pitch estimation on one audio analysis frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PitchEstimate {
    /// Fundamental frequency in Hz, or `None` when silent or unvoiced.
    pub freq_hz: Option<f64>,
    /// Fractional MIDI note equivalent of `freq_hz`.
    pub midi: Option<f64>,
    /// Periodicity confidence in `[0.0, 1.0]` (`1.0 - cmndf_min`).
    pub confidence: f32,
    /// RMS signal level of the analysed window.
    pub rms: f32,
    /// Peak absolute sample amplitude in the window.
    pub peak: f32,
    /// Whether any sample in the window reached clipping.
    pub clipped: bool,
}

/// Reusable YIN pitch detector with preallocated scratch buffers.
#[derive(Debug, Clone)]
pub struct YinDetector {
    config: YinConfig,
    diff: Vec<f32>,
    cmndf: Vec<f32>,
    min_tau: usize,
    max_tau: usize,
}

impl YinDetector {
    /// Allocates a new YIN detector for the given configuration.
    #[must_use]
    pub fn new(config: YinConfig) -> Self {
        let half = config.window_size / 2;
        let min_tau = ((f64::from(config.sample_rate_hz) / config.max_freq_hz).floor() as usize)
            .clamp(2, half.saturating_sub(2));
        let max_tau = ((f64::from(config.sample_rate_hz) / config.min_freq_hz).ceil() as usize)
            .clamp(min_tau + 1, half.saturating_sub(1));

        Self {
            config,
            diff: vec![0.0; max_tau + 2],
            cmndf: vec![0.0; max_tau + 2],
            min_tau,
            max_tau,
        }
    }

    /// Returns the active configuration.
    #[must_use]
    pub const fn config(&self) -> YinConfig {
        self.config
    }

    /// Runs YIN pitch detection on `samples` (must have length >= `config.window_size`).
    /// Performs zero heap allocations.
    pub fn detect(&mut self, samples: &[f32]) -> PitchEstimate {
        let n = self.config.window_size.min(samples.len());
        if n < self.max_tau * 2 {
            return PitchEstimate {
                freq_hz: None,
                midi: None,
                confidence: 0.0,
                rms: 0.0,
                peak: 0.0,
                clipped: false,
            };
        }

        let slice = &samples[..n];
        let mut sum_sq = 0.0_f64;
        let mut peak = 0.0_f32;
        let mut mean = 0.0_f64;

        for &x in slice {
            let a = x.abs();
            if a > peak {
                peak = a;
            }
            mean += f64::from(x);
            sum_sq += f64::from(x) * f64::from(x);
        }
        mean /= n as f64;
        let variance = (sum_sq / n as f64 - mean * mean).max(0.0);
        let rms = variance.sqrt() as f32;
        let clipped = peak >= CLIPPING_THRESHOLD;

        if rms < self.config.rms_gate {
            return PitchEstimate {
                freq_hz: None,
                midi: None,
                confidence: 0.0,
                rms,
                peak,
                clipped,
            };
        }

        // Step 1 & 2: Difference function d(tau) over w = n - max_tau - 1 samples
        // with DC offset removed so low-frequency bias never distorts dips.
        let dc = mean as f32;
        let w = n - self.max_tau - 1;
        self.diff[0] = 0.0;
        for tau in 1..=self.max_tau {
            // The samples compared lie around the centre of the window for every
            // tau, as that is the time the estimate is given.
            let first = (n - w - tau) / 2;
            let mut acc = 0.0_f32;
            for j in first..first + w {
                let delta = (slice[j] - dc) - (slice[j + tau] - dc);
                acc += delta * delta;
            }
            self.diff[tau] = acc;
        }

        // Step 3: Cumulative mean normalized difference function (CMNDF).
        self.cmndf[0] = 1.0;
        let mut running_sum = 0.0_f32;
        for tau in 1..=self.max_tau {
            running_sum += self.diff[tau];
            self.cmndf[tau] = if running_sum > 1e-12 {
                self.diff[tau] * (tau as f32) / running_sum
            } else {
                1.0
            };
        }

        // Step 4: Absolute threshold search — choose the first local minimum below threshold
        // to avoid sub-harmonic octave-low errors.
        let mut chosen_tau: Option<usize> = None;
        let mut tau = self.min_tau;
        while tau < self.max_tau {
            if self.cmndf[tau] < self.config.threshold {
                while tau + 1 < self.max_tau && self.cmndf[tau + 1] < self.cmndf[tau] {
                    tau += 1;
                }
                chosen_tau = Some(tau);
                break;
            }
            tau += 1;
        }

        let Some(best_tau) = chosen_tau else {
            return PitchEstimate {
                freq_hz: None,
                midi: None,
                confidence: 0.0,
                rms,
                peak,
                clipped,
            };
        };

        // Step 5: Parabolic interpolation around best_tau for sub-sample accuracy.
        let refined_tau = if best_tau > self.min_tau && best_tau < self.max_tau {
            let s0 = self.cmndf[best_tau - 1];
            let s1 = self.cmndf[best_tau];
            let s2 = self.cmndf[best_tau + 1];
            let denom = s0 - 2.0 * s1 + s2;
            if denom.abs() > 1e-12 {
                let shift = 0.5 * (s0 - s2) / denom;
                (best_tau as f64) + f64::from(shift.clamp(-0.5, 0.5))
            } else {
                best_tau as f64
            }
        } else {
            best_tau as f64
        };

        let freq_hz = f64::from(self.config.sample_rate_hz) / refined_tau;
        if freq_hz < self.config.min_freq_hz || freq_hz > self.config.max_freq_hz {
            return PitchEstimate {
                freq_hz: None,
                midi: None,
                confidence: 0.0,
                rms,
                peak,
                clipped,
            };
        }

        let confidence = (1.0 - self.cmndf[best_tau]).clamp(0.0, 1.0);
        PitchEstimate {
            freq_hz: Some(freq_hz),
            midi: hz_to_midi(freq_hz),
            confidence,
            rms,
            peak,
            clipped,
        }
    }
}

/// Timestamped live pitch frame produced by `StreamingPitchTracker`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrackedPitchFrame {
    /// Sample frame index at the centre of the analysed window.
    pub center_frame: i64,
    pub sample_rate_hz: u32,
    pub estimate: PitchEstimate,
}

/// Streaming ring-buffered wrapper around `YinDetector` that emits estimates
/// every `hop_size` samples (default 10 ms) with explicit sample timestamps.
#[derive(Debug, Clone)]
pub struct StreamingPitchTracker {
    detector: YinDetector,
    hop_size: usize,
    buffer: Vec<f32>,
    filled: usize,
    samples_since_hop: usize,
    total_frames_pushed: i64,
}

impl StreamingPitchTracker {
    /// Creates a streaming tracker for `sample_rate_hz` with a 10 ms hop.
    #[must_use]
    pub fn new(sample_rate_hz: u32) -> Self {
        let config = YinConfig::for_sample_rate(sample_rate_hz);
        let hop_size = ((f64::from(sample_rate_hz) * 0.010).round() as usize).max(64);
        Self::with_config(config, hop_size)
    }

    /// Creates a streaming tracker with custom YIN config and hop size.
    #[must_use]
    pub fn with_config(config: YinConfig, hop_size: usize) -> Self {
        let window_size = config.window_size;
        Self {
            detector: YinDetector::new(config),
            hop_size: hop_size.max(1),
            buffer: vec![0.0; window_size],
            filled: 0,
            samples_since_hop: 0,
            total_frames_pushed: 0,
        }
    }

    /// Resets buffered audio and frame counters (used on seek/loop/stream restart).
    pub fn reset(&mut self, start_frame: i64) {
        self.buffer.fill(0.0);
        self.filled = 0;
        self.samples_since_hop = 0;
        self.total_frames_pushed = start_frame;
    }

    /// Total frames pushed into this tracker since the last reset.
    #[must_use]
    pub const fn total_frames_pushed(&self) -> i64 {
        self.total_frames_pushed
    }

    /// Pushes mono samples and invokes `on_frame` for each completed hop.
    pub fn push_samples<F>(&mut self, samples: &[f32], mut on_frame: F)
    where
        F: FnMut(TrackedPitchFrame),
    {
        let win = self.buffer.len();
        let sr = self.detector.config.sample_rate_hz;
        let half_win = (win / 2) as i64;

        for &s in samples {
            if self.filled < win {
                self.buffer[self.filled] = s;
                self.filled += 1;
            } else {
                self.buffer.copy_within(1..win, 0);
                self.buffer[win - 1] = s;
            }
            self.total_frames_pushed += 1;
            self.samples_since_hop += 1;

            if self.filled == win && self.samples_since_hop >= self.hop_size {
                self.samples_since_hop = 0;
                let estimate = self.detector.detect(&self.buffer);
                let center_frame = self.total_frames_pushed - half_win;
                on_frame(TrackedPitchFrame {
                    center_frame,
                    sample_rate_hz: sr,
                    estimate,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_voice_scoring::cents_error;

    fn sine_wave(freq_hz: f64, sr: u32, len: usize, amp: f32) -> Vec<f32> {
        (0..len)
            .map(|i| {
                let t = i as f64 / f64::from(sr);
                (2.0 * std::f64::consts::PI * freq_hz * t).sin() as f32 * amp
            })
            .collect()
    }

    fn rich_vocal_wave(freq_hz: f64, sr: u32, len: usize, amp: f32) -> Vec<f32> {
        (0..len)
            .map(|i| {
                let t = i as f64 / f64::from(sr);
                let w = 2.0 * std::f64::consts::PI * freq_hz * t;
                let s = 0.55 * w.sin()
                    + 0.25 * (2.0 * w).sin()
                    + 0.12 * (3.0 * w).sin()
                    + 0.08 * (4.0 * w).sin();
                s as f32 * amp
            })
            .collect()
    }

    #[test]
    fn silence_produces_no_pitch() {
        let mut det = YinDetector::new(YinConfig::for_sample_rate(48_000));
        let silence = vec![0.0_f32; det.config().window_size];
        let est = det.detect(&silence);
        assert!(est.freq_hz.is_none());
        assert!(est.midi.is_none());
        assert!(!est.clipped);
    }

    #[test]
    fn low_voices_g2_a2_and_mid_high_notes_within_5_cents() {
        let sr = 48_000;
        let mut det = YinDetector::new(YinConfig::for_sample_rate(sr));
        let n = det.config().window_size;

        // Test G2 (98 Hz), A2 (110 Hz), A3 (220 Hz), A4 (440 Hz), C6 (1046.5 Hz)
        for &target_hz in &[98.0, 110.0, 220.0, 440.0, 1_046.5] {
            let signal = rich_vocal_wave(target_hz, sr, n, 0.5);
            let est = det.detect(&signal);
            let measured = est.freq_hz.expect("expected pitch detection");
            let err = cents_error(measured, target_hz).unwrap().abs();
            assert!(
                err < 5.0,
                "target={target_hz} Hz measured={measured:.2} Hz err={err:.2} cents"
            );
            assert!(est.confidence > 0.85);
        }
    }

    /// A frame has the time of its window's centre, so a change of note must be
    /// heard when it reaches the centre, whatever the pitch.
    #[test]
    fn a_change_of_note_is_heard_at_the_centre_of_the_window() {
        let sr = 48_000;
        let mut det = YinDetector::new(YinConfig::for_sample_rate(sr));
        let n = det.config().window_size;
        for low_hz in [220.0, 440.0, 880.0] {
            let middle_hz = low_hz * 2.0_f64.powf(0.125);
            let low = rich_vocal_wave(low_hz, sr, n, 0.5);
            let high = rich_vocal_wave(low_hz * 2.0_f64.powf(0.25), sr, n, 0.5);
            let mut heard = |at: usize| {
                let window: Vec<f32> = low[..at].iter().chain(&high[at..]).copied().collect();
                det.detect(&window).freq_hz
            };
            // Slide the change through the window: the last place where the new note
            // is heard, and the first where the old one is.
            let places: Vec<usize> = (0..=n).step_by(64).collect();
            let new = places
                .iter()
                .rfind(|&&at| heard(at).is_some_and(|hz| hz > middle_hz));
            let old = places
                .iter()
                .find(|&&at| heard(at).is_some_and(|hz| hz < middle_hz));
            let change = (new.unwrap() + old.unwrap()) as f64 / 2.0;
            let off_ms = (change - n as f64 / 2.0) / f64::from(sr) * 1_000.0;
            assert!(
                off_ms.abs() < 3.0,
                "{low_hz} Hz: heard {off_ms:+.1} ms from the centre"
            );
        }
    }

    #[test]
    fn white_noise_is_suppressed_as_unvoiced() {
        let mut det = YinDetector::new(YinConfig::for_sample_rate(48_000));
        let n = det.config().window_size;
        // Deterministic LCG pseudo-random noise
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let noise: Vec<f32> = (0..n)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let v = ((state >> 33) as f32) / (u32::MAX as f32 / 2.0) - 1.0;
                v * 0.25
            })
            .collect();
        let est = det.detect(&noise);
        assert!(
            est.freq_hz.is_none(),
            "noise should not produce pitch: {est:?}"
        );
    }

    #[test]
    fn detects_clipping_and_streams_accurately() {
        let sr = 44_100;
        let mut tracker = StreamingPitchTracker::new(sr);
        let clipped_wave = sine_wave(220.0, sr, 4_410, 1.0);
        let mut frames = Vec::new();
        tracker.push_samples(&clipped_wave, |f| frames.push(f));
        assert!(!frames.is_empty());
        assert!(frames.iter().all(|f| f.estimate.clipped));
        let last = frames.last().unwrap().estimate.freq_hz.unwrap();
        assert!(cents_error(last, 220.0).unwrap().abs() < 5.0);
    }

    #[test]
    fn streaming_window_timestamps_and_gap_reset_prevent_bleed() {
        let sr = 48_000;
        let cfg = YinConfig::for_sample_rate(sr);
        let win = cfg.window_size;
        let hop = 480; // 10ms
        let mut tracker = StreamingPitchTracker::with_config(cfg, hop);

        // Push 440 Hz tone for win + hop samples.
        let a4 = sine_wave(440.0, sr, win + hop, 0.4);
        let mut first_frames = Vec::new();
        tracker.push_samples(&a4, |f| first_frames.push(f));
        assert!(!first_frames.is_empty());
        // First emitted frame center must equal `win - win/2 = win/2`.
        assert_eq!(first_frames[0].center_frame, (win / 2) as i64);
        assert!(
            cents_error(first_frames[0].estimate.freq_hz.unwrap(), 440.0)
                .unwrap()
                .abs()
                < 5.0
        );

        // Reset across a seek/gap starting at frame 100_000 and push silence -> must not bleed 440 Hz.
        tracker.reset(100_000);
        let silence = vec![0.0_f32; win + hop];
        let mut after_gap = Vec::new();
        tracker.push_samples(&silence, |f| after_gap.push(f));
        assert!(!after_gap.is_empty());
        assert_eq!(after_gap[0].center_frame, 100_000 + (win / 2) as i64);
        assert!(
            after_gap.iter().all(|f| f.estimate.freq_hz.is_none()),
            "old pitch must never bleed across a reset gap"
        );
    }
}
