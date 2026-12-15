//! Explicit sample-rate conversion supporting 44.1 kHz <-> 48 kHz and arbitrary
//! positive sample-rate ratios (Section 7.1).

/// Resamples a mono buffer from `src_rate_hz` to `dst_rate_hz` using Catmull-Rom
/// cubic Hermite interpolation (clean passband, low latency, deterministic).
#[must_use]
pub fn resample_mono(input: &[f32], src_rate_hz: u32, dst_rate_hz: u32) -> Vec<f32> {
    if input.is_empty() || src_rate_hz == 0 || dst_rate_hz == 0 {
        return Vec::new();
    }
    if src_rate_hz == dst_rate_hz {
        return input.to_vec();
    }
    let ratio = f64::from(src_rate_hz) / f64::from(dst_rate_hz);
    let out_len = ((input.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        out.push(resample_linear_cubic(input, src_pos));
    }
    out
}

/// Evaluates a mono buffer at fractional sample position `pos` using Catmull-Rom cubic interpolation.
#[inline]
#[must_use]
pub fn resample_linear_cubic(input: &[f32], pos: f64) -> f32 {
    if input.is_empty() {
        return 0.0;
    }
    let idx = pos.floor() as isize;
    let t = (pos - idx as f64) as f32;

    let sample = |k: isize| -> f32 {
        if k < 0 {
            input[0]
        } else if (k as usize) >= input.len() {
            input[input.len() - 1]
        } else {
            input[k as usize]
        }
    };

    let y0 = sample(idx - 1);
    let y1 = sample(idx);
    let y2 = sample(idx + 1);
    let y3 = sample(idx + 2);

    let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let a2 = -0.5 * y0 + 0.5 * y2;
    let a3 = y1;

    ((a0 * t + a1) * t + a2) * t + a3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_44100_to_48000_preserving_duration_and_tone() {
        let sr_in = 44_100;
        let sr_out = 48_000;
        let freq = 440.0;
        let input: Vec<f32> = (0..sr_in as usize)
            .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(sr_in)).sin() as f32)
            .collect();

        let output = resample_mono(&input, sr_in, sr_out);
        assert_eq!(output.len(), sr_out as usize);

        // Verify phase/amplitude match at t = 0.5s
        let mid_idx = (sr_out / 2) as usize;
        let expected =
            (2.0 * std::f64::consts::PI * freq * mid_idx as f64 / f64::from(sr_out)).sin() as f32;
        assert!((output[mid_idx] - expected).abs() < 0.01);
    }
}
