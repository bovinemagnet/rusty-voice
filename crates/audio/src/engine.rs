//! Lock-free CPAL audio engine managing playback, on-demand microphone capture,
//! live YIN pitch tracking, presentation-clock timing, generation-tagged queue
//! flushing, mixed-rate monitoring, loopback calibration, and safe device-loss
//! handling (AUD-01..04, PRA-01..04, Plan 2).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig, SupportedBufferSize};
use crossbeam_channel::{Receiver, Sender, unbounded};
use rtrb::{Consumer, Producer, RingBuffer};
use rusty_voice_pitch::{PitchEstimate, StreamingPitchTracker};
use rusty_voice_transport::{
    AudioSource, CalibrationResult, CalibrationSignal, DeviceRouteSignature, DeviceTimingModel,
    LatencyComponents, LoopRegion, PracticeMode, TransportEngine, estimate_loopback_offset,
    generate_calibration_signal, resample_mono,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::devices::{DeviceInventory, enumerate_devices, find_input_device, find_output_device};
use crate::negotiation::{
    BufferSizeCapability, CandidateStreamRange, NegotiatedSampleFormat, PREFERRED_BUFFER_FRAMES,
    negotiate_input_config, negotiate_output_config,
};

/// Bitflags carried on each generation-tagged [`OutputFrame`].
pub const OUTPUT_FLAG_PLAYING: u8 = 1 << 0;
pub const OUTPUT_FLAG_COUNT_IN: u8 = 1 << 1;
pub const OUTPUT_FLAG_LOOP_END: u8 = 1 << 2;
pub const OUTPUT_FLAG_PROBE: u8 = 1 << 3;
pub const OUTPUT_FLAG_REACHED_END: u8 = 1 << 4;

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
    /// A reference tone or a take is playing, so the microphone may be hearing it.
    pub reference_tone_active: bool,
    /// A recorded take is playing (Plan 14).
    #[serde(default)]
    pub take_playing: bool,
    pub semitone_shift: i8,
    /// Song seconds presented per real second (1.0 = original tempo).
    pub playback_speed: f64,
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
    /// Real (capture) time covered by this frame, for real-time exercises.
    pub duration_sec: f64,
    /// Song time covered by this frame (`duration_sec × playback speed`), for scoring.
    pub song_duration_sec: f64,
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
    /// Microphone samples of an active pass, sent only while takes are recorded (Plan 14).
    /// `start_frame` counts capture frames, so a receiver can tell when samples are missing.
    TakeAudio {
        generation_id: u64,
        sample_rate_hz: u32,
        start_frame: i64,
        samples: Vec<f32>,
    },
    /// Device unplugged or lost (AUD-04): playback and scoring paused, monitoring disabled.
    DeviceLost {
        reason: String,
    },
    /// Buffer overrun or stream discontinuity paused scoring and disabled monitoring (Plan 2).
    StreamDiscontinuity {
        reason: String,
        generation_id: u64,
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
    /// Pitch-preserving playback speed; a change starts a new generation like a seek.
    SetPlaybackSpeed(f64),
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
    /// Send the microphone samples of each scored pass to the app (off by default, Plan 14).
    SetTakeRecording(bool),
    /// Play a mono recording until it ends or another sound starts (Plan 14).
    PlayTake {
        sample_rate_hz: u32,
        samples: Arc<[f32]>,
    },
    StopTake,
    StartLoopbackCalibration,
    /// Used by tests / hot-plug verification to simulate endpoint loss cleanly.
    SimulateDeviceLoss(String),
    Shutdown,
}

/// Generation-tagged stereo playback frame transferred lock-free to the output callback.
#[derive(Debug, Clone, Copy, Default)]
pub struct OutputFrame {
    pub left: f32,
    pub right: f32,
    pub generation_id: u64,
    pub song_sec: f64,
    pub flags: u8,
}

/// Bounded presentation metadata emitted by the output callback after consuming frames.
#[derive(Debug, Clone, Copy, Default)]
pub struct OutputPresentationEvent {
    pub generation_id: u64,
    pub song_sec: f64,
    pub presented_output_frames: u64,
    pub block_frames: u32,
    pub callback_ns: Option<i64>,
    pub playback_ns: Option<i64>,
    pub flags: u8,
    pub discarded_stale_frames: u32,
    pub underrun: bool,
}

/// Generation- and frame-tagged microphone sample transferred lock-free from the input callback.
#[derive(Debug, Clone, Copy, Default)]
pub struct CapturedSample {
    pub sample: f32,
    pub generation_id: u64,
    pub capture_frame: i64,
    pub capture_ns: Option<i64>,
}

/// Generation-tagged opt-in monitor sample transferred lock-free to the output callback.
#[derive(Debug, Clone, Copy, Default)]
pub struct MonitorSample {
    pub sample: f32,
    pub generation_id: u64,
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

/// Lock-free atomic control state shared between the audio worker and real-time callbacks.
pub struct SharedCallbackState {
    /// Single monotonic host clock origin shared by both input and output callbacks
    /// so cross-stream presentation and capture timestamps always share one clock.
    host_origin: Instant,
    pub output_fault: AtomicBool,
    pub input_fault: AtomicBool,
    pub monitoring_enabled: AtomicBool,
    pub monitoring_gain_bits: AtomicU32,
    pub underrun_count: AtomicU64,
    pub overrun_count: AtomicU64,
    /// Minimum generation ID allowed to play; callbacks immediately discard older queued frames.
    pub flush_below_generation: AtomicU64,
    /// Latest generation ID presented by the output callback (or forced on discontinuity).
    pub presented_generation_id: AtomicU64,
    /// Total frames actually consumed by the output callback.
    pub output_consumed_frames: AtomicU64,
    /// Total frames captured by the input callback.
    pub input_captured_frames: AtomicU64,
}

impl SharedCallbackState {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            host_origin: Instant::now(),
            output_fault: AtomicBool::new(false),
            input_fault: AtomicBool::new(false),
            // PRD Section 7.4: Default microphone monitoring strictly to off.
            monitoring_enabled: AtomicBool::new(false),
            monitoring_gain_bits: AtomicU32::new(0.5_f32.to_bits()),
            underrun_count: AtomicU64::new(0),
            overrun_count: AtomicU64::new(0),
            flush_below_generation: AtomicU64::new(1),
            presented_generation_id: AtomicU64::new(1),
            output_consumed_frames: AtomicU64::new(0),
            input_captured_frames: AtomicU64::new(0),
        })
    }

    /// Monotonic nanoseconds elapsed since this engine's shared host clock origin.
    #[inline]
    #[must_use]
    pub fn host_now_ns(&self) -> i64 {
        self.host_origin.elapsed().as_nanos().min(i64::MAX as u128) as i64
    }

    /// Signals a discontinuous generation boundary (seek, pause, load, reconnect)
    /// so output, monitor, and input callbacks discard stale data lock-free.
    pub fn set_discontinuity_generation(&self, new_gen: u64) {
        self.flush_below_generation
            .store(new_gen, Ordering::Release);
        self.presented_generation_id
            .store(new_gen, Ordering::Release);
    }
}

/// Computes output presentation time on the shared host clock by adding the
/// intra-stream DAC lead (`playback - callback`) to `host_now_ns`.
#[inline]
#[must_use]
pub fn host_playback_ns(host_now_ns: i64, dac_lead_ns: Option<i64>) -> i64 {
    host_now_ns.saturating_add(dac_lead_ns.unwrap_or(0).clamp(0, 2_000_000_000))
}

/// Computes input ADC capture time on the shared host clock by subtracting the
/// intra-stream ADC lag (`callback - capture`) from `host_now_ns`.
#[inline]
#[must_use]
pub fn host_capture_ns(host_now_ns: i64, adc_lag_ns: Option<i64>) -> i64 {
    host_now_ns.saturating_sub(adc_lag_ns.unwrap_or(0).clamp(0, 2_000_000_000))
}

/// Opened output stream handle independent of CPAL so tests can inject fake streams.
pub struct ActiveOutputStream<H> {
    pub _handle: H,
    pub producer: Producer<OutputFrame>,
    pub presentation_cons: Consumer<OutputPresentationEvent>,
    pub device_id: String,
    pub device_name: String,
    pub sample_rate_hz: u32,
    /// `None` when the host chose the size without saying which.
    pub buffer_frames: Option<u32>,
    pub likely_bluetooth: bool,
}

