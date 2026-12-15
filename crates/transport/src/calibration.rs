//! Audible calibration pulse generator and loopback cross-correlation offset
//! estimator (AUD-03, Section 7.2).

use serde::{Deserialize, Serialize};

use crate::resample::resample_mono;

/// Minimum normalized correlation peak required to accept a calibration measurement.
pub const MIN_CORRELATION_CONFIDENCE: f32 = 0.35;
/// Minimum peak-to-mean ratio to reject noisy/weak captures.
pub const MIN_PEAK_SHARPNESS: f32 = 4.0;

/// Generated audible calibration probe signal.
#[derive(Debug, Clone)]
pub struct CalibrationSignal {
    pub sample_rate_hz: u32,
    /// Playback samples (mono, low-volume safe amplitude).
    pub samples: Vec<f32>,
    /// Start frame of the reference chirp inside `samples`.
    pub pulse_start_frame: usize,
    /// Length of the reference chirp template in frames.
    pub pulse_len_frames: usize,
}

/// Output of loopback offset estimation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationResult {
    /// Measured offset in seconds (positive means capture lags playback).
    pub measured_offset_sec: f64,
    /// Measured offset in milliseconds.
    pub measured_offset_ms: f64,
    /// Normalized peak correlation in `[0.0, 1.0]`.
    pub peak_correlation: f32,
    /// Peak-to-average ratio confirming an unambiguous match.
    pub sharpness: f32,
    /// Whether the measurement is strong enough to accept automatically.
    pub accepted: bool,
    pub reason: String,
}

/// Generates a low-volume linear sine sweep (500 Hz -> 2,400 Hz over 45 ms)
/// framed by silence so cross-correlation produces a sharp impulse peak even
/// through acoustic earpiece-to-mic capture.
#[must_use]
pub fn generate_calibration_signal(sample_rate_hz: u32) -> CalibrationSignal {
    let lead_silence = (f64::from(sample_rate_hz) * 0.15).round() as usize;
    let pulse_len = (f64::from(sample_rate_hz) * 0.045).round() as usize;
    let tail_silence = (f64::from(sample_rate_hz) * 0.60).round() as usize;
    let total = lead_silence + pulse_len + tail_silence;

    let mut samples = vec![0.0_f32; total];
    let f0 = 500.0_f64;
    let f1 = 2_400.0_f64;
    let dur = pulse_len as f64 / f64::from(sample_rate_hz);

    for i in 0..pulse_len {
        let t = i as f64 / f64::from(sample_rate_hz);
        let phase = 2.0 * std::f64::consts::PI * (f0 * t + 0.5 * (f1 - f0) * t * t / dur);
        // Hann taper to avoid speaker clicks
        let win =
            0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / (pulse_len - 1) as f64).cos());
        samples[lead_silence + i] = (phase.sin() * win * 0.25) as f32;
    }

    CalibrationSignal {
        sample_rate_hz,
        samples,
        pulse_start_frame: lead_silence,
        pulse_len_frames: pulse_len,
    }
}

