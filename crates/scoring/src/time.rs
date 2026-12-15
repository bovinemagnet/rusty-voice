use serde::{Deserialize, Serialize};

/// Sample-accurate position with an explicit sample rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SamplePosition {
    /// Integer sample frame index relative to the start of the decoded stream.
    pub frame: i64,
    /// Sample rate in Hz associated with `frame`.
    pub sample_rate_hz: u32,
}

impl SamplePosition {
    /// Creates a new sample position with explicit sample rate in Hz.
    #[must_use]
    pub const fn new(frame: i64, sample_rate_hz: u32) -> Self {
        Self {
            frame,
            sample_rate_hz,
        }
    }

    /// Creates a sample position from seconds at the given sample rate.
    #[must_use]
    pub fn from_seconds(seconds: f64, sample_rate_hz: u32) -> Self {
        let frame = (seconds * f64::from(sample_rate_hz)).round() as i64;
        Self {
            frame,
            sample_rate_hz,
        }
    }

    /// Creates a sample position from milliseconds at the given sample rate.
    #[must_use]
    pub fn from_millis(ms: f64, sample_rate_hz: u32) -> Self {
        Self::from_seconds(ms / 1_000.0, sample_rate_hz)
    }

    /// Converts the sample frame to seconds.
    #[must_use]
    pub fn to_seconds(self) -> f64 {
        if self.sample_rate_hz == 0 {
            return 0.0;
        }
        self.frame as f64 / f64::from(self.sample_rate_hz)
    }

    /// Converts the sample frame to milliseconds.
    #[must_use]
    pub fn to_millis(self) -> f64 {
        self.to_seconds() * 1_000.0
    }

    /// Rescales the frame index to another sample rate without losing units.
    #[must_use]
    pub fn to_sample_rate(self, target_rate_hz: u32) -> Self {
        if self.sample_rate_hz == target_rate_hz || self.sample_rate_hz == 0 {
            return Self {
                frame: self.frame,
                sample_rate_hz: target_rate_hz,
            };
        }
        let rescaled = ((self.frame as f64) * f64::from(target_rate_hz)
            / f64::from(self.sample_rate_hz))
        .round() as i64;
        Self {
            frame: rescaled,
            sample_rate_hz: target_rate_hz,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_position_roundtrip_and_rescale() {
        let pos = SamplePosition::from_seconds(2.5, 44_100);
        assert_eq!(pos.frame, 110_250);
        assert!((pos.to_seconds() - 2.5).abs() < 1e-9);
        assert!((pos.to_millis() - 2_500.0).abs() < 1e-6);

        let pos_48k = pos.to_sample_rate(48_000);
        assert_eq!(pos_48k.sample_rate_hz, 48_000);
        assert_eq!(pos_48k.frame, 120_000);
    }
}
