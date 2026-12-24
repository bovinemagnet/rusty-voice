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
    /// Buffer size asked of each stream, or `None` when the host chose one without saying
    /// which. Saved calibrations are found by a hash of this struct's JSON.
    pub input_buffer_frames: Option<u32>,
    pub output_buffer_frames: Option<u32>,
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

    /// Delays that elapse in real (device) time: analysis window centre and pitch shifter.
    #[must_use]
    pub fn real_time_sec(&self) -> f64 {
        self.analysis_window_center_sec + self.pitch_shifter_delay_sec
    }

    /// Offsets measured on the song timeline: decoder padding, separation and resampler.
    #[must_use]
    pub fn song_time_sec(&self) -> f64 {
        self.decoder_padding_sec + self.separation_alignment_sec + self.resampler_delay_sec
    }
}

const fn unit_playback_speed() -> f64 {
    1.0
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
    /// Song seconds presented per real second (1.0 = original tempo).
    #[serde(default = "unit_playback_speed")]
    playback_speed: f64,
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
            playback_speed: 1.0,
        }
    }

    /// Song seconds presented per real second.
    #[must_use]
    pub const fn playback_speed(&self) -> f64 {
        self.playback_speed
    }

    /// Sets the playback speed used to map real capture time onto the song timeline.
    /// Non-finite values are ignored; others are clamped to the transport's speed range.
    pub fn set_playback_speed(&mut self, speed: f64) {
        if speed.is_finite() {
            self.playback_speed = speed.clamp(crate::MIN_PLAYBACK_SPEED, crate::MAX_PLAYBACK_SPEED);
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
        let elapsed_real_sec = elapsed_song_sec / self.playback_speed;
        let observed_ratio = (nominal_capture_sec / elapsed_real_sec).clamp(0.995, 1.005);
        // Smooth drift estimate (alpha = 0.25) to reject callback jitter.
        self.capture_drift_ratio = 0.75 * self.capture_drift_ratio + 0.25 * observed_ratio;
    }

    /// Maps a captured audio sample frame (e.g. window centre) to the calibrated
    /// song timeline position in seconds. Real-time delays (loopback, manual, analysis,
    /// pitch shifter) are removed before scaling by playback speed; song-time offsets after.
    #[must_use]
    pub fn capture_frame_to_song_sec(&self, capture_frame: i64) -> f64 {
        let delta_frames = (capture_frame - self.anchor_capture_frame) as f64;
        let nominal_elapsed_sec = delta_frames / f64::from(self.signature.input_sample_rate_hz);
        let drift_corrected_sec = nominal_elapsed_sec / self.capture_drift_ratio;
        let real_offset_sec =
            self.measured_offset_sec + self.manual_offset_sec + self.components.real_time_sec();
        self.anchor_song_sec + self.playback_speed * (drift_corrected_sec - real_offset_sec)
            - self.components.song_time_sec()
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
            input_buffer_frames: Some(256),
            output_buffer_frames: Some(256),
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

    #[test]
    fn seventy_percent_speed_maps_ten_capture_seconds_to_seven_song_seconds() {
        let mut model =
            DeviceTimingModel::new(sample_sig(48_000, 48_000), LatencyComponents::default());
        assert!((model.playback_speed() - 1.0).abs() < f64::EPSILON);
        model.set_playback_speed(0.7);
        model.set_anchor(0, 20.0);

        let mapped = model.capture_frame_to_song_sec(10 * 48_000);
        assert!(
            (mapped - 27.0).abs() < 1e-9,
            "expected 27.0 s, got {mapped}"
        );
    }

    #[test]
    fn real_time_offsets_scale_with_speed_song_offsets_do_not() {
        let components = LatencyComponents {
            decoder_padding_sec: 0.03,
            separation_alignment_sec: 0.01,
            resampler_delay_sec: 0.01,
            analysis_window_center_sec: 0.06,
            pitch_shifter_delay_sec: 0.04,
        };
        assert!((components.real_time_sec() - 0.10).abs() < 1e-12);
        assert!((components.song_time_sec() - 0.05).abs() < 1e-12);

        let sig = sample_sig(48_000, 48_000);
        let mut model = DeviceTimingModel::new(sig.clone(), components);
        assert!(model.apply_saved_calibration(&sig, 0.02, 0.01));
        model.set_anchor(0, 0.0);

        // Full speed keeps the original single-domain mapping: 10 − (0.03 + 0.15).
        let full = model.capture_frame_to_song_sec(10 * 48_000);
        assert!((full - 9.82).abs() < 1e-9, "full speed: got {full}");

        // Half speed: 0.5 × (10 − 0.02 − 0.01 − 0.10) − 0.05.
        model.set_playback_speed(0.5);
        let half = model.capture_frame_to_song_sec(10 * 48_000);
        assert!((half - 4.885).abs() < 1e-9, "half speed: got {half}");
    }

    #[test]
    fn drift_estimate_is_unaffected_by_slow_playback() {
        let sig = sample_sig(48_000, 44_100);
        let mut model = DeviceTimingModel::new(sig.clone(), LatencyComponents::default());
        assert!(model.apply_saved_calibration(&sig, 0.035, 0.0));
        model.set_playback_speed(0.7);
        model.set_anchor(0, 0.0);

        // +100 ppm capture drift over 600 real seconds, which present 420 song seconds.
        let true_drift = 1.0001;
        for real_sec in (2..=600).step_by(2) {
            let cap_frame = (f64::from(real_sec) * 48_000.0 * true_drift).round() as i64;
            model.observe_clock_pair(cap_frame, 0.7 * f64::from(real_sec));
        }

        // Song 420.0 s is presented at real 600 s and captured 35 ms later.
        let arrived_frame = ((600.0 + 0.035) * 48_000.0 * true_drift).round() as i64;
        let mapped_sec = model.capture_frame_to_song_sec(arrived_frame);
        let err_ms = (mapped_sec - 420.0).abs() * 1_000.0;
        assert!(
            err_ms < 5.0,
            "expected < 5ms error after 10 slowed minutes, got {err_ms:.2} ms"
        );
    }

    #[test]
    fn timing_model_speed_is_clamped_and_ignores_non_finite_values() {
        let mut model =
            DeviceTimingModel::new(sample_sig(48_000, 48_000), LatencyComponents::default());
        model.set_playback_speed(0.1);
        assert!((model.playback_speed() - crate::MIN_PLAYBACK_SPEED).abs() < f64::EPSILON);
        model.set_playback_speed(f64::NAN);
        assert!((model.playback_speed() - crate::MIN_PLAYBACK_SPEED).abs() < f64::EPSILON);
        model.set_playback_speed(3.0);
        assert!((model.playback_speed() - crate::MAX_PLAYBACK_SPEED).abs() < f64::EPSILON);
    }
}