/// Opened input stream handle independent of CPAL so tests can inject fake streams.
pub struct ActiveInputStream<H> {
    pub _handle: H,
    pub consumer: Consumer<CapturedSample>,
    pub device_id: String,
    pub device_name: String,
    pub channel: u16,
    pub sample_rate_hz: u32,
    /// `None` when the host chose the size without saying which.
    pub buffer_frames: Option<u32>,
}

/// Backend abstraction allowing [`AudioWorkerCore`] to run identically against
/// CPAL hardware streams or deterministic fake adapters in CI (Plan 1 & 2).
pub trait AudioBackend {
    type OutputHandle;
    type InputHandle;

    fn open_output(
        &mut self,
        device_id: Option<&str>,
        shared: Arc<SharedCallbackState>,
        monitor_cons: Option<Consumer<MonitorSample>>,
    ) -> Result<ActiveOutputStream<Self::OutputHandle>, AudioError>;

    fn open_input(
        &mut self,
        device_id: Option<&str>,
        channel: u16,
        preferred_rate_hz: u32,
        shared: Arc<SharedCallbackState>,
    ) -> Result<ActiveInputStream<Self::InputHandle>, AudioError>;
}

struct CalibrationSession {
    probe: CalibrationSignal,
    probe_pos: usize,
    probe_generation_id: u64,
    /// Capture frame index at the moment the output callback first presented the probe.
    probe_presented_capture_frame: Option<i64>,
    captured_mono: Vec<f32>,
    target_capture_len: usize,
    capture_sr: u32,
}

/// A loop pass that was heard to its end, while its last singing is still on its way. Until
/// that has arrived, the timing model stays on the timeline of this pass (Plan 50).
struct PendingLoopCompletion {
    completed_generation_id: u64,
    new_generation_id: u64,
    /// What is sung from here on belongs to the next pass.
    end_song_sec: f64,
    /// Capture frame and song time to anchor the next pass with, once it is heard.
    next_anchor: Option<(i64, f64)>,
    /// Recorded audio of the next pass, sent after this one is reported.
    next_take: Vec<AudioEvent>,
}

/// A song that was rendered to its end, but not yet heard and sung to its end (Plan 51).
#[derive(Default)]
struct SongEnd {
    heard: bool,
    /// Output frames heard since the end.
    frames_since: u64,
}

/// How long to wait for the last singing of a song when the microphone delivers nothing.
/// More than the largest offset that can be measured and set.
const MAX_WAIT_FOR_SINGING_SEC: f64 = 1.0;

fn rebuild_timing_model<O, I>(
    out: &Option<ActiveOutputStream<O>>,
    inp: &Option<ActiveInputStream<I>>,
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
            o.buffer_frames,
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
        decoder_padding_sec: transport.decoder_padding_sec(),
        separation_alignment_sec: 0.0,
        resampler_delay_sec: transport.resampler_delay_sec(o.sample_rate_hz),
        analysis_window_center_sec: rusty_voice_pitch::YinConfig::for_sample_rate(in_sr)
            .window_center_delay_sec(),
        pitch_shifter_delay_sec: transport.pitch_shifter_delay_sec(o.sample_rate_hz),
    };
    let mut model = DeviceTimingModel::new(sig, components);
    model.manual_offset_sec = manual_sec;
    model.set_playback_speed(transport.playback_speed());
    Some(model)
}

/// Deterministic core of the audio worker thread, driving transport rendering,
/// presentation-clock synchronization, pitch tracking, mixed-rate monitoring,
/// loopback calibration, and discontinuity/device-loss safety.
pub struct AudioWorkerCore<B: AudioBackend> {
    backend: B,
    shared: Arc<SharedCallbackState>,
    transport: TransportEngine,

    selected_output_id: Option<String>,
    selected_input_id: Option<String>,
    selected_input_channel: u16,

    mon_prod: Producer<MonitorSample>,
    active_output: Option<ActiveOutputStream<B::OutputHandle>>,
    active_input: Option<ActiveInputStream<B::InputHandle>>,
    mic_status: MicStatus,

    tracker: StreamingPitchTracker,
    timing_model: Option<DeviceTimingModel>,
    manual_offset_sec: f64,

    /// Presentation state driven strictly by consumed output callback events.
    presented_position_sec: f64,
    /// Song time just after the last frame presented, where a stopped song goes on (Plan 27).
    presented_until_sec: f64,
    /// Where the song was last started, stopped or moved to.
    started_from_sec: f64,
    presented_generation_id: u64,
    anchored_generation_id: Option<u64>,
    last_capture_frame: i64,
    last_capture_ns: Option<i64>,
    last_overrun_count: u64,

    latest_pitch: Option<PitchEstimate>,
    input_rms: f32,
    input_peak: f32,
    input_clipped: bool,
    calibration_session: Option<CalibrationSession>,
    pending_loop_completion: Option<PendingLoopCompletion>,
    song_end: Option<SongEnd>,

    render_buf: Vec<f32>,
    capture_scratch: Vec<f32>,
    tick_counter: u64,
    record_takes: bool,
    event_backlog: usize,
    shutdown: bool,
}

/// Unread events above which take audio is dropped: about 20 s of events, or 4 MB of audio.
pub const MAX_TAKE_EVENT_BACKLOG: usize = 8_192;

impl<B: AudioBackend> AudioWorkerCore<B> {
    #[must_use]
    pub fn new(mut backend: B) -> Self {
        let shared = SharedCallbackState::new();
        let transport = TransportEngine::new();
        let (mon_prod, mon_cons) = RingBuffer::<MonitorSample>::new(16_384);
        let active_output = backend
            .open_output(None, Arc::clone(&shared), Some(mon_cons))
            .ok();
        let timing_model = rebuild_timing_model(
            &active_output,
            &None::<ActiveInputStream<B::InputHandle>>,
            &transport,
            0.0,
            None,
            0,
        );
        Self {
            backend,
            shared,
            transport,
            selected_output_id: None,
            selected_input_id: None,
            selected_input_channel: 0,
            mon_prod,
            active_output,
            active_input: None,
            mic_status: MicStatus::Inactive,
            tracker: StreamingPitchTracker::new(48_000),
            timing_model,
            manual_offset_sec: 0.0,
            presented_position_sec: 0.0,
            presented_until_sec: 0.0,
            started_from_sec: 0.0,
            presented_generation_id: 1,
            anchored_generation_id: None,
            last_capture_frame: 0,
            last_capture_ns: None,
            last_overrun_count: 0,
            latest_pitch: None,
            input_rms: 0.0,
            input_peak: 0.0,
            input_clipped: false,
            calibration_session: None,
            pending_loop_completion: None,
            song_end: None,
            render_buf: vec![0.0_f32; 512 * 2],
            capture_scratch: vec![0.0_f32; 2048],
            tick_counter: 0,
            record_takes: false,
            event_backlog: 0,
            shutdown: false,
        }
    }

    #[must_use]
    pub fn shared(&self) -> &Arc<SharedCallbackState> {
        &self.shared
    }

    #[must_use]
    pub fn timing_model(&self) -> Option<&DeviceTimingModel> {
        self.timing_model.as_ref()
    }

    /// Tells the worker how many events the app has not read yet. Above
    /// [`MAX_TAKE_EVENT_BACKLOG`] it stops sending take audio, so memory stays bounded
    /// while the window is not being drawn.
    pub const fn set_event_backlog(&mut self, events: usize) {
        self.event_backlog = events;
    }

    #[must_use]
    pub const fn is_shutdown(&self) -> bool {
        self.shutdown
    }

