//! Lock-free CPAL audio engine managing playback, on-demand microphone capture,
//! live YIN pitch tracking, test tones, loopback calibration, and safe
//! device-loss handling (AUD-01..04, PRA-01..04).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use crossbeam_channel::{Receiver, Sender, unbounded};
use rtrb::{Consumer, Producer, RingBuffer};
use rusty_voice_pitch::{PitchEstimate, StreamingPitchTracker};
use rusty_voice_transport::{
    AudioSource, CalibrationResult, CalibrationSignal, DeviceRouteSignature, DeviceTimingModel,
    LatencyComponents, LoopRegion, PracticeMode, TransportEngine, estimate_loopback_offset,
    generate_calibration_signal,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::devices::{DeviceInventory, enumerate_devices, find_input_device, find_output_device};

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("no output audio device available")]
    NoOutputDevice,
    #[error("no input audio device available")]
    NoInputDevice,
    #[error("failed to configure audio stream: {0}")]
    StreamConfig(String),
    #[error("failed to start audio stream: {0}")]
    StreamBuild(String),
}

/// Current microphone permission / capture status (AUD-02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MicStatus {
    /// Not listening (default on launch and outside singing/setup modes).
    Inactive,
    /// Actively capturing microphone audio on the selected channel.
    Active {
        device_name: String,
        channel: u16,
        sample_rate_hz: u32,
    },
    /// Permission denied or input open failed; playback & library remain usable.
    Denied { reason: String },
}

/// Real-time telemetry snapshot polled by the desktop UI at ~60 fps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTelemetry {
    pub playing: bool,
    pub position_sec: f64,
    pub duration_sec: f64,
    pub generation_id: u64,
    pub count_in_active: bool,
    pub reference_tone_active: bool,
    pub semitone_shift: i8,
    pub mode: PracticeMode,
    pub guide_vocal_level: f32,
    pub master_volume: f32,
    pub mic_status: MicStatus,
    pub input_rms: f32,
    pub input_peak: f32,
    pub input_clipped: bool,
    pub latest_pitch: Option<PitchEstimate>,
    pub monitoring_enabled: bool,
    pub monitoring_gain: f32,
    pub output_device_name: String,
    pub output_sample_rate_hz: u32,
    pub output_likely_bluetooth: bool,
    pub underrun_count: u64,
    pub overrun_count: u64,
    pub route_signature: Option<DeviceRouteSignature>,
    pub calibrated: bool,
    pub measured_offset_ms: f64,
    pub manual_offset_ms: f64,
}

/// Live calibrated pitch observation pushed from the audio worker to the app.
#[derive(Debug, Clone, Copy)]
pub struct LivePitchPoint {
    pub generation_id: u64,
    pub song_sec: f64,
    pub duration_sec: f64,
    pub estimate: PitchEstimate,
    pub scorable: bool,
}

/// Events emitted asynchronously from the audio engine to the desktop UI.
#[derive(Debug, Clone)]
pub enum AudioEvent {
    PitchFrame(LivePitchPoint),
    LoopPassCompleted {
        completed_generation_id: u64,
        new_generation_id: u64,
    },
    CalibrationCompleted(CalibrationResult),
    /// Device unplugged or lost (AUD-04): playback and scoring paused, monitoring disabled.
    DeviceLost {
        reason: String,
    },
    Telemetry(Box<AudioTelemetry>),
}

/// Commands sent from UI to the audio worker thread.
pub enum AudioCommand {
    SelectOutputDevice {
        device_id: Option<String>,
    },
    SelectInputDevice {
        device_id: Option<String>,
        channel: u16,
    },
    StartMicCapture,
    StopMicCapture,
    LoadSource(AudioSource),
    Play,
    Pause,
    SeekSeconds(f64),
    RestartPhrase,
    SetLoopRegion(Option<LoopRegion>),
    SetMode(PracticeMode),
    SetGuideVocalLevel(f32),
    SetAuditionVocalOnly(bool),
    SetSemitoneShift(i8),
    SetMasterVolume(f32),
    SetCountIn(bool),
    TriggerReferenceTone {
        midi: f64,
        duration_sec: f64,
    },
    TriggerTestTone,
    SetMonitoring {
        enabled: bool,
        gain: f32,
    },
    ApplyCalibration {
        signature: DeviceRouteSignature,
        measured_offset_sec: f64,
        manual_offset_sec: f64,
    },
    SetManualOffsetMs(f64),
    StartLoopbackCalibration,
    /// Used by tests / hot-plug verification to simulate endpoint loss cleanly.
    SimulateDeviceLoss(String),
    Shutdown,
}

