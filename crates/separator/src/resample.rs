//! Offline, delay-compensated sample-rate conversion for the segment engine.
//!
//! Wraps `rubato`'s synchronous FFT resampler. Its startup delay
//! (`Resampler::output_delay`) is trimmed so that a sample at time `t` in the
//! input lands at time `t` in the output, giving zero net time offset.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler, WindowFunction};

/// Approximate number of input frames per FFT chunk.
const TARGET_CHUNK_FRAMES: usize = 1_024;

/// Resamples one channel from `from_hz` to `to_hz`, compensating the resampler
/// delay, and pads with silence or truncates to exactly `out_frames`.
///
/// Takes the channel by value so the caller's copy is freed once it has been
/// resampled. Equal rates skip resampling and reuse the samples unchanged,
/// without copying. Both rates must be non-zero.
pub(crate) fn resample_planar(
    input: Vec<f32>,
    from_hz: u32,
    to_hz: u32,
    out_frames: usize,
) -> Vec<f32> {
    let mut output = if from_hz == to_hz || input.is_empty() {
        input
    } else {
        let from = from_hz as usize;
        let to = to_hz as usize;
        let mut resampler = Fft::<f32>::new_custom(
            from,
            to,
            even_block_chunk_frames(from, to),
            1,
            1,
            WindowFunction::BlackmanHarris2,
            FixedSync::Input,
        )
        .expect("non-zero sample rates and chunk size are valid");
        let adapter = InterleavedSlice::new(&input, 1, input.len())
            .expect("a mono slice holds exactly its own length");
        // `process_all` resets the resampler and drops the first `output_delay()` frames.
        resampler
            .process_all(&adapter, input.len(), None)
            .expect("buffers are sized by the resampler")
            .take_data()
    };
    output.resize(out_frames, 0.0);
    output
}

/// Chooses a chunk size that makes the FFT block hold an even number of the
/// smallest rate-ratio blocks.
///
/// `rubato` reports its delay as `fft_size_out / 2` frames; with an odd block
/// count `fft_size_out` can be odd, leaving half a frame of uncompensated delay.
/// An even count makes the delay an exact whole number of frames at both rates.
fn even_block_chunk_frames(from_hz: usize, to_hz: usize) -> usize {
    let min_chunk_in = from_hz / gcd(from_hz, to_hz);
    let half_blocks = TARGET_CHUNK_FRAMES.div_ceil(2 * min_chunk_in).max(1);
    2 * half_blocks * min_chunk_in
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak_frame(samples: &[f32]) -> usize {
        samples
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(i, _)| i)
            .unwrap()
    }

    #[test]
    fn equal_rates_copy_and_fit_length() {
        let input = [0.1, -0.2, 0.3];

        assert_eq!(
            resample_planar(input.to_vec(), 44_100, 44_100, 3),
            input.to_vec()
        );
        assert_eq!(
            resample_planar(input.to_vec(), 44_100, 44_100, 5),
            vec![0.1, -0.2, 0.3, 0.0, 0.0]
        );
        assert_eq!(
            resample_planar(input.to_vec(), 44_100, 44_100, 2),
            vec![0.1, -0.2]
        );
    }

    #[test]
    fn impulse_on_shared_grid_point_keeps_time_position() {
        // Frame 4_800 at 48 kHz and frame 4_410 at 44.1 kHz are both exactly 0.1 s.
        for (from_hz, to_hz, from_frame, to_frame) in [
            (48_000, 44_100, 4_800, 4_410),
            (44_100, 48_000, 4_410, 4_800),
            (32_000, 44_100, 3_200, 4_410),
        ] {
            let mut input = vec![0.0_f32; from_frame * 4];
            input[from_frame] = 1.0;
            let out_frames = to_frame * 4;

            let output = resample_planar(input, from_hz, to_hz, out_frames);

            assert_eq!(output.len(), out_frames);
            assert_eq!(peak_frame(&output), to_frame, "{from_hz} Hz -> {to_hz} Hz");
        }
    }
}