    /// Handles one [`AudioCommand`] immediately and emits any resulting events.
    pub fn handle_command(&mut self, cmd: AudioCommand, events: &mut Vec<AudioEvent>) {
        match cmd {
            AudioCommand::Shutdown => {
                self.shared
                    .monitoring_enabled
                    .store(false, Ordering::Release);
                drop(self.active_input.take());
                drop(self.active_output.take());
                self.shutdown = true;
            }
            AudioCommand::SelectOutputDevice { device_id } => {
                self.selected_output_id = device_id;
                // Safety: disable monitoring before switching output (AUD-04).
                // Reconnect NEVER automatically re-enables monitoring.
                self.shared
                    .monitoring_enabled
                    .store(false, Ordering::Release);
                self.stop_where_heard();
                drop(self.active_output.take());
                let (new_mon_prod, new_mon_cons) = RingBuffer::<MonitorSample>::new(16_384);
                self.mon_prod = new_mon_prod;
                self.shared.output_fault.store(false, Ordering::Release);
                self.active_output = self
                    .backend
                    .open_output(
                        self.selected_output_id.as_deref(),
                        Arc::clone(&self.shared),
                        Some(new_mon_cons),
                    )
                    .ok();
                self.rebuild_timing();
            }
            AudioCommand::SelectInputDevice { device_id, channel } => {
                self.selected_input_id = device_id;
                self.selected_input_channel = channel;
                // Safety: disable monitoring on input route change; never auto-enable.
                self.shared
                    .monitoring_enabled
                    .store(false, Ordering::Release);
                let was_active = self.active_input.is_some();
                drop(self.active_input.take());
                if was_active {
                    self.open_input_now();
                }
                self.rebuild_timing();
            }
            AudioCommand::StartMicCapture => {
                if self.active_input.is_none() {
                    self.shared.input_fault.store(false, Ordering::Release);
                    self.open_input_now();
                    self.rebuild_timing();
                }
            }
            AudioCommand::StopMicCapture => {
                self.shared
                    .monitoring_enabled
                    .store(false, Ordering::Release);
                drop(self.active_input.take());
                self.mic_status = MicStatus::Inactive;
                self.latest_pitch = None;
                self.input_rms = 0.0;
                self.input_peak = 0.0;
                self.input_clipped = false;
            }
            AudioCommand::LoadSource(src) => {
                self.transport.load_source(src);
                self.start_from_transport_position();
                self.rebuild_timing();
            }
            AudioCommand::Play => {
                let out_sr = self
                    .active_output
                    .as_ref()
                    .map_or(48_000, |o| o.sample_rate_hz);
                self.transport.play(out_sr);
                self.start_from_transport_position();
            }
            AudioCommand::Pause => {
                self.stop_where_heard();
            }
            AudioCommand::SeekSeconds(sec) => {
                self.transport.seek_seconds(sec);
                self.start_from_transport_position();
            }
            AudioCommand::RestartPhrase => {
                let out_sr = self
                    .active_output
                    .as_ref()
                    .map_or(48_000, |o| o.sample_rate_hz);
                self.transport.restart_phrase(out_sr);
                self.start_from_transport_position();
            }
            AudioCommand::SetLoopRegion(region) => {
                self.transport.set_loop_region(region);
            }
            AudioCommand::SetMode(mode) => {
                self.transport.set_mode(mode);
            }
            AudioCommand::SetGuideVocalLevel(lvl) => {
                self.transport.set_guide_vocal_level(lvl);
            }
            AudioCommand::SetAuditionVocalOnly(only) => {
                self.transport.set_audition_vocal_only(only);
            }
            AudioCommand::SetSemitoneShift(s) => {
                self.transport.set_semitone_shift(s);
                if let (Some(m), Some(o)) =
                    (self.timing_model.as_mut(), self.active_output.as_ref())
                {
                    m.components.pitch_shifter_delay_sec =
                        self.transport.pitch_shifter_delay_sec(o.sample_rate_hz);
                }
            }
            AudioCommand::SetPlaybackSpeed(speed) => {
                let generation_before = self.transport.generation_id();
                self.transport.set_playback_speed(speed);
                if self.transport.generation_id() != generation_before {
                    // Like a seek, but resume from what was presented rather than the
                    // render-ahead position, so the flushed queue does not skip audio.
                    if !self.transport.is_count_in_active() {
                        self.transport.seek_seconds(self.presented_position_sec);
                    }
                    self.start_from_transport_position();
                }
                if let Some(m) = self.timing_model.as_mut() {
                    m.set_playback_speed(self.transport.playback_speed());
                    if let Some(o) = self.active_output.as_ref() {
                        m.components.pitch_shifter_delay_sec =
                            self.transport.pitch_shifter_delay_sec(o.sample_rate_hz);
                    }
                }
            }
            AudioCommand::SetMasterVolume(v) => {
                self.transport.set_master_volume(v);
            }
            AudioCommand::SetCountIn(enabled) => {
                self.transport.set_count_in_enabled(enabled);
            }
            AudioCommand::TriggerReferenceTone { midi, duration_sec } => {
                let out_sr = self
                    .active_output
                    .as_ref()
                    .map_or(48_000, |o| o.sample_rate_hz);
                self.transport
                    .trigger_reference_tone(midi, duration_sec, out_sr);
            }
            AudioCommand::TriggerTestTone => {
                let out_sr = self
                    .active_output
                    .as_ref()
                    .map_or(48_000, |o| o.sample_rate_hz);
                self.transport.trigger_reference_tone(69.0, 0.75, out_sr);
            }
            AudioCommand::SetMonitoring { enabled, gain } => {
                let safe_enable =
                    enabled && self.active_input.is_some() && self.active_output.is_some();
                self.shared
                    .monitoring_gain_bits
                    .store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Release);
                self.shared
                    .monitoring_enabled
                    .store(safe_enable, Ordering::Release);
            }
            AudioCommand::ApplyCalibration {
                signature,
                measured_offset_sec,
                manual_offset_sec: manual_s,
            } => {
                self.manual_offset_sec = manual_s;
                if let Some(m) = self.timing_model.as_mut() {
                    m.apply_saved_calibration(&signature, measured_offset_sec, manual_s);
                }
            }
            AudioCommand::SetManualOffsetMs(ms) => {
                self.manual_offset_sec = ms / 1_000.0;
                if let Some(m) = self.timing_model.as_mut() {
                    m.manual_offset_sec = self.manual_offset_sec;
                }
            }
            AudioCommand::SetTakeRecording(on) => self.record_takes = on,
            AudioCommand::PlayTake {
                sample_rate_hz,
                samples,
            } => self.transport.play_take(sample_rate_hz, samples),
            AudioCommand::StopTake => self.transport.stop_take(),
            AudioCommand::StartLoopbackCalibration => {
                self.transport.stop_take();
                if let (Some(out_sr), Some(in_sr)) = (
                    self.active_output.as_ref().map(|o| o.sample_rate_hz),
                    self.active_input.as_ref().map(|i| i.sample_rate_hz),
                ) {
                    self.stop_where_heard();
                    self.shared
                        .monitoring_enabled
                        .store(false, Ordering::Release);
                    let probe_gen = self.transport.generation_id();
                    let probe = generate_calibration_signal(out_sr);
                    let target_len = ((probe.samples.len() as f64 / f64::from(out_sr) + 0.30)
                        * f64::from(in_sr))
                    .round() as usize;
                    self.calibration_session = Some(CalibrationSession {
                        probe,
                        probe_pos: 0,
                        probe_generation_id: probe_gen,
                        probe_presented_capture_frame: None,
                        captured_mono: Vec::with_capacity(target_len),
                        target_capture_len: target_len,
                        capture_sr: in_sr,
                    });
                }
            }
            AudioCommand::SimulateDeviceLoss(reason) => {
                self.handle_device_loss(reason, events);
            }
        }
    }

    /// Runs one deterministic poll/render/consume/track cycle (called in a loop
    /// by the production thread or stepped directly by fake-device tests).
    pub fn step(&mut self, events: &mut Vec<AudioEvent>, force_telemetry: bool) {
        // 1. Check for device faults raised by callback error handlers (AUD-04).
        if self.shared.output_fault.swap(false, Ordering::AcqRel)
            || self.shared.input_fault.swap(false, Ordering::AcqRel)
        {
            self.handle_device_loss(
                "Audio endpoint disconnected or sample rate changed. Playback paused and monitoring disabled.".into(),
                events,
            );
        }

        // 2. Check for input buffer overruns during active singing -> pause scoring & disable monitoring.
        let overruns = self.shared.overrun_count.load(Ordering::Relaxed);
        if overruns > self.last_overrun_count {
            self.last_overrun_count = overruns;
            if self.is_song_playing() && self.transport.mode() != PracticeMode::ListenOnly {
                let gen_id = self.presented_generation_id;
                self.stop_where_heard();
                self.shared
                    .monitoring_enabled
                    .store(false, Ordering::Release);
                events.push(AudioEvent::StreamDiscontinuity {
                    reason:
                        "Audio capture buffer overflowed; scoring paused and monitoring disabled."
                            .into(),
                    generation_id: gen_id,
                });
            }
        }

        // 3. Drain captured microphone samples FIRST so `last_capture_frame` and
        //    `last_capture_ns` reflect the latest callback timing before anchoring.
        self.drain_input_and_track(events);

        // 4. Consume output presentation events from the output callback to drive
        //    authoritative presentation timing, drift estimation, calibration probe
        //    alignment, and loop-end completion scheduling.
        self.process_presentation_events();
        self.end_song_without_singing();

        // 5. Render new output blocks into the bounded output ring buffer.
        self.fill_output_ring();

        // 6. Publish telemetry snapshot.
        self.tick_counter += 1;
        if force_telemetry || self.tick_counter.is_multiple_of(3) {
            events.push(AudioEvent::Telemetry(Box::new(self.snapshot_telemetry())));
        }
    }

    /// Whether the song is still heard, or sung to: the transport stops when it has rendered
    /// the end, up to a full queue before that is heard.
    fn is_song_playing(&self) -> bool {
        self.transport.is_playing() || self.song_end.is_some()
    }

    /// Ends a song that was heard to its end when no more singing can be expected.
    fn end_song_without_singing(&mut self) {
        let out_sr = self
            .active_output
            .as_ref()
            .map_or(48_000, |o| o.sample_rate_hz);
        let max_frames = MAX_WAIT_FOR_SINGING_SEC * f64::from(out_sr);
        self.song_end.take_if(|end| {
            end.heard && (self.active_input.is_none() || end.frames_since as f64 >= max_frames)
        });
    }

    /// Stops the song and moves it back to what was heard, as up to a full queue of it was
    /// rendered ahead and is now discarded (Plan 27).
    fn stop_where_heard(&mut self) {
        // The latest reports still count, and would be ignored after the flush.
        self.process_presentation_events();
        // A loop heard to its end goes on from its start. Rounding could leave the position
        // just short of the end, and play one more sample as a whole pass.
        if let Some(l) = self.transport.loop_region().filter(|l| l.enabled)
            && (self.presented_until_sec - l.end_sec()).abs() < 1e-5
        {
            self.presented_until_sec = l.start_sec();
        }
        // The pitch shifter holds back the last of what it was given, and forgets it here.
        let held_back_sec = self.active_output.as_ref().map_or(0.0, |o| {
            self.transport.pitch_shifter_delay_sec(o.sample_rate_hz)
        }) * self.transport.playback_speed();
        let mut heard_until_sec = self.presented_until_sec - held_back_sec;
        // Not before where it started, or stopping again and again would move it back. After
        // a loop has wrapped it may be, and `play` keeps it inside the loop.
        if self.presented_until_sec >= self.started_from_sec {
            heard_until_sec = heard_until_sec.max(self.started_from_sec);
        }
        self.transport.pause();
        self.transport.seek_seconds(heard_until_sec);
        self.start_from_transport_position();
    }

    /// Discards what was queued before the transport was started, stopped or moved.
    fn start_from_transport_position(&mut self) {
        self.presented_position_sec = self.transport.position_sec();
        self.presented_until_sec = self.presented_position_sec;
        self.started_from_sec = self.presented_position_sec;
        self.flush_for_discontinuity(self.transport.generation_id());
    }

    fn flush_for_discontinuity(&mut self, new_gen: u64) {
        self.presented_generation_id = new_gen;
        self.anchored_generation_id = None;
        self.pending_loop_completion = None;
        self.song_end = None;
        self.shared.set_discontinuity_generation(new_gen);
        // Drain any stale captured samples currently sitting in the input ring.
        if let Some(inp) = self.active_input.as_mut() {
            while let Ok(s) = inp.consumer.pop() {
                self.last_capture_frame = s.capture_frame;
                self.last_capture_ns = s.capture_ns;
                if s.generation_id >= new_gen {
                    break;
                }
            }
        }
        self.tracker.reset(self.last_capture_frame);
    }

    fn handle_device_loss(&mut self, reason: String, events: &mut Vec<AudioEvent>) {
        self.stop_where_heard();
        self.shared
            .monitoring_enabled
            .store(false, Ordering::Release);
        drop(self.active_input.take());
        self.mic_status = MicStatus::Inactive;
        self.latest_pitch = None;
        events.push(AudioEvent::DeviceLost { reason });
    }

    fn open_input_now(&mut self) {
        let pref_sr = self
            .active_output
            .as_ref()
            .map_or(48_000, |o| o.sample_rate_hz);
        match self.backend.open_input(
            self.selected_input_id.as_deref(),
            self.selected_input_channel,
            pref_sr,
            Arc::clone(&self.shared),
        ) {
            Ok(inp) => {
                self.tracker = StreamingPitchTracker::new(inp.sample_rate_hz);
                self.last_capture_frame = 0;
                self.last_capture_ns = None;
                self.mic_status = MicStatus::Active {
                    device_name: inp.device_name.clone(),
                    channel: inp.channel,
                    sample_rate_hz: inp.sample_rate_hz,
                };
                self.active_input = Some(inp);
                self.anchored_generation_id = None;
            }
            Err(e) => {
                self.mic_status = MicStatus::Denied {
                    reason: format!(
                        "{e}. Library, playback, and melody review remain usable; check microphone permissions and retry."
                    ),
                };
            }
        }
    }

    fn rebuild_timing(&mut self) {
        self.timing_model = rebuild_timing_model(
            &self.active_output,
            &self.active_input,
            &self.transport,
            self.manual_offset_sec,
            self.selected_input_id.as_deref(),
            self.selected_input_channel,
        );
        self.anchored_generation_id = None;
        // A new model cannot tell when the last singing of a finished pass arrives, and none
        // comes from a microphone that was replaced: do not wait for it.
        if let Some(pending) = self.pending_loop_completion.as_mut() {
            pending.end_song_sec = f64::NEG_INFINITY;
        }
        self.song_end.take_if(|end| end.heard);
    }

    fn process_presentation_events(&mut self) {
        let Some(out) = self.active_output.as_mut() else {
            return;
        };
        let in_sr = self
            .active_input
            .as_ref()
            .map_or(out.sample_rate_hz, |i| i.sample_rate_hz);
        let min_valid_gen = self.shared.flush_below_generation.load(Ordering::Acquire);

        while let Ok(ev) = out.presentation_cons.pop() {
            if ev.generation_id < min_valid_gen {
                continue;
            }

            // Record the exact capture frame when the calibration probe starts being presented.
            if (ev.flags & OUTPUT_FLAG_PROBE) != 0
                && let Some(cal) = self.calibration_session.as_mut()
                && cal.probe_generation_id == ev.generation_id
                && cal.probe_presented_capture_frame.is_none()
            {
                let pres_cap = estimate_capture_frame_at_presentation(
                    self.last_capture_frame,
                    self.last_capture_ns,
                    ev.playback_ns,
                    in_sr,
                );
                cal.probe_presented_capture_frame = Some(pres_cap);
            }

            if (ev.flags & OUTPUT_FLAG_PLAYING) != 0 {
                self.presented_position_sec = ev.song_sec;
                self.presented_until_sec = ev.song_sec;
                if (ev.flags & OUTPUT_FLAG_COUNT_IN) == 0 {
                    self.presented_until_sec +=
                        self.transport.playback_speed() / f64::from(out.sample_rate_hz.max(1));
                }
            }

            // Anchor & drift-track strictly on actually presented (non-count-in) frames!
            if (ev.flags & OUTPUT_FLAG_PLAYING) != 0
                && (ev.flags & OUTPUT_FLAG_COUNT_IN) == 0
                && let Some(m) = self.timing_model.as_mut()
            {
                let pres_cap = estimate_capture_frame_at_presentation(
                    self.last_capture_frame,
                    self.last_capture_ns,
                    ev.playback_ns,
                    in_sr,
                );
                if let Some(pending) = self.pending_loop_completion.as_mut() {
                    pending.next_anchor = Some((pres_cap, ev.song_sec));
                } else if self.anchored_generation_id != Some(ev.generation_id) {
                    m.set_anchor(pres_cap, ev.song_sec);
                    self.anchored_generation_id = Some(ev.generation_id);
                } else {
                    m.observe_clock_pair(pres_cap, ev.song_sec);
                }
            }

            // Follow the generation being heard, unless a finished pass still waits for its last
            // singing. It changes without a finished pass when the song was past the end of a
            // loop, and goes back to its start (Plan 28).
            if self.pending_loop_completion.is_none() {
                self.presented_generation_id = ev.generation_id;
            }

            if let Some(end) = self.song_end.as_mut() {
                if end.heard {
                    end.frames_since += u64::from(ev.block_frames);
                }
                end.heard |= (ev.flags & OUTPUT_FLAG_REACHED_END) != 0;
            }

            // Defer loop completion until the singing at the end of this loop has arrived.
            if (ev.flags & OUTPUT_FLAG_LOOP_END) != 0 && self.pending_loop_completion.is_none() {
                self.pending_loop_completion = Some(PendingLoopCompletion {
                    completed_generation_id: ev.generation_id,
                    new_generation_id: ev.generation_id.wrapping_add(1).max(1),
                    end_song_sec: self.presented_until_sec,
                    next_anchor: None,
                    next_take: Vec::new(),
                });
            }
        }
    }

    fn fill_output_ring(&mut self) {
        let Some(out) = self.active_output.as_mut() else {
            return;
        };
        let out_sr = out.sample_rate_hz;
        let block_frames = self.render_buf.len() / 2;

        while out.producer.slots() >= block_frames {
            if let Some(cal) = self.calibration_session.as_mut() {
                for _ in 0..block_frames {
                    let s = if cal.probe_pos < cal.probe.samples.len() {
                        let val = cal.probe.samples[cal.probe_pos];
                        cal.probe_pos += 1;
                        val
                    } else {
                        0.0
                    };
                    let _ = out.producer.push(OutputFrame {
                        left: s,
                        right: s,
                        generation_id: cal.probe_generation_id,
                        song_sec: 0.0,
                        flags: OUTPUT_FLAG_PROBE,
                    });
                }
            } else {
                let meta = self.transport.render_block(&mut self.render_buf, out_sr);
                // Not if it was started at its end, as then nothing of it is heard.
                if meta.reached_end && self.started_from_sec < self.transport.duration_sec() {
                    self.song_end = Some(SongEnd::default());
                }
                let playing_flag = if self.transport.is_playing() || meta.reached_end {
                    OUTPUT_FLAG_PLAYING
                } else {
                    0
                };
                let count_in_flag = if meta.count_in_active {
                    OUTPUT_FLAG_COUNT_IN
                } else {
                    0
                };
                let base_flags = playing_flag | count_in_flag;
                // Song seconds per output frame: varispeed advances the song by `speed`.
                let frame_dt = meta.playback_speed / f64::from(out_sr.max(1));

                for f in 0..block_frames {
                    let (frame_gen, frame_sec, extra_flag) = match meta.loop_split_frame {
                        Some(split) if f < split => {
                            let is_last_old = f + 1 == split;
                            let sec = meta.start_song_sec + f as f64 * frame_dt;
                            (
                                meta.start_generation_id,
                                sec,
                                if is_last_old { OUTPUT_FLAG_LOOP_END } else { 0 },
                            )
                        }
                        Some(split) => {
                            let after = f - split;
                            let sec = meta.end_song_sec
                                - (block_frames.saturating_sub(split + after) as f64) * frame_dt;
                            (meta.generation_id, sec.max(0.0), 0)
                        }
                        None => {
                            let sec = if meta.count_in_active {
                                meta.start_song_sec
                            } else {
                                meta.start_song_sec + f as f64 * frame_dt
                            };
                            let end_flag = if meta.reached_end && f + 1 == block_frames {
                                OUTPUT_FLAG_REACHED_END
                            } else {
                                0
                            };
                            (meta.generation_id, sec, end_flag)
                        }
                    };

                    let _ = out.producer.push(OutputFrame {
                        left: self.render_buf[f * 2],
                        right: self.render_buf[f * 2 + 1],
                        generation_id: frame_gen,
                        song_sec: frame_sec,
                        flags: base_flags | extra_flag,
                    });
                }
            }
        }
    }

    fn drain_input_and_track(&mut self, events: &mut Vec<AudioEvent>) {
        let Some(in_sr) = self.active_input.as_ref().map(|i| i.sample_rate_hz) else {
            return;
        };
        let out_sr = self
            .active_output
            .as_ref()
            .map_or(in_sr, |o| o.sample_rate_hz);
        let min_valid_gen = self.shared.flush_below_generation.load(Ordering::Acquire);

        // A sample's generation tells what was heard when it was captured, not which pass it
        // was sung to, so here it only marks what is older than the last flush (Plan 50).
        let mut read_count = 0usize;
        let mut slice_start_frame = 0_i64;
        if let Some(inp) = self.active_input.as_mut() {
            while read_count < self.capture_scratch.len()
                && let Ok(cs) = inp.consumer.pop()
            {
                self.last_capture_frame = cs.capture_frame;
                self.last_capture_ns = cs.capture_ns;
                if cs.generation_id < min_valid_gen {
                    continue;
                }
                if read_count == 0 {
                    slice_start_frame = cs.capture_frame;
                }
                self.capture_scratch[read_count] = cs.sample;
                read_count += 1;
            }
        }
        if read_count > 0 {
            self.process_captured_run(read_count, slice_start_frame, in_sr, out_sr, events);
        }
    }

    fn process_captured_run(
        &mut self,
        read_count: usize,
        slice_start_frame: i64,
        in_sr: u32,
        out_sr: u32,
        events: &mut Vec<AudioEvent>,
    ) {
        let slice = &self.capture_scratch[..read_count];
        let mut generation_id = self.presented_generation_id;

        // Optional opt-in headphone monitor forwarding with mixed-rate resampling (off by default).
        if self.shared.monitoring_enabled.load(Ordering::Acquire) {
            if in_sr == out_sr {
                for &s in slice {
                    let _ = self.mon_prod.push(MonitorSample {
                        sample: s,
                        generation_id,
                    });
                }
            } else {
                let resampled = resample_mono(slice, in_sr, out_sr);
                for s in resampled {
                    let _ = self.mon_prod.push(MonitorSample {
                        sample: s,
                        generation_id,
                    });
                }
            }
        }

        // If automatic loopback calibration is running, record ONLY samples captured at or after
        // the output callback presented the probe (accounting for queued playback/capture buffers).
        if let Some(cal) = self.calibration_session.as_mut()
            && let Some(probe_start_cap) = cal.probe_presented_capture_frame
        {
            let slice_end_frame = slice_start_frame + slice.len() as i64;
            if slice_end_frame > probe_start_cap {
                let offset = (probe_start_cap - slice_start_frame).max(0) as usize;
                let eligible = &slice[offset..];
                let remain = cal
                    .target_capture_len
                    .saturating_sub(cal.captured_mono.len());
                let take = remain.min(eligible.len());
                cal.captured_mono.extend_from_slice(&eligible[..take]);
                if cal.captured_mono.len() >= cal.target_capture_len {
                    let res =
                        estimate_loopback_offset(&cal.probe, &cal.captured_mono, cal.capture_sr);
                    if res.accepted
                        && let Some(m) = self.timing_model.as_mut()
                    {
                        m.measured_offset_sec = res.measured_offset_sec;
                        m.calibrated = true;
                    }
                    events.push(AudioEvent::CalibrationCompleted(res));
                    self.calibration_session = None;
                }
            }
        }

        // Update live meter & clipping indicator.
        let mut sum_sq = 0.0_f64;
        let mut peak = 0.0_f32;
        for &x in slice {
            sum_sq += f64::from(x) * f64::from(x);
            peak = peak.max(x.abs());
        }
        self.input_rms = (sum_sq / slice.len().max(1) as f64).sqrt() as f32;
        self.input_peak = peak;
        self.input_clipped = peak >= rusty_voice_pitch::CLIPPING_THRESHOLD;

        // A pitch window must not span a gap in the audio. A loop going round is none.
        if self.tracker.total_frames_pushed() != slice_start_frame {
            self.tracker.reset(slice_start_frame);
        }

        // Nothing sung from here on belongs to the song.
        let song_end_sec = self
            .song_end
            .is_some()
            .then(|| self.transport.duration_sec());
        let singing = self.is_song_playing()
            && !self.transport.is_count_in_active()
            && self.transport.mode() != PracticeMode::ListenOnly;
        let scorable = singing && !self.transport.is_reference_tone_active();
        if singing && self.record_takes && self.event_backlog <= MAX_TAKE_EVENT_BACKLOG {
            let take_audio = |generation_id, from: usize, samples: &[f32]| AudioEvent::TakeAudio {
                generation_id,
                sample_rate_hz: in_sr,
                start_frame: slice_start_frame + from as i64,
                samples: samples.to_vec(),
            };
            let mut split = slice.len();
            if let Some(end_sec) = song_end_sec
                && let Some(m) = self.timing_model.as_ref()
            {
                split = (0..slice.len())
                    .find(|&i| m.capture_frame_to_song_sec(slice_start_frame + i as i64) >= end_sec)
                    .unwrap_or(split);
            }
            if let Some(pending) = self.pending_loop_completion.as_mut()
                && let Some(m) = self.timing_model.as_ref()
            {
                split = (0..slice.len())
                    .find(|&i| {
                        m.capture_frame_to_song_sec(slice_start_frame + i as i64)
                            >= pending.end_song_sec
                    })
                    .unwrap_or(split);
                if split < slice.len() {
                    let next = take_audio(pending.new_generation_id, split, &slice[split..]);
                    pending.next_take.push(next);
                }
            }
            if split > 0 {
                events.push(take_audio(generation_id, 0, &slice[..split]));
            }
        }
        let song_pos_fallback = self.presented_position_sec;

        let mut latest = self.latest_pitch;
        let song_duration_sec = 0.010 * self.transport.playback_speed();
        let timing = &mut self.timing_model;
        let pending = &mut self.pending_loop_completion;
        let song_end = &mut self.song_end;
        self.tracker.push_samples(slice, |frame| {
            latest = Some(frame.estimate);
            let mut song_sec = timing.as_ref().map_or(song_pos_fallback, |m| {
                m.capture_frame_to_song_sec(frame.center_frame)
            });
            // The first frame of the next pass: report the finished one before it.
            if let Some(m) = timing.as_mut()
                && let Some(done) = pending.take_if(|p| song_sec >= p.end_song_sec)
            {
                events.push(AudioEvent::LoopPassCompleted {
                    completed_generation_id: done.completed_generation_id,
                    new_generation_id: done.new_generation_id,
                });
                events.extend(done.next_take);
                generation_id = done.new_generation_id;
                if let Some((capture_frame, anchor_sec)) = done.next_anchor {
                    m.set_anchor(capture_frame, anchor_sec);
                    song_sec = m.capture_frame_to_song_sec(frame.center_frame);
                }
            }
            let past_end = song_end_sec.is_some_and(|end_sec| song_sec >= end_sec);
            if past_end {
                song_end.take_if(|end| end.heard);
            }
            events.push(AudioEvent::PitchFrame(LivePitchPoint {
                generation_id,
                song_sec,
                duration_sec: 0.010,
                song_duration_sec,
                estimate: frame.estimate,
                scorable: scorable && !past_end,
            }));
        });
        self.latest_pitch = latest;
        self.presented_generation_id = generation_id;
    }

    fn snapshot_telemetry(&self) -> AudioTelemetry {
        let (out_name, out_sr, out_bt) = match &self.active_output {
            Some(o) => (o.device_name.clone(), o.sample_rate_hz, o.likely_bluetooth),
            None => ("No Output Device".into(), 48_000, false),
        };
        let (sig, cal, meas_ms, man_ms) = match &self.timing_model {
            Some(m) => (
                Some(m.signature.clone()),
                m.calibrated,
                m.measured_offset_sec * 1_000.0,
                m.manual_offset_sec * 1_000.0,
            ),
            None => (None, false, 0.0, self.manual_offset_sec * 1_000.0),
        };
        AudioTelemetry {
            playing: self.is_song_playing(),
            position_sec: self.presented_position_sec,
            duration_sec: self.transport.duration_sec(),
            generation_id: self.presented_generation_id,
            count_in_active: self.transport.is_count_in_active(),
            reference_tone_active: self.transport.is_reference_tone_active()
                || self.transport.is_take_playing(),
            take_playing: self.transport.is_take_playing(),
            semitone_shift: self.transport.semitone_shift(),
            playback_speed: self.transport.playback_speed(),
            mode: self.transport.mode(),
            guide_vocal_level: self.transport.guide_vocal_level(),
            master_volume: self.transport.master_volume(),
            mic_status: self.mic_status.clone(),
            input_rms: self.input_rms,
            input_peak: self.input_peak,
            input_clipped: self.input_clipped,
            latest_pitch: self.latest_pitch,
            monitoring_enabled: self.shared.monitoring_enabled.load(Ordering::Acquire),
            monitoring_gain: f32::from_bits(
                self.shared.monitoring_gain_bits.load(Ordering::Acquire),
            ),
            output_device_name: out_name,
            output_sample_rate_hz: out_sr,
            output_likely_bluetooth: out_bt,
            underrun_count: self.shared.underrun_count.load(Ordering::Relaxed),
            overrun_count: self.shared.overrun_count.load(Ordering::Relaxed),
            route_signature: sig,
            calibrated: cal,
            measured_offset_ms: meas_ms,
            manual_offset_ms: man_ms,
        }
    }
}

