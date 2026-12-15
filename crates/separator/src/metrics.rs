//! Separation quality metrics: pure functions with no external dependencies.

/// Stabiliser added to numerator and denominator, as in the MDX/MUSDB "new SDR".
const EPSILON: f64 = 1e-7;

/// Signal-to-distortion ratio in decibels:
/// `10 * log10((sum(s^2) + eps) / (sum((s - s_hat)^2) + eps))`.
///
/// Accumulates in `f64`. Identical signals give a large finite value rather
/// than infinity.
///
/// # Panics
///
/// Panics if `reference` and `estimate` differ in length.
pub fn sdr_db(reference: &[f32], estimate: &[f32]) -> f64 {
    assert_eq!(
        reference.len(),
        estimate.len(),
        "reference and estimate must have equal length"
    );
    let mut signal = 0.0_f64;
    let mut noise = 0.0_f64;
    for (&s, &e) in reference.iter().zip(estimate) {
        let s = f64::from(s);
        let d = s - f64::from(e);
        signal += s * s;
        noise += d * d;
    }
    10.0 * ((signal + EPSILON) / (noise + EPSILON)).log10()
}

/// Median of per-chunk [`sdr_db`], skipping chunks whose reference is all zero.
///
/// A final partial chunk counts as a chunk. With an even number of non-silent
/// chunks the median is the mean of the two middle values. Returns `None` when
/// every chunk is silent (or the input is empty).
///
/// # Panics
///
/// Panics if the lengths differ or `chunk_frames` is zero.
pub fn chunked_median_sdr_db(
    reference: &[f32],
    estimate: &[f32],
    chunk_frames: usize,
) -> Option<f64> {
    assert_eq!(
        reference.len(),
        estimate.len(),
        "reference and estimate must have equal length"
    );
    assert!(chunk_frames > 0, "chunk_frames must be non-zero");
    let mut values: Vec<f64> = reference
        .chunks(chunk_frames)
        .zip(estimate.chunks(chunk_frames))
        .filter(|(r, _)| r.iter().any(|&x| x != 0.0))
        .map(|(r, e)| sdr_db(r, e))
        .collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_gain_estimate_is_6_02_db() {
        let sdr = sdr_db(&[1.0, 0.0, 1.0, 0.0], &[0.5, 0.0, 0.5, 0.0]);
        assert!((sdr - 6.0206).abs() < 1e-3, "sdr was {sdr}");
    }

    #[test]
    fn identical_signals_give_large_finite_sdr() {
        let signal = [0.3_f32, -0.2, 0.5, 0.1];
        let sdr = sdr_db(&signal, &signal);
        assert!(sdr.is_finite() && sdr > 60.0, "sdr was {sdr}");
    }

    #[test]
    fn silent_reference_chunks_are_skipped() {
        let reference = [0.0, 0.0, 1.0, 0.0];
        let estimate = [0.4, 0.4, 0.5, 0.0];
        let expected = sdr_db(&reference[2..], &estimate[2..]);
        let actual = chunked_median_sdr_db(&reference, &estimate, 2).expect("one loud chunk");
        assert!((actual - expected).abs() < 1e-9);
    }

    #[test]
    fn all_silent_reference_is_none() {
        assert_eq!(chunked_median_sdr_db(&[0.0; 4], &[0.1; 4], 2), None);
    }

    #[test]
    fn final_partial_chunk_counts_and_even_count_averages_middle_values() {
        let reference = [1.0, 1.0, 1.0];
        let estimate = [0.5, 0.5, 0.9];
        let a = sdr_db(&reference[..2], &estimate[..2]);
        let b = sdr_db(&reference[2..], &estimate[2..]);
        let actual = chunked_median_sdr_db(&reference, &estimate, 2).unwrap();
        assert!((actual - (a + b) / 2.0).abs() < 1e-9);
    }

    #[test]
    #[should_panic]
    fn length_mismatch_panics() {
        sdr_db(&[1.0, 2.0], &[1.0]);
    }

    #[test]
    #[should_panic]
    fn chunked_length_mismatch_panics() {
        chunked_median_sdr_db(&[1.0, 2.0], &[1.0], 1);
    }

    #[test]
    #[should_panic]
    fn zero_chunk_frames_panics() {
        chunked_median_sdr_db(&[1.0], &[1.0], 0);
    }
}
