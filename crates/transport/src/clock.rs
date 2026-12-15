//! Device clock alignment, drift tracking, and calibration invalidation (AUD-03, Section 7).

use serde::{Deserialize, Serialize};

/// Identifies a specific audio device pair and stream configuration.
/// Any change invalidates a previously stored calibration (AUD-03).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceRouteSignature {
    pub input_device_id: String,
    pub input_channel: u16,
    pub output_device_id: String,
    pub input_sample_rate_hz: u32,
    pub output_sample_rate_hz: u32,
    pub input_buffer_frames: u32,
    pub output_buffer_frames: u32,
    pub route_description: String,
}

/// Explicit algorithmic latency components accounted for exactly once (Section 7.3).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct LatencyComponents {
    pub decoder_padding_sec: f64,
    pub separation_alignment_sec: f64,
    pub resampler_delay_sec: f64,
    pub analysis_window_center_sec: f64,
    pub pitch_shifter_delay_sec: f64,
}

impl LatencyComponents {
    /// Total fixed algorithmic latency in seconds.
    #[must_use]
    pub fn total_sec(&self) -> f64 {
        self.decoder_padding_sec
            + self.separation_alignment_sec
            + self.resampler_delay_sec
            + self.analysis_window_center_sec
            + self.pitch_shifter_delay_sec
    }
}

/// Maps captured microphone frames onto the authoritative output device presentation
/// timeline while tracking independent clock drift and residual offsets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceTimingModel {
    pub signature: DeviceRouteSignature,
    /// Measured loopback residual offset in seconds (positive means capture arrives later).
    pub measured_offset_sec: f64,
    /// Independent manual user residual adjustment in seconds (Section 7.3).
    pub manual_offset_sec: f64,
    /// Estimated drift factor `actual_capture_rate / nominal_capture_rate` (1.0 = no drift).
    pub capture_drift_ratio: f64,
    /// Known algorithmic delays accounted for once.
    pub components: LatencyComponents,
    /// Anchor pair `(capture_frame, song_timeline_sec)` established at transport start/seek.
    anchor_capture_frame: i64,
    anchor_song_sec: f64,
    /// Whether this model has a valid calibration for its current signature.
    pub calibrated: bool,
}

impl DeviceTimingModel {
    /// Creates an uncalibrated timing model for a device signature.
    #[must_use]
    pub fn new(signature: DeviceRouteSignature, components: LatencyComponents) -> Self {
        Self {
            signature,
            measured_offset_sec: 0.0,
            manual_offset_sec: 0.0,
            capture_drift_ratio: 1.0,
            components,
            anchor_capture_frame: 0,
            anchor_song_sec: 0.0,
            calibrated: false,
        }
    }

    /// Applies a stored calibration if and only if the route signature matches (AUD-03).
    /// Returns `true` if accepted, `false` if invalidated by a route or sample-rate change.
    pub fn apply_saved_calibration(
        &mut self,
        saved_signature: &DeviceRouteSignature,
        measured_offset_sec: f64,
        manual_offset_sec: f64,
    ) -> bool {
        if &self.signature != saved_signature {
            self.calibrated = false;
            return false;
        }
        self.measured_offset_sec = measured_offset_sec;
        self.manual_offset_sec = manual_offset_sec;
        self.calibrated = true;
        true
    }

    /// Resets the capture-to-song timeline anchor on play, seek, or loop wrap.
    pub fn set_anchor(&mut self, capture_frame: i64, song_sec: f64) {
        self.anchor_capture_frame = capture_frame;
        self.anchor_song_sec = song_sec;
    }

    /// Updates the independent device clock drift estimate from an observed
    /// `(capture_frame, presentation_song_sec)` pair using gentle smoothing so
    /// 10-minute sessions stay locked within tight synchronisation bounds.
    pub fn observe_clock_pair(&mut self, capture_frame: i64, presentation_song_sec: f64) {
        let elapsed_capture_frames = capture_frame - self.anchor_capture_frame;
        let elapsed_song_sec = presentation_song_sec - self.anchor_song_sec;
        if elapsed_capture_frames <= i64::from(self.signature.input_sample_rate_hz) / 2
            || elapsed_song_sec <= 0.5
        {
            return;
        }
        let nominal_capture_sec =
            elapsed_capture_frames as f64 / f64::from(self.signature.input_sample_rate_hz);
        let observed_ratio = (nominal_capture_sec / elapsed_song_sec).clamp(0.995, 1.005);
        // Smooth drift estimate (alpha = 0.25) to reject callback jitter.
        self.capture_drift_ratio = 0.75 * self.capture_drift_ratio + 0.25 * observed_ratio;
    }

    /// Maps a captured audio sample frame (e.g. window centre) to the calibrated
    /// song timeline position in seconds.
    #[must_use]
    pub fn capture_frame_to_song_sec(&self, capture_frame: i64) -> f64 {
        let delta_frames = (capture_frame - self.anchor_capture_frame) as f64;
        let nominal_elapsed_sec = delta_frames / f64::from(self.signature.input_sample_rate_hz);
        let drift_corrected_sec = nominal_elapsed_sec / self.capture_drift_ratio;
        let total_offset =
            self.measured_offset_sec + self.manual_offset_sec + self.components.total_sec();
        self.anchor_song_sec + drift_corrected_sec - total_offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_sig(in_sr: u32, out_sr: u32) -> DeviceRouteSignature {
        DeviceRouteSignature {
            input_device_id: "usb-mic".into(),
            input_channel: 0,
            output_device_id: "wired-hp".into(),
            input_sample_rate_hz: in_sr,
            output_sample_rate_hz: out_sr,
            input_buffer_frames: 256,
            output_buffer_frames: 256,
            route_description: "wired".into(),
        }
    }

    #[test]
    fn route_or_sample_rate_change_invalidates_saved_calibration() {
        let sig_48 = sample_sig(48_000, 48_000);
        let sig_44 = sample_sig(44_100, 48_000);
        let mut model = DeviceTimingModel::new(sig_44, LatencyComponents::default());
        assert!(!model.apply_saved_calibration(&sig_48, 0.042, 0.0));
        assert!(!model.calibrated);
    }

    #[test]
    fn drift_tracking_keeps_ten_minute_session_within_bounds() {
        let sig = sample_sig(48_000, 44_100);
        let mut model = DeviceTimingModel::new(sig.clone(), LatencyComponents::default());
        assert!(model.apply_saved_calibration(&sig, 0.035, 0.0));
        model.set_anchor(0, 0.0);

        // Simulate +100 ppm clock drift on capture device across 600 seconds (10 minutes).
        let true_drift = 1.0001;
        for sec in (2..=600).step_by(2) {
            let cap_frame = (sec as f64 * 48_000.0 * true_drift).round() as i64;
            model.observe_clock_pair(cap_frame, sec as f64);
        }

        // At t = 600s with 35ms loopback delay, the sound emitted at song t = 600.0s
        // arrives at capture frame corresponding to (600.0 + 0.035) * true_drift.
        let arrived_frame = ((600.0 + 0.035) * 48_000.0 * true_drift).round() as i64;
        let mapped_sec = model.capture_frame_to_song_sec(arrived_frame);
        let err_ms = (mapped_sec - 600.0).abs() * 1_000.0;
        assert!(
            err_ms < 5.0,
            "expected < 5ms error after 10 minutes with drift, got {err_ms:.2} ms"
        );
    }
}