/// Estimates the capture frame corresponding to an output presentation timestamp.
/// Uses monotonic stream timestamps when both are available; otherwise falls back
/// to the latest consumed capture frame index (documented fallback in Plan 2).
fn estimate_capture_frame_at_presentation(
    last_capture_frame: i64,
    last_capture_ns: Option<i64>,
    playback_ns: Option<i64>,
    input_sample_rate_hz: u32,
) -> i64 {
    if let (Some(cap_ns), Some(play_ns)) = (last_capture_ns, playback_ns) {
        let delta_sec = (play_ns - cap_ns) as f64 * 1e-9;
        // Guard against wildly non-monotonic or unaligned backend clocks (> 2 seconds skew).
        if delta_sec.abs() <= 2.0 {
            return last_capture_frame
                + (delta_sec * f64::from(input_sample_rate_hz)).round() as i64;
        }
    }
    last_capture_frame
}

/// Real-time lock-free, allocation-free output callback body for `f32` buffers.
#[allow(clippy::too_many_arguments)]
pub fn process_output_callback_f32(
    data: &mut [f32],
    channels: usize,
    consumer: &mut Consumer<OutputFrame>,
    monitor_cons: &mut Option<Consumer<MonitorSample>>,
    pres_prod: &mut Producer<OutputPresentationEvent>,
    shared: &SharedCallbackState,
    callback_ns: Option<i64>,
    playback_ns: Option<i64>,
) {
    process_output_callback_converted(
        data,
        channels,
        consumer,
        monitor_cons,
        pres_prod,
        shared,
        callback_ns,
        playback_ns,
        |s| s.clamp(-1.0, 1.0),
    );
}

