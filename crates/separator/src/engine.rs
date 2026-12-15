//! Model-agnostic segment engine (PRD 7.3).
//!
//! Runs any fixed-length stereo source-separation model (for example an ONNX
//! HTDemucs export) over a whole song. The engine resamples to the model rate,
//! normalises as demucs `apply_model` does, cuts overlapping segments with
//! linear crossfades, overlap-adds the vocal estimates, and maps the result
//! back to the source rate and length. Inference itself sits behind
//! [`ModelRunner`], so the engine can be tested without a model.
//!
//! Separation is offline work: never call it from an audio callback thread.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::SUPPORTED_SAMPLE_RATES_HZ;
use crate::resample::resample_planar;
use crate::spectral::{SeparatedStems, SeparationError, VocalSeparator};

/// Hop size reported in [`SeparatedStems::hop_size`]; the engine produces no
/// centre-dominance track.
const HOP_SIZE: usize = 512;

/// Below this standard deviation the mixture is treated as silent and is not scaled.
const MIN_STD: f64 = 1e-8;

/// Largest accepted overlap fraction, keeping the segment stride positive.
pub(crate) const MAX_OVERLAP: f32 = 0.99;

/// Fixed-length stereo source-separation model.
pub trait ModelRunner: Send + Sync {
    /// Sample rate the model expects, in hertz.
    fn model_sample_rate_hz(&self) -> u32;

    /// Number of frames in each model segment.
    fn segment_frames(&self) -> usize;

    /// Planar normalised stereo in, planar stereo vocal estimate out, both `segment_frames` long.
    /// The engine has already normalised the input; runners must not normalise again.
    fn run_segment(
        &self,
        left: &[f32],
        right: &[f32],
    ) -> Result<(Vec<f32>, Vec<f32>), SeparationError>;
}

/// [`VocalSeparator`] that runs a [`ModelRunner`] over overlapping segments.
///
/// Non-empty input must be at a rate in [`SUPPORTED_SAMPLE_RATES_HZ`];
/// any other rate, zero included, is [`SeparationError::InvalidInput`].
pub struct SegmentEngine<R: ModelRunner> {
    runner: R,
    overlap: f32,
    version: String,
}

impl<R: ModelRunner> SegmentEngine<R> {
    /// Creates an engine; `overlap` is the fraction of each segment shared with
    /// its neighbour (demucs uses 0.25) and is clamped to `0.0..=0.99`.
    pub fn new(runner: R, overlap: f32, version: String) -> Self {
        let overlap = if overlap.is_finite() {
            overlap.clamp(0.0, MAX_OVERLAP)
        } else {
            0.0
        };
        Self {
            runner,
            overlap,
            version,
        }
    }

    fn empty_stems(&self, sample_rate_hz: u32) -> SeparatedStems {
        SeparatedStems {
            sample_rate_hz,
            vocal_mono: Vec::new(),
            accompaniment_stereo: Vec::new(),
            center_dominance_hop_frames: Vec::new(),
            hop_size: HOP_SIZE,
            algorithm_version: self.version.clone(),
        }
    }

    /// Runs the model over normalised planar channels at the model rate and
    /// returns the weight-normalised vocal estimate for each channel.
    fn run_segments(
        &self,
        left: &[f32],
        right: &[f32],
        cancel_flag: &AtomicBool,
        on_progress: &mut dyn FnMut(f32),
    ) -> Result<(Vec<f32>, Vec<f32>), SeparationError> {
        let segment_frames = self.runner.segment_frames();
        if segment_frames == 0 {
            return Err(SeparationError::Backend(
                "model segment length is zero".to_string(),
            ));
        }
        let frames = left.len();
        let overlap_frames = overlap_frames(segment_frames, self.overlap);
        let starts = segment_starts(frames, segment_frames, overlap_frames);
        let total = starts.len();

        let mut vocal_left = vec![0.0_f32; frames];
        let mut vocal_right = vec![0.0_f32; frames];
        let mut weight_sum = vec![0.0_f32; frames];
        let mut segment_left = vec![0.0_f32; segment_frames];
        let mut segment_right = vec![0.0_f32; segment_frames];

        for (index, &start) in starts.iter().enumerate() {
            if cancel_flag.load(Ordering::Relaxed) {
                return Err(SeparationError::Cancelled);
            }
            let valid = (frames - start).min(segment_frames);
            segment_left[..valid].copy_from_slice(&left[start..start + valid]);
            segment_left[valid..].fill(0.0);
            segment_right[..valid].copy_from_slice(&right[start..start + valid]);
            segment_right[valid..].fill(0.0);

            let (out_left, out_right) = self.runner.run_segment(&segment_left, &segment_right)?;
            check_segment_output(&out_left, &out_right, segment_frames)?;

            let weights =
                segment_weights(segment_frames, overlap_frames, index > 0, index + 1 < total);
            let span = start..start + valid;
            for ((((acc_l, acc_r), acc_w), (&l, &r)), &w) in vocal_left[span.clone()]
                .iter_mut()
                .zip(&mut vocal_right[span.clone()])
                .zip(&mut weight_sum[span])
                .zip(out_left.iter().zip(&out_right))
                .zip(&weights)
            {
                *acc_l += w * l;
                *acc_r += w * r;
                *acc_w += w;
            }
            on_progress((index + 1) as f32 / total as f32);
        }

        for ((l, r), &w) in vocal_left.iter_mut().zip(&mut vocal_right).zip(&weight_sum) {
            if w > 0.0 {
                *l /= w;
                *r /= w;
            }
        }
        Ok((vocal_left, vocal_right))
    }
}