/// Estimates round-trip latency offset by cross-correlating the captured signal
/// against the reference chirp template. Handles mismatched playback and capture
/// sample rates via explicit resampling.
#[must_use]
pub fn estimate_loopback_offset(
    probe: &CalibrationSignal,
    captured_mono: &[f32],
    capture_sample_rate_hz: u32,
) -> CalibrationResult {
    let aligned_capture = if capture_sample_rate_hz != probe.sample_rate_hz {
        resample_mono(captured_mono, capture_sample_rate_hz, probe.sample_rate_hz)
    } else {
        captured_mono.to_vec()
    };

    let template =
        &probe.samples[probe.pulse_start_frame..probe.pulse_start_frame + probe.pulse_len_frames];
    if aligned_capture.len() <= template.len() {
        return CalibrationResult {
            measured_offset_sec: 0.0,
            measured_offset_ms: 0.0,
            peak_correlation: 0.0,
            sharpness: 0.0,
            accepted: false,
            reason: "Captured audio is too short for calibration.".into(),
        };
    }

    let template_energy: f64 = template.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    if template_energy <= 1e-12 {
        return CalibrationResult {
            measured_offset_sec: 0.0,
            measured_offset_ms: 0.0,
            peak_correlation: 0.0,
            sharpness: 0.0,
            accepted: false,
            reason: "Empty calibration template.".into(),
        };
    }

    let max_pos = aligned_capture.len() - template.len();
    let mut best_pos = 0usize;
    let mut best_corr = 0.0_f64;
    let mut abs_sum = 0.0_f64;

    // Limit search window to +/- 500 ms around expected pulse start.
    let search_end = max_pos.min(probe.pulse_start_frame + (probe.sample_rate_hz as usize / 2));
    let search_start = probe
        .pulse_start_frame
        .saturating_sub(probe.sample_rate_hz as usize / 10);

    let mut count = 0usize;
    for pos in search_start..=search_end {
        let seg = &aligned_capture[pos..pos + template.len()];
        let mut dot = 0.0_f64;
        let mut seg_energy = 0.0_f64;
        for (&a, &b) in seg.iter().zip(template.iter()) {
            let af = f64::from(a);
            let bf = f64::from(b);
            dot += af * bf;
            seg_energy += af * af;
        }
        let denom = (template_energy * seg_energy).sqrt();
        let corr = if denom > 1e-7 {
            (dot / denom).abs()
        } else {
            0.0
        };
        abs_sum += corr;
        count += 1;
        if corr > best_corr {
            best_corr = corr;
            best_pos = pos;
        }
    }

    let mean_corr = if count > 0 {
        abs_sum / count as f64
    } else {
        1.0
    };
    let sharpness = if mean_corr > 1e-9 {
        (best_corr / mean_corr) as f32
    } else {
        0.0
    };

    let offset_frames = best_pos as i64 - probe.pulse_start_frame as i64;
    let measured_offset_sec = offset_frames as f64 / f64::from(probe.sample_rate_hz);
    let measured_offset_ms = measured_offset_sec * 1_000.0;
    let peak_correlation = best_corr as f32;

    let accepted =
        peak_correlation >= MIN_CORRELATION_CONFIDENCE && sharpness >= MIN_PEAK_SHARPNESS;
    let reason = if accepted {
        format!(
            "Calibration accepted: {:.1} ms offset (correlation {:.2}, sharpness {:.1}).",
            measured_offset_ms, peak_correlation, sharpness
        )
    } else {
        format!(
            "Weak calibration signal (correlation {:.2}, sharpness {:.1}); hold headphones closer to mic or adjust manually.",
            peak_correlation, sharpness
        )
    };

    CalibrationResult {
        measured_offset_sec,
        measured_offset_ms,
        peak_correlation,
        sharpness,
        accepted,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_known_delayed_loopback_across_mixed_sample_rates() {
        let probe = generate_calibration_signal(44_100);
        // Delay probe by 42.5 ms and resample to 48 kHz to simulate 44.1k playback / 48k capture.
        let delay_sec = 0.0425;
        let cap_sr = 48_000;
        let resampled = resample_mono(&probe.samples, 44_100, cap_sr);
        let delay_samples = (delay_sec * f64::from(cap_sr)).round() as usize;
        let mut captured = vec![0.0_f32; delay_samples];
        captured.extend_from_slice(&resampled);

        let res = estimate_loopback_offset(&probe, &captured, cap_sr);
        assert!(
            res.accepted,
            "expected accepted calibration: {}",
            res.reason
        );
        assert!(
            (res.measured_offset_ms - 42.5).abs() < 1.5,
            "expected ~42.5 ms, got {:.2} ms",
            res.measured_offset_ms
        );
    }

    #[test]
    fn rejects_silent_or_weak_capture() {
        let probe = generate_calibration_signal(48_000);
        let silence = vec![0.0_f32; probe.samples.len()];
        let res = estimate_loopback_offset(&probe, &silence, 48_000);
        assert!(!res.accepted);
    }
}