/// Real-time lock-free, allocation-free output callback body for any sample format.
#[allow(clippy::too_many_arguments)]
pub fn process_output_callback_converted<T, F>(
    data: &mut [T],
    channels: usize,
    consumer: &mut Consumer<OutputFrame>,
    monitor_cons: &mut Option<Consumer<MonitorSample>>,
    pres_prod: &mut Producer<OutputPresentationEvent>,
    shared: &SharedCallbackState,
    callback_ns: Option<i64>,
    playback_ns: Option<i64>,
    convert: F,
) where
    F: Fn(f32) -> T,
    T: Copy,
{
    let ch = channels.max(1);
    let block_frames = data.len() / ch;
    let min_gen = shared.flush_below_generation.load(Ordering::Acquire);
    let mon_on = shared.monitoring_enabled.load(Ordering::Acquire);
    let mon_gain = f32::from_bits(shared.monitoring_gain_bits.load(Ordering::Acquire));
    let zero = convert(0.0);
    let base_presented_frames = shared.output_consumed_frames.load(Ordering::Acquire);

    let mut block_underrun = false;
    let mut seg_gen: Option<u64> = None;
    let mut seg_song_sec = 0.0_f64;
    let mut seg_flags = 0_u8;
    let mut seg_frames: u32 = 0;
    let mut seg_discarded: u32 = 0;
    let mut seg_underrun = false;

    for (frame_idx, frame) in data.chunks_exact_mut(ch).enumerate() {
        // Pop next valid frame, discarding any stale frames from before a seek/pause/load flush.
        let mut popped: Option<OutputFrame> = None;
        while let Ok(cand) = consumer.pop() {
            if cand.generation_id < min_gen {
                seg_discarded = seg_discarded.saturating_add(1);
                continue;
            }
            popped = Some(cand);
            break;
        }

        let (l, r) = match popped {
            Some(f) => {
                // If generation changed mid-block (e.g. loop boundary), flush the prior
                // generation's presentation event BEFORE starting the new generation segment!
                if let Some(cur_g) = seg_gen
                    && f.generation_id != cur_g
                    && seg_frames > 0
                {
                    let _ = pres_prod.push(OutputPresentationEvent {
                        generation_id: cur_g,
                        song_sec: seg_song_sec,
                        presented_output_frames: base_presented_frames + frame_idx as u64,
                        block_frames: seg_frames,
                        callback_ns,
                        playback_ns,
                        flags: seg_flags,
                        discarded_stale_frames: seg_discarded,
                        underrun: seg_underrun,
                    });
                    seg_flags = 0;
                    seg_frames = 0;
                    seg_discarded = 0;
                    seg_underrun = false;
                }

                seg_gen = Some(f.generation_id);
                seg_song_sec = f.song_sec;
                seg_flags |= f.flags;
                seg_frames = seg_frames.saturating_add(1);

                if (f.flags & OUTPUT_FLAG_LOOP_END) != 0 {
                    // Immediately close & emit the ending generation segment so LOOP_END
                    // is strictly attributed to `f.generation_id`, never to the next generation.
                    let _ = pres_prod.push(OutputPresentationEvent {
                        generation_id: f.generation_id,
                        song_sec: seg_song_sec,
                        presented_output_frames: base_presented_frames + frame_idx as u64 + 1,
                        block_frames: seg_frames,
                        callback_ns,
                        playback_ns,
                        flags: seg_flags,
                        discarded_stale_frames: seg_discarded,
                        underrun: seg_underrun,
                    });
                    seg_gen = None;
                    seg_flags = 0;
                    seg_frames = 0;
                    seg_discarded = 0;
                    seg_underrun = false;
                    let next_gen = f.generation_id.wrapping_add(1).max(1);
                    shared
                        .presented_generation_id
                        .store(next_gen, Ordering::Release);
                } else {
                    shared
                        .presented_generation_id
                        .store(f.generation_id, Ordering::Release);
                }
                (f.left, f.right)
            }
            None => {
                block_underrun = true;
                seg_underrun = true;
                (0.0, 0.0)
            }
        };

        let mon = if mon_on {
            let mut val = 0.0_f32;
            if let Some(c) = monitor_cons.as_mut() {
                while let Ok(ms) = c.pop() {
                    if ms.generation_id < min_gen {
                        continue;
                    }
                    val = ms.sample * mon_gain;
                    break;
                }
            }
            val
        } else {
            if let Some(c) = monitor_cons.as_mut() {
                let _ = c.pop();
            }
            0.0
        };

        if ch == 1 {
            frame[0] = convert(0.5 * (l + r) + mon);
        } else {
            frame[0] = convert(l + mon);
            frame[1] = convert(r + mon);
            for extra in frame.iter_mut().skip(2) {
                *extra = zero;
            }
        }
    }

    let total_presented = shared
        .output_consumed_frames
        .fetch_add(block_frames as u64, Ordering::AcqRel)
        + block_frames as u64;

    if block_underrun {
        shared.underrun_count.fetch_add(1, Ordering::Relaxed);
    }

    if let Some(gen_id) = seg_gen
        && seg_frames > 0
    {
        let _ = pres_prod.push(OutputPresentationEvent {
            generation_id: gen_id,
            song_sec: seg_song_sec,
            presented_output_frames: total_presented,
            block_frames: seg_frames,
            callback_ns,
            playback_ns,
            flags: seg_flags,
            discarded_stale_frames: seg_discarded,
            underrun: seg_underrun,
        });
    }
}