/// Handle to the background audio engine owned by the desktop app.
pub struct AudioEngine {
    cmd_tx: Sender<AudioCommand>,
    event_rx: Receiver<AudioEvent>,
    worker: Option<JoinHandle<()>>,
}

impl AudioEngine {
    /// Starts the audio worker thread without activating the microphone (AUD-02).
    #[must_use]
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = unbounded();
        let (event_tx, event_rx) = unbounded();
        let worker = thread::Builder::new()
            .name("rusty-voice-audio-worker".into())
            .spawn(move || run_audio_worker(cmd_rx, event_tx))
            .expect("failed to spawn audio worker thread");
        Self {
            cmd_tx,
            event_rx,
            worker: Some(worker),
        }
    }

    /// Enumerates currently connected audio inputs and outputs.
    #[must_use]
    pub fn list_devices(&self) -> DeviceInventory {
        enumerate_devices()
    }

    pub fn send(&self, cmd: AudioCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Drains all pending events non-blockingly for the UI frame loop.
    pub fn poll_events(&self) -> Vec<AudioEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(AudioCommand::Shutdown);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

struct SharedCallbackState {
    output_fault: AtomicBool,
    input_fault: AtomicBool,
    monitoring_enabled: AtomicBool,
    monitoring_gain_bits: AtomicU32,
    underrun_count: AtomicU64,
    overrun_count: AtomicU64,
}

impl SharedCallbackState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            output_fault: AtomicBool::new(false),
            input_fault: AtomicBool::new(false),
            // PRD Section 7.4: Default microphone monitoring strictly to off.
            monitoring_enabled: AtomicBool::new(false),
            monitoring_gain_bits: AtomicU32::new(0.5_f32.to_bits()),
            underrun_count: AtomicU64::new(0),
            overrun_count: AtomicU64::new(0),
        })
    }
}

struct ActiveOutput {
    _stream: Stream,
    producer: Producer<f32>,
    device_id: String,
    device_name: String,
    sample_rate_hz: u32,
    buffer_frames: u32,
    likely_bluetooth: bool,
}

struct ActiveInput {
    _stream: Stream,
    consumer: Consumer<f32>,
    device_id: String,
    device_name: String,
    channel: u16,
    sample_rate_hz: u32,
    buffer_frames: u32,
}

struct CalibrationSession {
    probe: CalibrationSignal,
    probe_pos: usize,
    captured_mono: Vec<f32>,
    target_capture_len: usize,
    capture_sr: u32,
}

fn rebuild_timing_model(
    out: &Option<ActiveOutput>,
    inp: &Option<ActiveInput>,
    transport: &TransportEngine,
    manual_sec: f64,
    selected_input_id: Option<&str>,
    selected_input_channel: u16,
) -> Option<DeviceTimingModel> {
    let o = out.as_ref()?;
    let (in_id, in_ch, in_sr, in_buf) = match inp {
        Some(i) => (
            i.device_id.clone(),
            i.channel,
            i.sample_rate_hz,
            i.buffer_frames,
        ),
        None => (
            selected_input_id.unwrap_or("default-in").to_string(),
            selected_input_channel,
            o.sample_rate_hz,
            256,
        ),
    };
    let sig = DeviceRouteSignature {
        input_device_id: in_id,
        input_channel: in_ch,
        output_device_id: o.device_id.clone(),
        input_sample_rate_hz: in_sr,
        output_sample_rate_hz: o.sample_rate_hz,
        input_buffer_frames: in_buf,
        output_buffer_frames: o.buffer_frames,
        route_description: if o.likely_bluetooth {
            "bluetooth".into()
        } else {
            "wired".into()
        },
    };
    let components = LatencyComponents {
        decoder_padding_sec: 0.0,
        separation_alignment_sec: 0.0,
        resampler_delay_sec: 0.0,
        analysis_window_center_sec: rusty_voice_pitch::YinConfig::for_sample_rate(in_sr)
            .window_center_delay_sec(),
        pitch_shifter_delay_sec: transport.pitch_shifter_delay_sec(o.sample_rate_hz),
    };
    let mut model = DeviceTimingModel::new(sig, components);
    model.manual_offset_sec = manual_sec;
    Some(model)
}