impl<R: ModelRunner> VocalSeparator for SegmentEngine<R> {
    fn algorithm_version(&self) -> &str {
        &self.version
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
        if frames == 0 {
            on_progress(1.0);
            return Ok(self.empty_stems(sample_rate_hz));
        }
        if !SUPPORTED_SAMPLE_RATES_HZ.contains(&sample_rate_hz) {
            return Err(SeparationError::InvalidInput(format!(
                "sample rate {sample_rate_hz} Hz is outside the supported {}..={} Hz",
                SUPPORTED_SAMPLE_RATES_HZ.start(),
                SUPPORTED_SAMPLE_RATES_HZ.end()
            )));
        }
        let model_rate_hz = self.runner.model_sample_rate_hz();
        if model_rate_hz == 0 {
            return Err(SeparationError::Backend(
                "model sample rate is zero".to_string(),
            ));
        }

        let model_frames =
            (frames as u64 * u64::from(model_rate_hz)).div_ceil(u64::from(sample_rate_hz)) as usize;
        // One channel at a time, so at most one input-rate planar copy is alive;
        // `resample_planar` frees it (or reuses it when the rates match).
        let mut left = resample_planar(
            deinterleave(stereo_interleaved, 0),
            sample_rate_hz,
            model_rate_hz,
            model_frames,
        );
        let mut right = resample_planar(
            deinterleave(stereo_interleaved, 1),
            sample_rate_hz,
            model_rate_hz,
            model_frames,
        );

        let mix_mono: Vec<f32> = left
            .iter()
            .zip(&right)
            .map(|(l, r)| 0.5 * (l + r))
            .collect();
        let (mean, std) = normalise(&mix_mono);
        drop(mix_mono);
        apply_normalisation(&mut left, mean, std);
        apply_normalisation(&mut right, mean, std);

        let (mut vocal_left, mut vocal_right) =
            self.run_segments(&left, &right, cancel_flag, on_progress)?;
        drop((left, right));

        denormalise(&mut vocal_left, mean, std);
        denormalise(&mut vocal_right, mean, std);
        // Resampling back consumes the model-rate vocals; the left channel
        // becomes the mono vocal in place.
        let mut vocal_mono = resample_planar(vocal_left, model_rate_hz, sample_rate_hz, frames);
        let vocal_right = resample_planar(vocal_right, model_rate_hz, sample_rate_hz, frames);
        for (l, &r) in vocal_mono.iter_mut().zip(&vocal_right) {
            *l = 0.5 * (*l + r);
        }
        drop(vocal_right);

        let (input_frames, _) = stereo_interleaved.as_chunks::<2>();
        let accompaniment_stereo = input_frames
            .iter()
            .zip(&vocal_mono)
            .flat_map(|(&[l, r], vocal)| [l - vocal, r - vocal])
            .collect();

        Ok(SeparatedStems {
            vocal_mono,
            accompaniment_stereo,
            ..self.empty_stems(sample_rate_hz)
        })
    }
}