/// Real-time lock-free, allocation-free input callback body for any sample format.
#[allow(clippy::too_many_arguments)]
pub fn process_input_callback_converted<T, F>(
    data: &[T],
    channels: usize,
    chosen_channel: usize,
    producer: &mut Producer<CapturedSample>,
    shared: &SharedCallbackState,
    capture_ns: Option<i64>,
    to_f32: F,
) where
    F: Fn(T) -> f32,
    T: Copy,
{
    let ch = channels.max(1);
    let sel = chosen_channel.min(ch - 1);
    let gen_id = shared
        .presented_generation_id
        .load(Ordering::Acquire)
        .max(shared.flush_below_generation.load(Ordering::Acquire));
    let mut dropped = false;

    for frame in data.chunks_exact(ch) {
        let cap_frame = shared.input_captured_frames.fetch_add(1, Ordering::AcqRel) as i64;
        if producer
            .push(CapturedSample {
                sample: to_f32(frame[sel]),
                generation_id: gen_id,
                capture_frame: cap_frame,
                capture_ns,
            })
            .is_err()
        {
            dropped = true;
        }
    }

    if dropped {
        shared.overrun_count.fetch_add(1, Ordering::Relaxed);
    }
}

fn output_callback_host_timestamps(
    shared: &SharedCallbackState,
    info: &cpal::OutputCallbackInfo,
) -> (Option<i64>, Option<i64>) {
    let now_ns = shared.host_now_ns();
    let ts = info.timestamp();
    let dac_lead_ns = ts
        .playback
        .duration_since(&ts.callback)
        .map(|d| d.as_nanos().min(2_000_000_000) as i64);
    (Some(now_ns), Some(host_playback_ns(now_ns, dac_lead_ns)))
}