fn run_audio_worker(cmd_rx: Receiver<AudioCommand>, event_tx: Sender<AudioEvent>) {
    let shared = SharedCallbackState::new();
    let mut transport = TransportEngine::new();

    let mut selected_output_id: Option<String> = None;
    let mut selected_input_id: Option<String> = None;
    let mut selected_input_channel: u16 = 0;

    // Separate preallocated ring buffer for optional opt-in monitoring (never active by default).
    let (mut mon_prod, mon_cons) = RingBuffer::<f32>::new(8192);
    let mut mon_cons_slot = Some(mon_cons);

    let mut active_output = open_output_stream(
        selected_output_id.as_deref(),
        Arc::clone(&shared),
        mon_cons_slot.take(),
    )
    .ok();
    let mut active_input: Option<ActiveInput> = None;
    let mut mic_status = MicStatus::Inactive;

    let mut tracker = StreamingPitchTracker::new(48_000);
    let mut manual_offset_sec: f64 = 0.0;
    let mut capture_total_frames: i64 = 0;
    let mut latest_pitch: Option<PitchEstimate> = None;
    let mut input_rms: f32 = 0.0;
    let mut input_peak: f32 = 0.0;
    let mut input_clipped = false;
    let mut calibration_session: Option<CalibrationSession> = None;

    let mut render_buf = vec![0.0_f32; 512 * 2];
    let mut capture_scratch = vec![0.0_f32; 2048];
    let mut tick_counter: u64 = 0;

    let mut timing_model = rebuild_timing_model(
        &active_output,
        &active_input,
        &transport,
        manual_offset_sec,
        selected_input_id.as_deref(),
        selected_input_channel,
    );

    loop {
        // 1. Handle commands non-blockingly.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                AudioCommand::Shutdown => {
                    shared.monitoring_enabled.store(false, Ordering::Release);
                    drop(active_input);
                    drop(active_output);
                    return;
                }
                AudioCommand::SelectOutputDevice { device_id } => {
                    selected_output_id = device_id;
                    // Safety: disable monitoring before switching output (AUD-04).
                    shared.monitoring_enabled.store(false, Ordering::Release);
                    transport.pause();
                    drop(active_output.take());
                    let (new_mon_prod, new_mon_cons) = RingBuffer::<f32>::new(8192);
                    mon_prod = new_mon_prod;
                    shared.output_fault.store(false, Ordering::Release);
                    active_output = open_output_stream(
                        selected_output_id.as_deref(),
                        Arc::clone(&shared),
                        Some(new_mon_cons),
                    )
                    .ok();
                    timing_model = rebuild_timing_model(
                        &active_output,
                        &active_input,
                        &transport,
                        manual_offset_sec,
                        selected_input_id.as_deref(),
                        selected_input_channel,
                    );
                }
                AudioCommand::SelectInputDevice { device_id, channel } => {
                    selected_input_id = device_id;
                    selected_input_channel = channel;
                    let was_active = active_input.is_some();
                    drop(active_input.take());
                    if was_active {
                        match open_input_stream(
                            selected_input_id.as_deref(),
                            selected_input_channel,
                            Arc::clone(&shared),
                        ) {
                            Ok(inp) => {
                                tracker = StreamingPitchTracker::new(inp.sample_rate_hz);
                                capture_total_frames = 0;
                                mic_status = MicStatus::Active {
                                    device_name: inp.device_name.clone(),
                                    channel: inp.channel,
                                    sample_rate_hz: inp.sample_rate_hz,
                                };
                                active_input = Some(inp);
                            }
                            Err(e) => {
                                mic_status = MicStatus::Denied {
                                    reason: format!(
                                        "{e}. Grant microphone permission in OS Privacy Settings and click Retry."
                                    ),
                                };
                            }
                        }
                    }
                    timing_model = rebuild_timing_model(
                        &active_output,
                        &active_input,
                        &transport,
                        manual_offset_sec,
                        selected_input_id.as_deref(),
                        selected_input_channel,
                    );
                }
                AudioCommand::StartMicCapture => {
                    if active_input.is_none() {
                        shared.input_fault.store(false, Ordering::Release);
                        match open_input_stream(
                            selected_input_id.as_deref(),
                            selected_input_channel,
                            Arc::clone(&shared),
                        ) {
                            Ok(inp) => {
                                tracker = StreamingPitchTracker::new(inp.sample_rate_hz);
                                capture_total_frames = 0;
                                mic_status = MicStatus::Active {
                                    device_name: inp.device_name.clone(),
                                    channel: inp.channel,
                                    sample_rate_hz: inp.sample_rate_hz,
                                };
                                active_input = Some(inp);
                                timing_model = rebuild_timing_model(
                                    &active_output,
                                    &active_input,
                                    &transport,
                                    manual_offset_sec,
                                    selected_input_id.as_deref(),
                                    selected_input_channel,
                                );
                                if let Some(m) = timing_model.as_mut() {
                                    m.set_anchor(capture_total_frames, transport.position_sec());
                                }
                            }
                            Err(e) => {
                                mic_status = MicStatus::Denied {
                                    reason: format!(
                                        "{e}. Library, playback, and melody review remain usable; check microphone permissions and retry."
                                    ),
                                };
                            }
                        }
                    }
                }
                AudioCommand::StopMicCapture => {
                    shared.monitoring_enabled.store(false, Ordering::Release);
                    drop(active_input.take());
                    mic_status = MicStatus::Inactive;
                    latest_pitch = None;
                    input_rms = 0.0;
                    input_peak = 0.0;
                    input_clipped = false;
                }
                AudioCommand::LoadSource(src) => {
                    transport.load_source(src);
                    tracker.reset(capture_total_frames);
                    if let Some(m) = timing_model.as_mut() {
                        m.set_anchor(capture_total_frames, 0.0);
                    }
                }
                AudioCommand::Play => {
                    let out_sr = active_output.as_ref().map_or(48_000, |o| o.sample_rate_hz);
                    transport.play(out_sr);
                    tracker.reset(capture_total_frames);
                    if let Some(m) = timing_model.as_mut() {
                        m.set_anchor(capture_total_frames, transport.position_sec());
                    }
                }
                AudioCommand::Pause => {
                    transport.pause();
                }
                AudioCommand::SeekSeconds(sec) => {
                    transport.seek_seconds(sec);
                    tracker.reset(capture_total_frames);
                    if let Some(m) = timing_model.as_mut() {
                        m.set_anchor(capture_total_frames, transport.position_sec());
                    }
                }
                AudioCommand::RestartPhrase => {
                    let out_sr = active_output.as_ref().map_or(48_000, |o| o.sample_rate_hz);
                    transport.restart_phrase(out_sr);
                    tracker.reset(capture_total_frames);
                    if let Some(m) = timing_model.as_mut() {
                        m.set_anchor(capture_total_frames, transport.position_sec());
                    }
                }
                AudioCommand::SetLoopRegion(region) => {
                    transport.set_loop_region(region);
                }
                AudioCommand::SetMode(mode) => {
                    transport.set_mode(mode);
                }
                AudioCommand::SetGuideVocalLevel(lvl) => {
                    transport.set_guide_vocal_level(lvl);
                }
                AudioCommand::SetAuditionVocalOnly(only) => {
                    transport.set_audition_vocal_only(only);
                }
                AudioCommand::SetSemitoneShift(s) => {
                    transport.set_semitone_shift(s);
                    if let (Some(m), Some(o)) = (timing_model.as_mut(), active_output.as_ref()) {
                        m.components.pitch_shifter_delay_sec =
                            transport.pitch_shifter_delay_sec(o.sample_rate_hz);
                    }
                }
                AudioCommand::SetMasterVolume(v) => {
                    transport.set_master_volume(v);
                }
                AudioCommand::SetCountIn(enabled) => {
                    transport.set_count_in_enabled(enabled);
                }
                AudioCommand::TriggerReferenceTone { midi, duration_sec } => {
                    let out_sr = active_output.as_ref().map_or(48_000, |o| o.sample_rate_hz);
                    transport.trigger_reference_tone(midi, duration_sec, out_sr);
                }
                AudioCommand::TriggerTestTone => {
                    let out_sr = active_output.as_ref().map_or(48_000, |o| o.sample_rate_hz);
                    // Safe low-volume A4 (MIDI 69, 440 Hz) test tone on selected output (AUD-01).
                    transport.trigger_reference_tone(69.0, 0.75, out_sr);
                }
                AudioCommand::SetMonitoring { enabled, gain } => {
                    let safe_enable = enabled && active_input.is_some() && active_output.is_some();
                    shared
                        .monitoring_gain_bits
                        .store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Release);
                    shared
                        .monitoring_enabled
                        .store(safe_enable, Ordering::Release);
                }
                AudioCommand::ApplyCalibration {
                    signature,
                    measured_offset_sec,
                    manual_offset_sec: manual_s,
                } => {
                    manual_offset_sec = manual_s;
                    if let Some(m) = timing_model.as_mut() {
                        m.apply_saved_calibration(&signature, measured_offset_sec, manual_s);
                    }
                }
                AudioCommand::SetManualOffsetMs(ms) => {
                    manual_offset_sec = ms / 1_000.0;
                    if let Some(m) = timing_model.as_mut() {
                        m.manual_offset_sec = manual_offset_sec;
                    }
                }
                AudioCommand::StartLoopbackCalibration => {
                    if let (Some(o), Some(i)) = (active_output.as_ref(), active_input.as_ref()) {
                        transport.pause();
                        shared.monitoring_enabled.store(false, Ordering::Release);
                        let probe = generate_calibration_signal(o.sample_rate_hz);
                        let target_len =
                            ((probe.samples.len() as f64 / f64::from(o.sample_rate_hz) + 0.30)
                                * f64::from(i.sample_rate_hz))
                            .round() as usize;
                        calibration_session = Some(CalibrationSession {
                            probe,
                            probe_pos: 0,
                            captured_mono: Vec::with_capacity(target_len),
                            target_capture_len: target_len,
                            capture_sr: i.sample_rate_hz,
                        });
                    }
                }
                AudioCommand::SimulateDeviceLoss(reason) => {
                    // AUD-04 safety protocol: pause playback & scoring, disable monitoring, stop capture.
                    transport.pause();
                    shared.monitoring_enabled.store(false, Ordering::Release);
                    drop(active_input.take());
                    mic_status = MicStatus::Inactive;
                    latest_pitch = None;
                    let _ = event_tx.send(AudioEvent::DeviceLost { reason });
                }
            }
        }

        // 2. Check for device faults raised by CPAL error callbacks (AUD-04).
        if shared.output_fault.swap(false, Ordering::AcqRel)
            || shared.input_fault.swap(false, Ordering::AcqRel)
        {
            transport.pause();
            shared.monitoring_enabled.store(false, Ordering::Release);
            drop(active_input.take());
            mic_status = MicStatus::Inactive;
            latest_pitch = None;
            let _ = event_tx.send(AudioEvent::DeviceLost {
                reason: "Audio endpoint disconnected or sample rate changed. Playback paused and monitoring disabled.".into(),
            });
        }

        // 3. Feed output playback ring buffer.
        if let Some(out) = active_output.as_mut() {
            let out_sr = out.sample_rate_hz;
            while out.producer.slots() >= render_buf.len() {
                if let Some(cal) = calibration_session.as_mut() {
                    render_buf.fill(0.0);
                    let frames = render_buf.len() / 2;
                    for f in 0..frames {
                        let s = if cal.probe_pos < cal.probe.samples.len() {
                            let val = cal.probe.samples[cal.probe_pos];
                            cal.probe_pos += 1;
                            val
                        } else {
                            0.0
                        };
                        render_buf[f * 2] = s;
                        render_buf[f * 2 + 1] = s;
                    }
                } else {
                    let prev_gen = transport.generation_id();
                    let meta = transport.render_block(&mut render_buf, out_sr);
                    if meta.looped_in_block {
                        tracker.reset(capture_total_frames);
                        if let Some(m) = timing_model.as_mut() {
                            m.set_anchor(capture_total_frames, transport.position_sec());
                        }
                        let _ = event_tx.send(AudioEvent::LoopPassCompleted {
                            completed_generation_id: prev_gen,
                            new_generation_id: meta.generation_id,
                        });
                    }
                    if transport.is_playing()
                        && !meta.count_in_active
                        && let Some(m) = timing_model.as_mut()
                    {
                        m.observe_clock_pair(capture_total_frames, meta.end_song_sec);
                    }
                }

                for &s in &render_buf {
                    let _ = out.producer.push(s);
                }
            }
        }

        // 4. Drain captured microphone samples, run low-latency YIN pitch tracking, and optional monitor pass.
        if let Some(inp) = active_input.as_mut() {
            let available = inp.consumer.slots().min(capture_scratch.len());
            if available > 0 {
                let mut read_count = 0usize;
                for slot in capture_scratch.iter_mut().take(available) {
                    if let Ok(s) = inp.consumer.pop() {
                        *slot = s;
                        read_count += 1;
                    } else {
                        break;
                    }
                }
                let slice = &capture_scratch[..read_count];
                capture_total_frames += read_count as i64;

                // Optional opt-in headphone monitor forwarding (off by default).
                if shared.monitoring_enabled.load(Ordering::Acquire) {
                    for &s in slice {
                        let _ = mon_prod.push(s);
                    }
                }

                // If automatic loopback calibration is running, record into bounded buffer.
                if let Some(cal) = calibration_session.as_mut() {
                    let remain = cal
                        .target_capture_len
                        .saturating_sub(cal.captured_mono.len());
                    let take = remain.min(slice.len());
                    cal.captured_mono.extend_from_slice(&slice[..take]);
                    if cal.captured_mono.len() >= cal.target_capture_len {
                        let res = estimate_loopback_offset(
                            &cal.probe,
                            &cal.captured_mono,
                            cal.capture_sr,
                        );
                        if res.accepted
                            && let Some(m) = timing_model.as_mut()
                        {
                            m.measured_offset_sec = res.measured_offset_sec;
                            m.calibrated = true;
                        }
                        let _ = event_tx.send(AudioEvent::CalibrationCompleted(res));
                        calibration_session = None;
                    }
                }

                // Update live meter & clipping indicator.
                let mut sum_sq = 0.0_f64;
                let mut peak = 0.0_f32;
                for &x in slice {
                    sum_sq += f64::from(x) * f64::from(x);
                    peak = peak.max(x.abs());
                }
                input_rms = (sum_sq / slice.len().max(1) as f64).sqrt() as f32;
                input_peak = peak;
                input_clipped = peak >= rusty_voice_pitch::CLIPPING_THRESHOLD;

                // Run YIN pitch tracker outside audio callback.
                let gen_id = transport.generation_id();
                let scorable = transport.is_playing()
                    && !transport.is_count_in_active()
                    && !transport.is_reference_tone_active()
                    && transport.mode() != PracticeMode::ListenOnly;
                let song_pos_fallback = transport.position_sec();

                tracker.push_samples(slice, |frame| {
                    latest_pitch = Some(frame.estimate);
                    let song_sec = timing_model.as_ref().map_or(song_pos_fallback, |m| {
                        m.capture_frame_to_song_sec(frame.center_frame)
                    });
                    let _ = event_tx.send(AudioEvent::PitchFrame(LivePitchPoint {
                        generation_id: gen_id,
                        song_sec,
                        duration_sec: 0.010,
                        estimate: frame.estimate,
                        scorable,
                    }));
                });
            }
        }

        // 5. Publish telemetry at ~60 Hz.
        tick_counter += 1;
        if tick_counter.is_multiple_of(3) {
            let (out_name, out_sr, out_bt) = match &active_output {
                Some(o) => (o.device_name.clone(), o.sample_rate_hz, o.likely_bluetooth),
                None => ("No Output Device".into(), 48_000, false),
            };
            let (sig, cal, meas_ms, man_ms) = match &timing_model {
                Some(m) => (
                    Some(m.signature.clone()),
                    m.calibrated,
                    m.measured_offset_sec * 1_000.0,
                    m.manual_offset_sec * 1_000.0,
                ),
                None => (None, false, 0.0, manual_offset_sec * 1_000.0),
            };
            let _ = event_tx.send(AudioEvent::Telemetry(Box::new(AudioTelemetry {
                playing: transport.is_playing(),
                position_sec: transport.position_sec(),
                duration_sec: transport.duration_sec(),
                generation_id: transport.generation_id(),
                count_in_active: transport.is_count_in_active(),
                reference_tone_active: transport.is_reference_tone_active(),
                semitone_shift: transport.semitone_shift(),
                mode: transport.mode(),
                guide_vocal_level: transport.guide_vocal_level(),
                master_volume: transport.master_volume(),
                mic_status: mic_status.clone(),
                input_rms,
                input_peak,
                input_clipped,
                latest_pitch,
                monitoring_enabled: shared.monitoring_enabled.load(Ordering::Acquire),
                monitoring_gain: f32::from_bits(
                    shared.monitoring_gain_bits.load(Ordering::Acquire),
                ),
                output_device_name: out_name,
                output_sample_rate_hz: out_sr,
                output_likely_bluetooth: out_bt,
                underrun_count: shared.underrun_count.load(Ordering::Relaxed),
                overrun_count: shared.overrun_count.load(Ordering::Relaxed),
                route_signature: sig,
                calibrated: cal,
                measured_offset_ms: meas_ms,
                manual_offset_ms: man_ms,
            })));
        }

        thread::sleep(Duration::from_millis(5));
    }
}