/// Mean and standard deviation of the mono mixture, as in demucs `apply_model`.
///
/// The engine is the only layer that normalises: model runners receive the
/// normalised segments and must not normalise again. A deviation below
/// `1e-8` (silence) is replaced by `1.0`, so the result is always at least `1e-8`.
pub(crate) fn normalise(mix_mono: &[f32]) -> (f32, f32) {
    let n = mix_mono.len();
    let mean = mix_mono.iter().map(|&m| f64::from(m)).sum::<f64>() / n.max(1) as f64;
    // Unbiased estimator, matching `torch.Tensor.std`.
    let variance = mix_mono
        .iter()
        .map(|&m| (f64::from(m) - mean).powi(2))
        .sum::<f64>()
        / n.saturating_sub(1).max(1) as f64;
    let std = variance.sqrt();
    let std = if std < MIN_STD { 1.0 } else { std };
    (mean as f32, std as f32)
}

/// One channel of interleaved stereo as a planar vector.
fn deinterleave(stereo_interleaved: &[f32], channel: usize) -> Vec<f32> {
    stereo_interleaved
        .iter()
        .skip(channel)
        .step_by(2)
        .copied()
        .collect()
}

fn apply_normalisation(samples: &mut [f32], mean: f32, std: f32) {
    samples.iter_mut().for_each(|s| *s = (*s - mean) / std);
}

fn denormalise(samples: &mut [f32], mean: f32, std: f32) {
    samples.iter_mut().for_each(|s| *s = *s * std + mean);
}

/// Number of frames each segment shares with its neighbour, leaving a stride of at least one.
fn overlap_frames(segment_frames: usize, overlap: f32) -> usize {
    ((segment_frames as f64 * f64::from(overlap)).round() as usize).min(segment_frames - 1)
}

/// Start frames of the segments covering `frames`, spaced `segment_frames - overlap_frames` apart.
/// The last segment may run past the end; the engine pads it with silence.
fn segment_starts(frames: usize, segment_frames: usize, overlap_frames: usize) -> Vec<usize> {
    let stride = segment_frames - overlap_frames;
    let count = 1 + frames.saturating_sub(segment_frames).div_ceil(stride);
    (0..count).map(|i| i * stride).collect()
}

/// Linear crossfade weights for one segment: a ramp over `overlap_frames` at
/// each edge that has a neighbour, and full weight elsewhere. Adjacent ramps
/// sum to one across a shared region.
fn segment_weights(
    segment_frames: usize,
    overlap_frames: usize,
    fade_in: bool,
    fade_out: bool,
) -> Vec<f32> {
    let mut weights = vec![1.0_f32; segment_frames];
    let ramp = |k: usize| (k as f32 + 0.5) / overlap_frames as f32;
    if fade_in {
        for (k, w) in weights.iter_mut().take(overlap_frames).enumerate() {
            *w = ramp(k);
        }
    }
    if fade_out {
        for (k, w) in weights.iter_mut().rev().take(overlap_frames).enumerate() {
            *w = ramp(k);
        }
    }
    weights
}