fn input_callback_host_timestamp(
    shared: &SharedCallbackState,
    info: &cpal::InputCallbackInfo,
) -> Option<i64> {
    let now_ns = shared.host_now_ns();
    let ts = info.timestamp();
    let adc_lag_ns = ts
        .callback
        .duration_since(&ts.capture)
        .map(|d| d.as_nanos().min(2_000_000_000) as i64);
    Some(host_capture_ns(now_ns, adc_lag_ns))
}

fn map_cpal_format(fmt: SampleFormat) -> NegotiatedSampleFormat {
    match fmt {
        SampleFormat::F32 => NegotiatedSampleFormat::F32,
        SampleFormat::I16 => NegotiatedSampleFormat::I16,
        SampleFormat::U16 => NegotiatedSampleFormat::U16,
        _ => NegotiatedSampleFormat::Unsupported,
    }
}

fn map_cpal_buffer(buf: &SupportedBufferSize) -> BufferSizeCapability {
    match buf {
        SupportedBufferSize::Range { min, max } => BufferSizeCapability::Range {
            min: *min,
            max: *max,
        },
        SupportedBufferSize::Unknown => BufferSizeCapability::Unknown,
    }
}

/// The buffer size asked of a stream, for its route signature.
fn known_buffer_frames(requested: cpal::BufferSize) -> Option<u32> {
    match requested {
        cpal::BufferSize::Fixed(frames) => Some(frames),
        cpal::BufferSize::Default => None,
    }
}

struct CpalAudioBackend;

impl AudioBackend for CpalAudioBackend {
    type OutputHandle = Stream;
    type InputHandle = Stream;

    fn open_output(
        &mut self,
        device_id: Option<&str>,
        shared: Arc<SharedCallbackState>,
        mut monitor_cons: Option<Consumer<MonitorSample>>,
    ) -> Result<ActiveOutputStream<Self::OutputHandle>, AudioError> {
        let device = find_output_device(device_id).ok_or(AudioError::NoOutputDevice)?;
        let device_name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "Default Output".into());

        // Negotiate supported configs explicitly; fall back to default_output_config if needed.
        let negotiated = device
            .supported_output_configs()
            .ok()
            .map(|iter| {
                iter.map(|r| CandidateStreamRange {
                    channels: r.channels(),
                    min_sample_rate_hz: r.min_sample_rate(),
                    max_sample_rate_hz: r.max_sample_rate(),
                    buffer_size: map_cpal_buffer(r.buffer_size()),
                    sample_format: map_cpal_format(r.sample_format()),
                })
                .collect::<Vec<_>>()
            })
            .and_then(|ranges| {
                negotiate_output_config(&ranges, 48_000, PREFERRED_BUFFER_FRAMES).ok()
            });