fn open_output_stream(
    device_id: Option<&str>,
    shared: Arc<SharedCallbackState>,
    mut monitor_cons: Option<Consumer<f32>>,
) -> Result<ActiveOutput, AudioError> {
    let device = find_output_device(device_id).ok_or(AudioError::NoOutputDevice)?;
    let device_name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Output".into());
    let default_cfg = device
        .default_output_config()
        .map_err(|e| AudioError::StreamConfig(e.to_string()))?;
    let sample_rate_hz = default_cfg.sample_rate();
    let channels = default_cfg.channels() as usize;
    let stream_cfg: StreamConfig = default_cfg.clone().into();
    let buffer_frames = match stream_cfg.buffer_size {
        cpal::BufferSize::Fixed(n) => n,
        cpal::BufferSize::Default => 256,
    };

    // ~180 ms stereo ring buffer preallocated outside callback.
    let cap = ((sample_rate_hz as usize / 5) * 2).max(8192);
    let (producer, mut consumer) = RingBuffer::<f32>::new(cap);

    let err_shared = Arc::clone(&shared);
    let err_fn = move |_err| {
        // Real-time safe: atomic flag only, no logging or locks.
        err_shared.output_fault.store(true, Ordering::Release);
        err_shared
            .monitoring_enabled
            .store(false, Ordering::Release);
    };

    let cb_shared = Arc::clone(&shared);
    let stream = match default_cfg.sample_format() {
        SampleFormat::F32 => device
            .build_output_stream(
                &stream_cfg,
                move |data: &mut [f32], _| {
                    fill_output_f32(data, channels, &mut consumer, &mut monitor_cons, &cb_shared);
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
        SampleFormat::I16 => device
            .build_output_stream(
                &stream_cfg,
                move |data: &mut [i16], _| {
                    fill_output_converted(
                        data,
                        channels,
                        &mut consumer,
                        &mut monitor_cons,
                        &cb_shared,
                        |s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16,
                    );
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
        SampleFormat::U16 => device
            .build_output_stream(
                &stream_cfg,
                move |data: &mut [u16], _| {
                    fill_output_converted(
                        data,
                        channels,
                        &mut consumer,
                        &mut monitor_cons,
                        &cb_shared,
                        |s| ((s.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16,
                    );
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
        other => {
            return Err(AudioError::StreamConfig(format!(
                "unsupported output sample format {other:?}"
            )));
        }
    };

    stream
        .play()
        .map_err(|e| AudioError::StreamBuild(e.to_string()))?;

    Ok(ActiveOutput {
        _stream: stream,
        producer,
        device_id: format!("out:{device_name}"),
        likely_bluetooth: crate::devices::is_likely_bluetooth_name(&device_name),
        device_name,
        sample_rate_hz,
        buffer_frames,
    })
}

/// Real-time audio output callback body: strictly lock-free and allocation-free.
fn fill_output_f32(
    data: &mut [f32],
    channels: usize,
    consumer: &mut Consumer<f32>,
    monitor_cons: &mut Option<Consumer<f32>>,
    shared: &SharedCallbackState,
) {
    let mon_on = shared.monitoring_enabled.load(Ordering::Acquire);
    let mon_gain = f32::from_bits(shared.monitoring_gain_bits.load(Ordering::Acquire));
    let mut underrun = false;

    for frame in data.chunks_exact_mut(channels.max(1)) {
        let (l, r) = match (consumer.pop(), consumer.pop()) {
            (Ok(l), Ok(r)) => (l, r),
            _ => {
                underrun = true;
                (0.0, 0.0)
            }
        };
        let mon = if mon_on {
            monitor_cons
                .as_mut()
                .and_then(|c| c.pop().ok())
                .unwrap_or(0.0)
                * mon_gain
        } else {
            if let Some(c) = monitor_cons.as_mut() {
                let _ = c.pop();
            }
            0.0
        };
        if channels == 1 {
            frame[0] = (0.5 * (l + r) + mon).clamp(-1.0, 1.0);
        } else {
            frame[0] = (l + mon).clamp(-1.0, 1.0);
            frame[1] = (r + mon).clamp(-1.0, 1.0);
            for extra in frame.iter_mut().skip(2) {
                *extra = 0.0;
            }
        }
    }
    if underrun {
        shared.underrun_count.fetch_add(1, Ordering::Relaxed);
    }
}

fn fill_output_converted<T, F>(
    data: &mut [T],
    channels: usize,
    consumer: &mut Consumer<f32>,
    monitor_cons: &mut Option<Consumer<f32>>,
    shared: &SharedCallbackState,
    convert: F,
) where
    F: Fn(f32) -> T,
    T: Copy,
{
    let mon_on = shared.monitoring_enabled.load(Ordering::Acquire);
    let mon_gain = f32::from_bits(shared.monitoring_gain_bits.load(Ordering::Acquire));
    let zero = convert(0.0);

    for frame in data.chunks_exact_mut(channels.max(1)) {
        let (l, r) = match (consumer.pop(), consumer.pop()) {
            (Ok(l), Ok(r)) => (l, r),
            _ => (0.0, 0.0),
        };
        let mon = if mon_on {
            monitor_cons
                .as_mut()
                .and_then(|c| c.pop().ok())
                .unwrap_or(0.0)
                * mon_gain
        } else {
            if let Some(c) = monitor_cons.as_mut() {
                let _ = c.pop();
            }
            0.0
        };
        if channels == 1 {
            frame[0] = convert(0.5 * (l + r) + mon);
        } else {
            frame[0] = convert(l + mon);
            frame[1] = convert(r + mon);
            for extra in frame.iter_mut().skip(2) {
                *extra = zero;
            }
        }
    }
}

fn open_input_stream(
    device_id: Option<&str>,
    channel: u16,
    shared: Arc<SharedCallbackState>,
) -> Result<ActiveInput, AudioError> {
    let device = find_input_device(device_id).ok_or(AudioError::NoInputDevice)?;
    let device_name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Input".into());
    let default_cfg = device
        .default_input_config()
        .map_err(|e| AudioError::StreamConfig(e.to_string()))?;
    let sample_rate_hz = default_cfg.sample_rate();
    let channels = default_cfg.channels().max(1);
    let chosen_ch = (channel as usize).min(channels as usize - 1);
    let stream_cfg: StreamConfig = default_cfg.clone().into();
    let buffer_frames = match stream_cfg.buffer_size {
        cpal::BufferSize::Fixed(n) => n,
        cpal::BufferSize::Default => 256,
    };

    // ~1 second bounded mono capture buffer in memory only (Section 8).
    let cap = (sample_rate_hz as usize).max(16_384);
    let (mut producer, consumer) = RingBuffer::<f32>::new(cap);

    let err_shared = Arc::clone(&shared);
    let err_fn = move |_err| {
        err_shared.input_fault.store(true, Ordering::Release);
        err_shared
            .monitoring_enabled
            .store(false, Ordering::Release);
    };

    let cb_shared = Arc::clone(&shared);
    let ch_count = channels as usize;
    let stream = match default_cfg.sample_format() {
        SampleFormat::F32 => device
            .build_input_stream(
                &stream_cfg,
                move |data: &[f32], _| {
                    let mut dropped = false;
                    for frame in data.chunks_exact(ch_count) {
                        if producer.push(frame[chosen_ch]).is_err() {
                            dropped = true;
                        }
                    }
                    if dropped {
                        cb_shared.overrun_count.fetch_add(1, Ordering::Relaxed);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
        SampleFormat::I16 => device
            .build_input_stream(
                &stream_cfg,
                move |data: &[i16], _| {
                    for frame in data.chunks_exact(ch_count) {
                        let s = f32::from(frame[chosen_ch]) / f32::from(i16::MAX);
                        let _ = producer.push(s);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
        SampleFormat::U16 => device
            .build_input_stream(
                &stream_cfg,
                move |data: &[u16], _| {
                    for frame in data.chunks_exact(ch_count) {
                        let s = (f32::from(frame[chosen_ch]) / f32::from(u16::MAX)) * 2.0 - 1.0;
                        let _ = producer.push(s);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
        other => {
            return Err(AudioError::StreamConfig(format!(
                "unsupported input sample format {other:?}"
            )));
        }
    };

    stream
        .play()
        .map_err(|e| AudioError::StreamBuild(e.to_string()))?;

    Ok(ActiveInput {
        _stream: stream,
        consumer,
        device_id: format!("in:{device_name}"),
        device_name,
        channel: chosen_ch as u16,
        sample_rate_hz,
        buffer_frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_callback_state_defaults_monitoring_off() {
        let state = SharedCallbackState::new();
        assert!(!state.monitoring_enabled.load(Ordering::Acquire));
    }

    #[test]
    fn simulated_device_loss_emits_event_pauses_and_disables_monitoring() {
        let engine = AudioEngine::spawn();
        let src = AudioSource::from_mono(48_000, &vec![0.1_f32; 48_000]);
        engine.send(AudioCommand::LoadSource(src));
        engine.send(AudioCommand::Play);
        engine.send(AudioCommand::SimulateDeviceLoss(
            "Headphones unplugged".into(),
        ));

        let mut got_loss = false;
        let mut paused_and_unmonitored = false;
        for _ in 0..40 {
            for ev in engine.poll_events() {
                match ev {
                    AudioEvent::DeviceLost { .. } => got_loss = true,
                    AudioEvent::Telemetry(t)
                        if got_loss
                            && !t.playing
                            && !t.monitoring_enabled
                            && t.mic_status == MicStatus::Inactive =>
                    {
                        paused_and_unmonitored = true;
                    }
                    _ => {}
                }
            }
            if got_loss && paused_and_unmonitored {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(got_loss, "expected DeviceLost event");
        assert!(
            paused_and_unmonitored,
            "expected playback paused, monitoring off, and mic inactive after device loss"
        );
    }
}