fn check_segment_output(
    left: &[f32],
    right: &[f32],
    segment_frames: usize,
) -> Result<(), SeparationError> {
    if left.len() != segment_frames || right.len() != segment_frames {
        return Err(SeparationError::Backend(format!(
            "model returned {} and {} frames, expected {segment_frames}",
            left.len(),
            right.len()
        )));
    }
    if !left.iter().chain(right).all(|s| s.is_finite()) {
        return Err(SeparationError::Backend(
            "model returned non-finite samples".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    /// Fake model that returns its (normalised) input as the vocal estimate.
    struct IdentityRunner {
        sample_rate_hz: u32,
        segment_frames: usize,
    }

    impl ModelRunner for IdentityRunner {
        fn model_sample_rate_hz(&self) -> u32 {
            self.sample_rate_hz
        }

        fn segment_frames(&self) -> usize {
            self.segment_frames
        }

        fn run_segment(
            &self,
            left: &[f32],
            right: &[f32],
        ) -> Result<(Vec<f32>, Vec<f32>), SeparationError> {
            Ok((left.to_vec(), right.to_vec()))
        }
    }

    /// Fake model that counts calls and raises the shared cancel flag on call 2.
    struct CountingRunner {
        calls: Arc<AtomicUsize>,
        cancel_flag: Arc<AtomicBool>,
    }

    impl ModelRunner for CountingRunner {
        fn model_sample_rate_hz(&self) -> u32 {
            44_100
        }

        fn segment_frames(&self) -> usize {
            1_000
        }

        fn run_segment(
            &self,
            left: &[f32],
            right: &[f32],
        ) -> Result<(Vec<f32>, Vec<f32>), SeparationError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == 2 {
                self.cancel_flag.store(true, Ordering::SeqCst);
            }
            Ok((left.to_vec(), right.to_vec()))
        }
    }

    /// Fake model whose inference always fails.
    struct FailingRunner;

    impl ModelRunner for FailingRunner {
        fn model_sample_rate_hz(&self) -> u32 {
            44_100
        }

        fn segment_frames(&self) -> usize {
            1_000
        }

        fn run_segment(
            &self,
            _left: &[f32],
            _right: &[f32],
        ) -> Result<(Vec<f32>, Vec<f32>), SeparationError> {
            Err(SeparationError::Backend("inference failed".to_string()))
        }
    }

    /// Fake model whose vocal estimate for every segment is a constant equal
    /// to the zero-based index of the call, ignoring its input.
    #[derive(Default)]
    struct IndexRunner {
        calls: AtomicUsize,
    }

    impl ModelRunner for IndexRunner {
        fn model_sample_rate_hz(&self) -> u32 {
            44_100
        }

        fn segment_frames(&self) -> usize {
            1_000
        }

        fn run_segment(
            &self,
            left: &[f32],
            _right: &[f32],
        ) -> Result<(Vec<f32>, Vec<f32>), SeparationError> {
            let index = self.calls.fetch_add(1, Ordering::SeqCst) as f32;
            Ok((vec![index; left.len()], vec![index; left.len()]))
        }
    }

    fn identity_engine(
        sample_rate_hz: u32,
        segment_frames: usize,
    ) -> SegmentEngine<IdentityRunner> {
        SegmentEngine::new(
            IdentityRunner {
                sample_rate_hz,
                segment_frames,
            },
            0.25,
            "identity-test".to_string(),
        )
    }

    fn separate<R: ModelRunner>(
        engine: &SegmentEngine<R>,
        stereo: &[f32],
        sample_rate_hz: u32,
    ) -> Result<SeparatedStems, SeparationError> {
        let cancel_flag = AtomicBool::new(false);
        engine.separate_stereo(stereo, sample_rate_hz, &cancel_flag, &mut |_| {})
    }

    /// Deterministic stereo noise with differing channels.
    fn lcg_stereo_noise(frames: usize) -> Vec<f32> {
        let mut state = 0x2545_f491_u32;
        (0..frames * 2)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect()
    }

    fn assert_accompaniment_is_input_minus_vocal(input: &[f32], stems: &SeparatedStems) {
        assert_eq!(stems.accompaniment_stereo.len(), input.len());
        for (i, vocal) in stems.vocal_mono.iter().enumerate() {
            for c in 0..2 {
                let expected = input[2 * i + c] - vocal;
                assert!((stems.accompaniment_stereo[2 * i + c] - expected).abs() <= 1e-5);
            }
        }
    }

    #[test]
    fn normalise_guards_zero_std() {
        let (mean, std) = normalise(&[0.3_f32; 1_000]);
        assert!((mean - 0.3).abs() <= 1e-6, "mean {mean}");
        assert_eq!(std, 1.0, "silence is not scaled");

        let (mean, std) = normalise(&[1.0, -1.0, 1.0, -1.0]);
        assert!(mean.abs() <= 1e-6, "mean {mean}");
        // Unbiased, as `torch.Tensor.std`: sqrt(4 / 3).
        assert!((std - (4.0_f32 / 3.0).sqrt()).abs() <= 1e-6, "std {std}");

        let (mean, std) = normalise(&[]);
        assert_eq!((mean, std), (0.0, 1.0));
    }

    #[test]
    fn identity_runner_returns_mono_mixture_as_vocal() {
        let engine = identity_engine(44_100, 2_048);
        let input = lcg_stereo_noise(7_000);

        let stems = separate(&engine, &input, 44_100).expect("separation succeeds");

        assert_eq!(stems.sample_rate_hz, 44_100);
        assert_eq!(stems.vocal_mono.len(), 7_000);
        for (i, vocal) in stems.vocal_mono.iter().enumerate() {
            let mono = 0.5 * (input[2 * i] + input[2 * i + 1]);
            assert!((vocal - mono).abs() <= 1e-4, "frame {i}: {vocal} vs {mono}");
        }
        assert_accompaniment_is_input_minus_vocal(&input, &stems);
        assert!(stems.center_dominance_hop_frames.is_empty());
        assert_eq!(stems.hop_size, 512);
        assert_eq!(stems.algorithm_version, "identity-test");
    }

    #[test]
    fn crossfade_preserves_constant_signal_across_boundaries() {
        let segment_frames = 1_000;
        let engine = identity_engine(44_100, segment_frames);
        let frames = segment_frames * 7 / 2;
        let input = vec![0.25_f32; frames * 2];

        let stems = separate(&engine, &input, 44_100).expect("separation succeeds");

        assert_eq!(stems.vocal_mono.len(), frames);
        for (i, vocal) in stems.vocal_mono.iter().enumerate() {
            assert!((vocal - 0.25).abs() <= 1e-4, "frame {i}: {vocal}");
        }
    }

    #[test]
    fn crossfade_weights_of_adjacent_segments_sum_to_one() {
        let segment_frames = 1_000;
        let overlap_frames = 250;
        let stride = segment_frames - overlap_frames;
        let first = segment_weights(segment_frames, overlap_frames, false, true);
        let middle = segment_weights(segment_frames, overlap_frames, true, true);
        let last = segment_weights(segment_frames, overlap_frames, true, false);

        assert_eq!(first[0], 1.0, "signal start keeps full weight");
        assert_eq!(*last.last().unwrap(), 1.0, "signal end keeps full weight");
        for k in 0..overlap_frames {
            let first_middle = first[stride + k] + middle[k];
            let middle_last = middle[stride + k] + last[k];
            assert!(
                (first_middle - 1.0).abs() <= 1e-6,
                "offset {k}: {first_middle}"
            );
            assert!(
                (middle_last - 1.0).abs() <= 1e-6,
                "offset {k}: {middle_last}"
            );
        }
        assert!(middle[overlap_frames..stride].iter().all(|&w| w == 1.0));
    }

    #[test]
    fn segment_crossfade_wiring_blends_adjacent_segments() {
        // Silent input normalises with mean 0 and std 1, so the runner's
        // constants reach the output unscaled. 1_000-frame segments with 0.25
        // overlap start at 0, 750 and 1_500 and cover 2_500 frames exactly.
        let engine = SegmentEngine::new(IndexRunner::default(), 0.25, "index-test".to_string());
        let overlap_frames = 250;
        let input = vec![0.0_f32; 2_500 * 2];

        let stems = separate(&engine, &input, 44_100).expect("separation succeeds");
        let vocal = &stems.vocal_mono;

        assert_eq!(vocal.len(), 2_500);
        assert_eq!(vocal[0], 0.0, "track start is segment 0 alone");
        assert_eq!(vocal[2_499], 2.0, "track end is segment 2 alone");
        for (frame, expected) in [(749, 0.0), (1_000, 1.0), (1_499, 1.0), (1_750, 2.0)] {
            assert_eq!(vocal[frame], expected, "frame {frame} outside any overlap");
        }
        // Each overlap fades the earlier segment out and the later one in:
        // segment i contributes 1 - r and segment i + 1 contributes r, where
        // r = (k + 0.5) / overlap at offset k.
        for (overlap_start, earlier) in [(750, 0.0_f32), (1_500, 1.0)] {
            for k in 0..overlap_frames {
                let r = (k as f32 + 0.5) / overlap_frames as f32;
                let expected = earlier + r;
                let actual = vocal[overlap_start + k];
                assert!(
                    (actual - expected).abs() <= 1e-5,
                    "overlap at {overlap_start}, offset {k}: {actual} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn resampled_impulse_keeps_frame_position() {
        let engine = identity_engine(44_100, 4_096);
        let frames = 20_000;
        let impulse_frame = 5_000;
        let mut input = vec![0.0_f32; frames * 2];
        input[2 * impulse_frame] = 1.0;
        input[2 * impulse_frame + 1] = 1.0;

        let stems = separate(&engine, &input, 48_000).expect("separation succeeds");

        assert_eq!(stems.sample_rate_hz, 48_000);
        assert_eq!(stems.vocal_mono.len(), frames);
        let peak_frame = stems
            .vocal_mono
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(i, _)| i)
            .unwrap();
        assert_eq!(peak_frame, impulse_frame);
        assert_accompaniment_is_input_minus_vocal(&input, &stems);
    }

    #[test]
    fn input_shorter_than_one_segment_keeps_length() {
        let engine = identity_engine(44_100, 4_096);
        let input = lcg_stereo_noise(100);

        let stems = separate(&engine, &input, 44_100).expect("separation succeeds");

        assert_eq!(stems.vocal_mono.len(), 100);
        assert_eq!(stems.accompaniment_stereo.len(), 200);
        assert_accompaniment_is_input_minus_vocal(&input, &stems);
    }

    #[test]
    fn silent_input_yields_finite_zero_stems() {
        let engine = identity_engine(44_100, 1_000);
        let input = vec![0.0_f32; 2_500 * 2];

        let stems = separate(&engine, &input, 44_100).expect("separation succeeds");

        assert_eq!(stems.vocal_mono.len(), 2_500);
        assert!(stems.vocal_mono.iter().all(|v| v.is_finite() && *v == 0.0));
        assert!(
            stems
                .accompaniment_stereo
                .iter()
                .all(|v| v.is_finite() && *v == 0.0)
        );
    }

    #[test]
    fn cancel_between_segments_stops_after_second_call() {
        let calls = Arc::new(AtomicUsize::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let engine = SegmentEngine::new(
            CountingRunner {
                calls: Arc::clone(&calls),
                cancel_flag: Arc::clone(&cancel_flag),
            },
            0.25,
            "counting-test".to_string(),
        );
        let input = lcg_stereo_noise(5_000);

        let result = engine.separate_stereo(&input, 44_100, &cancel_flag, &mut |_| {});

        assert_eq!(result.unwrap_err(), SeparationError::Cancelled);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn progress_reaches_one_once() {
        let engine = identity_engine(44_100, 1_000);
        let input = lcg_stereo_noise(5_000);
        let cancel_flag = AtomicBool::new(false);
        let mut reports = Vec::new();

        engine
            .separate_stereo(&input, 44_100, &cancel_flag, &mut |p| reports.push(p))
            .expect("separation succeeds");

        assert!(!reports.is_empty());
        assert!(reports.windows(2).all(|w| w[0] <= w[1]), "{reports:?}");
        assert!(reports.iter().all(|p| (0.0..=1.0).contains(p)));
        assert_eq!(reports.iter().filter(|&&p| p == 1.0).count(), 1);
        assert_eq!(*reports.last().unwrap(), 1.0);
    }

    #[test]
    fn runner_error_propagates_as_backend_error() {
        let engine = SegmentEngine::new(FailingRunner, 0.25, "failing-test".to_string());
        let input = lcg_stereo_noise(2_000);

        let result = separate(&engine, &input, 44_100);

        assert!(matches!(result, Err(SeparationError::Backend(_))));
    }

    #[test]
    fn rate_outside_supported_range_is_invalid_input() {
        let engine = identity_engine(44_100, 1_000);
        let input = lcg_stereo_noise(100);

        // Zero first: before the bound it returned empty stems at once, so a
        // missing bound fails here before the costly rates are tried.
        for rate in [0, 1, 7_999, 384_001, 1_000_000_007] {
            let result = separate(&engine, &input, rate);
            assert!(
                matches!(result, Err(SeparationError::InvalidInput(ref msg)) if msg.contains(&rate.to_string())),
                "{rate} Hz: {result:?}"
            );
        }
        for rate in [
            *crate::SUPPORTED_SAMPLE_RATES_HZ.start(),
            *crate::SUPPORTED_SAMPLE_RATES_HZ.end(),
        ] {
            let stems = separate(&engine, &input, rate).expect("supported rate");
            assert_eq!(stems.vocal_mono.len(), 100, "{rate} Hz");
        }
        // Empty input has nothing to resample, so any rate yields empty stems.
        let stems = separate(&engine, &[], 0).expect("empty input");
        assert!(stems.vocal_mono.is_empty() && stems.accompaniment_stereo.is_empty());
    }

    #[test]
    fn odd_length_interleaved_is_invalid_input() {
        let engine = identity_engine(44_100, 1_000);

        let result = separate(&engine, &[0.0, 0.0, 0.0], 44_100);

        assert!(matches!(result, Err(SeparationError::InvalidInput(_))));
    }
}