        let (stream_cfg, sample_rate_hz, channels, buffer_frames, sample_fmt) =
            if let Some(cfg) = negotiated {
                let bsize = cfg
                    .buffer_frames
                    .map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed);
                let sc = StreamConfig {
                    channels: cfg.channels,
                    sample_rate: cfg.sample_rate_hz,
                    buffer_size: bsize,
                };
                let sf = match cfg.sample_format {
                    NegotiatedSampleFormat::F32 => SampleFormat::F32,
                    NegotiatedSampleFormat::I16 => SampleFormat::I16,
                    NegotiatedSampleFormat::U16 => SampleFormat::U16,
                    NegotiatedSampleFormat::Unsupported => {
                        return Err(AudioError::StreamConfig("unsupported output format".into()));
                    }
                };
                (
                    sc,
                    cfg.sample_rate_hz,
                    cfg.channels as usize,
                    cfg.buffer_frames,
                    sf,
                )
            } else {
                let default_cfg = device
                    .default_output_config()
                    .map_err(|e| AudioError::StreamConfig(e.to_string()))?;
                let sr = default_cfg.sample_rate();
                let ch = default_cfg.channels() as usize;
                let sf = default_cfg.sample_format();
                let sc: StreamConfig = default_cfg.into();
                let bf = known_buffer_frames(sc.buffer_size);
                (sc, sr, ch, bf, sf)
            };

        // ~180 ms bounded generation-tagged output ring preallocated outside callback.
        let cap = (sample_rate_hz as usize / 5).max(4096);
        let (producer, mut consumer) = RingBuffer::<OutputFrame>::new(cap);
        let (mut pres_prod, presentation_cons) = RingBuffer::<OutputPresentationEvent>::new(256);

        let err_shared = Arc::clone(&shared);
        let err_fn = move |_err| {
            err_shared.output_fault.store(true, Ordering::Release);
            err_shared
                .monitoring_enabled
                .store(false, Ordering::Release);
        };

        let cb_shared = Arc::clone(&shared);
        let stream = match sample_fmt {
            SampleFormat::F32 => device
                .build_output_stream(
                    &stream_cfg,
                    move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                        let (cb_ns, pb_ns) = output_callback_host_timestamps(&cb_shared, info);
                        process_output_callback_f32(
                            data,
                            channels,
                            &mut consumer,
                            &mut monitor_cons,
                            &mut pres_prod,
                            &cb_shared,
                            cb_ns,
                            pb_ns,
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
            SampleFormat::I16 => device
                .build_output_stream(
                    &stream_cfg,
                    move |data: &mut [i16], info: &cpal::OutputCallbackInfo| {
                        let (cb_ns, pb_ns) = output_callback_host_timestamps(&cb_shared, info);
                        process_output_callback_converted(
                            data,
                            channels,
                            &mut consumer,
                            &mut monitor_cons,
                            &mut pres_prod,
                            &cb_shared,
                            cb_ns,
                            pb_ns,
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
                    move |data: &mut [u16], info: &cpal::OutputCallbackInfo| {
                        let (cb_ns, pb_ns) = output_callback_host_timestamps(&cb_shared, info);
                        process_output_callback_converted(
                            data,
                            channels,
                            &mut consumer,
                            &mut monitor_cons,
                            &mut pres_prod,
                            &cb_shared,
                            cb_ns,
                            pb_ns,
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

        Ok(ActiveOutputStream {
            _handle: stream,
            producer,
            presentation_cons,
            device_id: format!("out:{device_name}"),
            likely_bluetooth: crate::devices::is_likely_bluetooth_name(&device_name),
            device_name,
            sample_rate_hz,
            buffer_frames,
        })
    }

    fn open_input(
        &mut self,
        device_id: Option<&str>,
        channel: u16,
        preferred_rate_hz: u32,
        shared: Arc<SharedCallbackState>,
    ) -> Result<ActiveInputStream<Self::InputHandle>, AudioError> {
        let device = find_input_device(device_id).ok_or(AudioError::NoInputDevice)?;
        let device_name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "Default Input".into());

        let negotiated = device
            .supported_input_configs()
            .ok()
            .map(|iter| {
                iter.map(|r| CandidateStreamRange {
                    channels: r.channels(),
                    min_sample_rate_hz: r.min_sample_rate(),
                    max_sample_rate_hz: r.max_sample_rate(),
                    buffer_size: map_cpal_buffer(r.buffer_size()),
                    sample_format: map_cpal_format(r.sample_format()),
                })
                .collect::<Vec<_>>()
            })
            .and_then(|ranges| {
                negotiate_input_config(&ranges, channel, preferred_rate_hz, PREFERRED_BUFFER_FRAMES)
                    .ok()
            });

        let (stream_cfg, sample_rate_hz, channels, buffer_frames, sample_fmt) =
            if let Some(cfg) = negotiated {
                let bsize = cfg
                    .buffer_frames
                    .map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed);
                let sc = StreamConfig {
                    channels: cfg.channels,
                    sample_rate: cfg.sample_rate_hz,
                    buffer_size: bsize,
                };
                let sf = match cfg.sample_format {
                    NegotiatedSampleFormat::F32 => SampleFormat::F32,
                    NegotiatedSampleFormat::I16 => SampleFormat::I16,
                    NegotiatedSampleFormat::U16 => SampleFormat::U16,
                    NegotiatedSampleFormat::Unsupported => {
                        return Err(AudioError::StreamConfig("unsupported input format".into()));
                    }
                };
                (
                    sc,
                    cfg.sample_rate_hz,
                    cfg.channels.max(1),
                    cfg.buffer_frames,
                    sf,
                )
            } else {
                let default_cfg = device
                    .default_input_config()
                    .map_err(|e| AudioError::StreamConfig(e.to_string()))?;
                let sr = default_cfg.sample_rate();
                let ch = default_cfg.channels().max(1);
                let sf = default_cfg.sample_format();
                let sc: StreamConfig = default_cfg.into();
                let bf = known_buffer_frames(sc.buffer_size);
                (sc, sr, ch, bf, sf)
            };

        let chosen_ch = (channel as usize).min(channels as usize - 1);
        let cap = (sample_rate_hz as usize).max(16_384);
        let (mut producer, consumer) = RingBuffer::<CapturedSample>::new(cap);

        let err_shared = Arc::clone(&shared);
        let err_fn = move |_err| {
            err_shared.input_fault.store(true, Ordering::Release);
            err_shared
                .monitoring_enabled
                .store(false, Ordering::Release);
        };

        let cb_shared = Arc::clone(&shared);
        let ch_count = channels as usize;
        let stream = match sample_fmt {
            SampleFormat::F32 => device
                .build_input_stream(
                    &stream_cfg,
                    move |data: &[f32], info: &cpal::InputCallbackInfo| {
                        let cap_ns = input_callback_host_timestamp(&cb_shared, info);
                        process_input_callback_converted(
                            data,
                            ch_count,
                            chosen_ch,
                            &mut producer,
                            &cb_shared,
                            cap_ns,
                            |s| s,
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
            SampleFormat::I16 => device
                .build_input_stream(
                    &stream_cfg,
                    move |data: &[i16], info: &cpal::InputCallbackInfo| {
                        let cap_ns = input_callback_host_timestamp(&cb_shared, info);
                        process_input_callback_converted(
                            data,
                            ch_count,
                            chosen_ch,
                            &mut producer,
                            &cb_shared,
                            cap_ns,
                            |s| f32::from(s) / f32::from(i16::MAX),
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AudioError::StreamBuild(e.to_string()))?,
            SampleFormat::U16 => device
                .build_input_stream(
                    &stream_cfg,
                    move |data: &[u16], info: &cpal::InputCallbackInfo| {
                        let cap_ns = input_callback_host_timestamp(&cb_shared, info);
                        process_input_callback_converted(
                            data,
                            ch_count,
                            chosen_ch,
                            &mut producer,
                            &cb_shared,
                            cap_ns,
                            |s| (f32::from(s) / f32::from(u16::MAX)) * 2.0 - 1.0,
                        );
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

        Ok(ActiveInputStream {
            _handle: stream,
            consumer,
            device_id: format!("in:{device_name}"),
            device_name,
            channel: chosen_ch as u16,
            sample_rate_hz,
            buffer_frames,
        })
    }
}

fn run_audio_worker(cmd_rx: Receiver<AudioCommand>, event_tx: Sender<AudioEvent>) {
    let mut core = AudioWorkerCore::new(CpalAudioBackend);
    let mut events = Vec::with_capacity(64);

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            core.handle_command(cmd, &mut events);
            for ev in events.drain(..) {
                let _ = event_tx.send(ev);
            }
            if core.is_shutdown() {
                return;
            }
        }

        core.set_event_backlog(event_tx.len());
        core.step(&mut events, false);
        for ev in events.drain(..) {
            let _ = event_tx.send(ev);
        }

        thread::sleep(Duration::from_millis(5));
    }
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
    fn a_buffer_size_left_to_the_host_is_unknown() {
        assert_eq!(known_buffer_frames(cpal::BufferSize::Fixed(512)), Some(512));
        assert_eq!(known_buffer_frames(cpal::BufferSize::Default), None);
    }

    #[test]
    #[ignore = "requires local audio hardware; covered deterministically by fake-backend tests"]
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
