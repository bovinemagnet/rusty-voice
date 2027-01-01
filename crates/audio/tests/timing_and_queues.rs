//! Deterministic fake-backend audio timing, queue-flush, mixed-rate monitoring,
//! calibration, and fault-recovery tests (Plan 1 & Plan 2).
//!
//! Exercises the real preallocated `rtrb` ring buffers and callback functions
//! without touching CPAL or physical audio hardware.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use rtrb::{Consumer, Producer, RingBuffer};
use rusty_voice_audio::engine::MAX_TAKE_EVENT_BACKLOG;
use rusty_voice_audio::engine::{process_input_callback_converted, process_output_callback_f32};
use rusty_voice_audio::{
    ActiveInputStream, ActiveOutputStream, AudioBackend, AudioCommand, AudioError, AudioEvent,
    AudioWorkerCore, CapturedSample, MicStatus, MonitorSample, OutputFrame,
    OutputPresentationEvent, SharedCallbackState,
};
use rusty_voice_transport::{AudioSource, LoopRegion, PracticeMode};

struct FakeOutputEnd {
    consumer: Consumer<OutputFrame>,
    monitor_cons: Option<Consumer<MonitorSample>>,
    pres_prod: Producer<OutputPresentationEvent>,
    shared: Arc<SharedCallbackState>,
    channels: usize,
}

struct FakeInputEnd {
    producer: Producer<CapturedSample>,
    shared: Arc<SharedCallbackState>,
    channels: usize,
    chosen_channel: usize,
}

#[derive(Clone)]
struct FakeBackendControl {
    out_sr: u32,
    in_sr: u32,
    out_ring_cap: usize,
    in_ring_cap: usize,
    deny_input: bool,
    buffer_frames: Option<u32>,
    /// Rate of streams opened from now on, if not zero.
    reopen_sr: Arc<AtomicU32>,
    output_end: Arc<Mutex<Option<FakeOutputEnd>>>,
    input_end: Arc<Mutex<Option<FakeInputEnd>>>,
}

impl FakeBackendControl {
    fn new(out_sr: u32, in_sr: u32, out_ring_cap: usize) -> Self {
        Self {
            out_sr,
            in_sr,
            out_ring_cap,
            in_ring_cap: in_sr as usize,
            deny_input: false,
            buffer_frames: Some(256),
            reopen_sr: Arc::default(),
            output_end: Arc::new(Mutex::new(None)),
            input_end: Arc::new(Mutex::new(None)),
        }
    }

    fn opened_rate(&self, first: u32) -> u32 {
        match self.reopen_sr.load(Ordering::Acquire) {
            0 => first,
            rate => rate,
        }
    }

    fn run_output_callback(
        &self,
        block_frames: usize,
        callback_ns: Option<i64>,
        playback_ns: Option<i64>,
    ) -> Vec<f32> {
        let mut guard = self.output_end.lock().unwrap();
        let out = guard.as_mut().expect("output stream opened");
        let mut buf = vec![0.0_f32; block_frames * out.channels];
        process_output_callback_f32(
            &mut buf,
            out.channels,
            &mut out.consumer,
            &mut out.monitor_cons,
            &mut out.pres_prod,
            &out.shared,
            callback_ns,
            playback_ns,
        );
        buf
    }

    fn run_input_callback(&self, mono_samples: &[f32], capture_ns: Option<i64>) {
        let mut guard = self.input_end.lock().unwrap();
        let inp = guard.as_mut().expect("input stream opened");
        process_input_callback_converted(
            mono_samples,
            inp.channels,
            inp.chosen_channel,
            &mut inp.producer,
            &inp.shared,
            capture_ns,
            |s| s,
        );
    }
}

struct FakeAudioBackend {
    ctrl: FakeBackendControl,
}

impl AudioBackend for FakeAudioBackend {
    type OutputHandle = ();
    type InputHandle = ();

    fn open_output(
        &mut self,
        device_id: Option<&str>,
        shared: Arc<SharedCallbackState>,
        monitor_cons: Option<Consumer<MonitorSample>>,
    ) -> Result<ActiveOutputStream<Self::OutputHandle>, AudioError> {
        let (producer, consumer) = RingBuffer::<OutputFrame>::new(self.ctrl.out_ring_cap);
        let (pres_prod, presentation_cons) = RingBuffer::<OutputPresentationEvent>::new(512);
        let sr = self.ctrl.opened_rate(self.ctrl.out_sr);
        *self.ctrl.output_end.lock().unwrap() = Some(FakeOutputEnd {
            consumer,
            monitor_cons,
            pres_prod,
            shared,
            channels: 2,
        });
        let name = device_id.unwrap_or("Fake Output").to_string();
        Ok(ActiveOutputStream {
            _handle: (),
            producer,
            presentation_cons,
            device_id: format!("out:{name}"),
            device_name: name,
            sample_rate_hz: sr,
            buffer_frames: self.ctrl.buffer_frames,
            likely_bluetooth: false,
        })
    }

    fn open_input(
        &mut self,
        device_id: Option<&str>,
        channel: u16,
        _preferred_rate_hz: u32,
        shared: Arc<SharedCallbackState>,
    ) -> Result<ActiveInputStream<Self::InputHandle>, AudioError> {
        if self.ctrl.deny_input {
            return Err(AudioError::StreamBuild("permission denied".into()));
        }
        let (producer, consumer) = RingBuffer::<CapturedSample>::new(self.ctrl.in_ring_cap);
        let sr = self.ctrl.opened_rate(self.ctrl.in_sr);
        *self.ctrl.input_end.lock().unwrap() = Some(FakeInputEnd {
            producer,
            shared,
            channels: 1,
            chosen_channel: 0,
        });
        let name = device_id.unwrap_or("Fake Mic").to_string();
        Ok(ActiveInputStream {
            _handle: (),
            consumer,
            device_id: format!("in:{name}"),
            device_name: name,
            channel,
            sample_rate_hz: sr,
            buffer_frames: self.ctrl.buffer_frames,
        })
    }
}

fn sine(freq_hz: f64, sr: u32, start_idx: usize, len: usize) -> Vec<f32> {
    (0..len)
        .map(|i| {
            let t = (start_idx + i) as f64 / f64::from(sr);
            (2.0 * std::f64::consts::PI * freq_hz * t).sin() as f32 * 0.45
        })
        .collect()
}

fn run_replay_with_queue_depth(out_ring_cap: usize, blocks_per_worker_step: usize) -> f64 {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, out_ring_cap);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    // 3-second silent backing track + start mic + play.
    let src = AudioSource::from_mono(sr, &vec![0.0_f32; sr as usize * 3]);
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);

    // Simulate 1.2s of audio where the singer starts singing 220 Hz at EXACTLY t = 0.50s
    // on the presented timeline (with 0 ms hardware loopback delay).
    let block = 256usize;
    let total_blocks = (1.2 * f64::from(sr)) as usize / block;
    let onset_sample = (0.50 * f64::from(sr)) as usize;
    let mut first_voiced_song_sec: Option<f64> = None;

    for b in 0..total_blocks {
        let now_samples = b * block;
        let now_ns = (now_samples as f64 / f64::from(sr) * 1e9).round() as i64;

        // Output callback presents `block` frames at `now_ns`.
        let _ = ctrl.run_output_callback(block, Some(now_ns), Some(now_ns));

        // Input callback captures `block` frames at the same monotonic `now_ns`.
        let mut cap = vec![0.0_f32; block];
        for (i, slot) in cap.iter_mut().enumerate() {
            let s_idx = now_samples + i;
            if s_idx >= onset_sample {
                let t = (s_idx - onset_sample) as f64 / f64::from(sr);
                *slot = (2.0 * std::f64::consts::PI * 220.0 * t).sin() as f32 * 0.45;
            }
        }
        ctrl.run_input_callback(&cap, Some(now_ns));

        // Vary worker wakeup cadence (1 block = 5.3 ms vs 6 blocks = 32 ms)!
        if (b + 1) % blocks_per_worker_step == 0 {
            events.clear();
            core.step(&mut events, false);
            for ev in &events {
                if let AudioEvent::PitchFrame(pt) = ev
                    && pt.estimate.freq_hz.is_some()
                    && first_voiced_song_sec.is_none()
                {
                    first_voiced_song_sec = Some(pt.song_sec);
                }
            }
        }
    }

    first_voiced_song_sec.expect("expected detected voiced pitch frame")
}

#[test]
fn pitch_mapping_is_invariant_to_output_queue_depth_and_worker_wakeup_delay() {
    // Shallow queue (1024 frames ~21 ms) + fast worker (every 5.3 ms)
    let shallow_fast = run_replay_with_queue_depth(1024, 1);
    // Deep queue (9600 frames = 200 ms) + sluggish worker (every 32 ms)
    let deep_slow = run_replay_with_queue_depth(9600, 6);

    let diff_ms = (shallow_fast - deep_slow).abs() * 1_000.0;
    assert!(
        diff_ms < 12.0,
        "pitch-to-song mapping must not shift by queue depth (shallow={shallow_fast:.4}s vs deep={deep_slow:.4}s, diff={diff_ms:.2} ms)"
    );
}

#[test]
fn seek_prefilled_queues_discard_stale_output_monitor_and_input_frames() {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 9600);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    // Source has +0.8 amplitude in first second, -0.8 amplitude in second second.
    let mut mono = vec![0.8_f32; sr as usize];
    mono.extend(vec![-0.8_f32; sr as usize * 2]);
    core.handle_command(
        AudioCommand::LoadSource(AudioSource::from_mono(sr, &mono)),
        &mut events,
    );
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(AudioCommand::SetMasterVolume(1.0), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.handle_command(
        AudioCommand::SetMonitoring {
            enabled: true,
            gain: 0.5,
        },
        &mut events,
    );

    // Fill the deep output ring with positive (+0.8) frames from t=0..0.2s (gen 3).
    core.step(&mut events, true);
    let gen_before_seek = core
        .shared()
        .presented_generation_id
        .load(Ordering::Acquire);

    // Prefill captured input ring with old-generation audio (440 Hz).
    ctrl.run_input_callback(&sine(440.0, sr, 0, 2048), Some(0));

    // Seek mid-block to t = 1.5s (negative -0.8 region)!
    core.handle_command(AudioCommand::SeekSeconds(1.5), &mut events);
    let gen_after_seek = core.shared().flush_below_generation.load(Ordering::Acquire);
    assert!(gen_after_seek > gen_before_seek);

    // Refill output ring with new-generation (-0.8) frames.
    events.clear();
    core.step(&mut events, true);

    // Run output callback: ALL stale +0.8 frames from before seek MUST be discarded!
    let rendered = ctrl.run_output_callback(256, Some(10_000_000), Some(10_000_000));
    assert!(
        rendered.iter().all(|&s| s <= 0.0),
        "stale positive audio from before seek must never leak into output after seek"
    );

    // Ensure no old-generation pitch frames entered events after seek!
    for ev in &events {
        if let AudioEvent::PitchFrame(pt) = ev {
            assert!(
                pt.generation_id >= gen_after_seek,
                "stale input generation {} leaked after seek to {}",
                pt.generation_id,
                gen_after_seek
            );
        }
    }
}

#[test]
fn loop_completion_waits_for_presentation_and_final_captured_frames() {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 4096);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    let src = AudioSource::from_mono(sr, &vec![0.1_f32; sr as usize * 3]);
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(
        AudioCommand::SetLoopRegion(Some(LoopRegion::from_seconds(0.0, 0.05, sr, true))),
        &mut events,
    );
    core.handle_command(AudioCommand::Play, &mut events);

    // Render ahead into output ring (this renders past 0.05s in the worker!)
    events.clear();
    core.step(&mut events, false);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AudioEvent::LoopPassCompleted { .. })),
        "LoopPassCompleted must NOT fire merely when worker renders ahead into output queue"
    );

    // Now advance real output & input callbacks past 0.05s + latency window (~120 ms).
    let mut saw_loop_done = false;
    for b in 0..30 {
        let ns = (b as i64 * 256) * 1_000_000_000 / i64::from(sr);
        let _ = ctrl.run_output_callback(256, Some(ns), Some(ns));
        ctrl.run_input_callback(&vec![0.0_f32; 256], Some(ns));
        events.clear();
        core.step(&mut events, false);
        if events
            .iter()
            .any(|e| matches!(e, AudioEvent::LoopPassCompleted { .. }))
        {
            saw_loop_done = true;
            break;
        }
    }
    assert!(
        saw_loop_done,
        "LoopPassCompleted must fire once output presents the loop boundary and final capture frames arrive"
    );
}

#[test]
fn mixed_rate_monitoring_resamples_and_latency_components_propagate_once() {
    let out_sr = 44_100_u32;
    let in_sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(out_sr, in_sr, 4096);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    let mut src = AudioSource::from_mono(48_000, &vec![0.0_f32; 48_000 * 2]);
    src.decoder_padding_frames = 576;
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::SetSemitoneShift(2), &mut events);
    core.handle_command(
        AudioCommand::SetMonitoring {
            enabled: true,
            gain: 1.0,
        },
        &mut events,
    );

    let model = core.timing_model().expect("timing model exists");
    assert!((model.components.decoder_padding_sec - 576.0 / 48_000.0).abs() < 1e-9);
    assert!(model.components.resampler_delay_sec > 0.0);
    assert!(model.components.pitch_shifter_delay_sec > 0.0);

    // Push 480 samples at 48 kHz (10 ms) -> resampled monitor at 44.1 kHz produces ~441 frames.
    let cap_in = sine(440.0, in_sr, 0, 480);
    ctrl.run_input_callback(&cap_in, Some(0));
    core.step(&mut events, false);

    let out_audio = ctrl.run_output_callback(441, Some(0), Some(0));
    let rms: f32 = (out_audio.iter().map(|&x| x * x).sum::<f32>() / out_audio.len() as f32).sqrt();
    assert!(
        rms > 0.1,
        "mixed-rate monitoring must forward resampled input signal cleanly (rms={rms})"
    );
}

#[test]
fn overrun_and_disconnect_pause_scoring_and_reconnect_never_reenables_monitoring() {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 4096);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    core.handle_command(
        AudioCommand::LoadSource(AudioSource::from_mono(sr, &vec![0.1_f32; sr as usize * 3])),
        &mut events,
    );
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.handle_command(
        AudioCommand::SetMonitoring {
            enabled: true,
            gain: 0.6,
        },
        &mut events,
    );
    assert!(core.shared().monitoring_enabled.load(Ordering::Acquire));

    // Simulate input callback buffer overrun.
    core.shared().overrun_count.fetch_add(1, Ordering::Relaxed);
    events.clear();
    core.step(&mut events, true);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AudioEvent::StreamDiscontinuity { .. })),
        "overrun during active scoring must emit StreamDiscontinuity"
    );
    assert!(
        !core.shared().monitoring_enabled.load(Ordering::Acquire),
        "overrun must disable monitoring"
    );

    // Resume play and re-enable monitoring, then trigger output hardware fault (disconnect).
    core.handle_command(AudioCommand::Play, &mut events);
    core.handle_command(
        AudioCommand::SetMonitoring {
            enabled: true,
            gain: 0.6,
        },
        &mut events,
    );
    core.shared().output_fault.store(true, Ordering::Release);
    events.clear();
    core.step(&mut events, true);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AudioEvent::DeviceLost { .. }))
    );
    assert!(!core.shared().monitoring_enabled.load(Ordering::Acquire));

    // Reconnect output and input devices -> monitoring MUST stay OFF!
    core.handle_command(
        AudioCommand::SelectOutputDevice {
            device_id: Some("Reconnected Wired".into()),
        },
        &mut events,
    );
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    events.clear();
    core.step(&mut events, true);
    let tel = events
        .iter()
        .find_map(|e| match e {
            AudioEvent::Telemetry(t) => Some(t),
            _ => None,
        })
        .expect("telemetry emitted");
    assert!(
        !tel.monitoring_enabled,
        "reconnect must never auto-enable monitoring"
    );
    assert!(matches!(tel.mic_status, MicStatus::Active { .. }));
}

#[test]
fn loopback_calibration_accounts_for_queued_output_buffer_depth() {
    let sr = 48_000_u32;
    // Deep 200 ms output buffer — if calibration did not anchor to presentation,
    // measured offset would be inflated by ~200 ms instead of matching true 40 ms!
    let ctrl = FakeBackendControl::new(sr, sr, 9600);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::StartLoopbackCalibration, &mut events);
    core.step(&mut events, false);

    // Simulate a 40 ms acoustic loopback delay line from output speaker to mic input.
    let delay_samples = (0.040 * f64::from(sr)).round() as usize;
    let mut delay_line = std::collections::VecDeque::from(vec![0.0_f32; delay_samples]);
    let mut cal_result = None;

    for b in 0..240 {
        let ns = (b as i64 * 256) * 1_000_000_000 / i64::from(sr);
        let out_stereo = ctrl.run_output_callback(256, Some(ns), Some(ns));
        let mut cap = Vec::with_capacity(256);
        for f in 0..256 {
            delay_line.push_back(out_stereo[f * 2]);
            cap.push(delay_line.pop_front().unwrap_or(0.0));
        }
        ctrl.run_input_callback(&cap, Some(ns));
        events.clear();
        core.step(&mut events, false);
        for ev in &events {
            if let AudioEvent::CalibrationCompleted(res) = ev {
                cal_result = Some(res.clone());
            }
        }
        if cal_result.is_some() {
            break;
        }
    }

    let res = cal_result.expect("calibration must complete");
    assert!(
        res.accepted,
        "expected accepted calibration: {}",
        res.reason
    );
    assert!(
        (res.measured_offset_ms - 40.0).abs() < 6.0,
        "expected ~40 ms offset independent of 200 ms ring buffer, got {:.2} ms",
        res.measured_offset_ms
    );
}

#[test]
fn mid_block_loop_boundary_emits_distinct_generation_events() {
    use rusty_voice_audio::engine::{OUTPUT_FLAG_LOOP_END, OUTPUT_FLAG_PLAYING};

    // Output callback spanning gen 5 (with LOOP_END) -> gen 6 MUST emit
    // separate OutputPresentationEvents so gen 6 is never falsely tagged with LOOP_END!
    let shared = SharedCallbackState::new();
    shared.set_discontinuity_generation(5);
    let (mut prod, mut cons) = RingBuffer::<OutputFrame>::new(512);
    let (mut pres_prod, mut pres_cons) = RingBuffer::<OutputPresentationEvent>::new(16);

    for i in 0..100 {
        prod.push(OutputFrame {
            left: 0.1,
            right: 0.1,
            generation_id: 5,
            song_sec: 1.0 + i as f64 / 48_000.0,
            flags: OUTPUT_FLAG_PLAYING | if i == 99 { OUTPUT_FLAG_LOOP_END } else { 0 },
        })
        .unwrap();
    }
    for i in 0..156 {
        prod.push(OutputFrame {
            left: 0.2,
            right: 0.2,
            generation_id: 6,
            song_sec: 0.0 + i as f64 / 48_000.0,
            flags: OUTPUT_FLAG_PLAYING,
        })
        .unwrap();
    }

    let mut out_buf = vec![0.0_f32; 256 * 2];
    let mut no_mon = None;
    process_output_callback_f32(
        &mut out_buf,
        2,
        &mut cons,
        &mut no_mon,
        &mut pres_prod,
        &shared,
        Some(10_000_000),
        Some(15_000_000),
    );

    let mut pres_events = Vec::new();
    while let Ok(ev) = pres_cons.pop() {
        pres_events.push(ev);
    }
    assert_eq!(
        pres_events.len(),
        2,
        "output callback spanning a loop boundary must emit 2 separate presentation events, got {pres_events:?}"
    );
    assert_eq!(pres_events[0].generation_id, 5);
    assert_ne!(pres_events[0].flags & OUTPUT_FLAG_LOOP_END, 0);
    assert_eq!(pres_events[1].generation_id, 6);
    assert_eq!(
        pres_events[1].flags & OUTPUT_FLAG_LOOP_END,
        0,
        "new generation event must NOT inherit LOOP_END flag from earlier generation"
    );
}

#[test]
fn mic_started_after_playback_aligns_on_shared_host_clock_without_origin_offset() {
    use rusty_voice_audio::engine::{host_capture_ns, host_playback_ns};

    // Simulate output running for 1.0s on host clock (t_host = 1_000_000_000 ns) with 10ms DAC lead.
    let out_host_now_ns = 1_000_000_000_i64;
    let out_dac_lead_ns = 10_000_000_i64;
    let play_ns = host_playback_ns(out_host_now_ns, Some(out_dac_lead_ns));

    // Mic starts at t_host = 1.0s with 5ms ADC lag (its own CPAL StreamInstant starts at 0,
    // NOT 1.0s — using host clock + intra-stream delta keeps both on one clock!).
    let in_host_now_ns = 1_000_000_000_i64;
    let in_adc_lag_ns = 5_000_000_i64;
    let cap_ns = host_capture_ns(in_host_now_ns, Some(in_adc_lag_ns));

    // Expected playback - capture delta is +15 ms (10ms DAC lead + 5ms ADC lag), NOT +1000 ms!
    let delta_ms = (play_ns - cap_ns) as f64 / 1_000_000.0;
    assert!(
        (delta_ms - 15.0).abs() < 1e-6,
        "expected +15 ms cross-stream delta on shared host clock, got {delta_ms:.2} ms"
    );
}

// ---- Plan 8 Task 4: playback speed through the audio worker ----

struct OnsetReplay {
    first_voiced_song_sec: f64,
    pitch_points: Vec<rusty_voice_audio::LivePitchPoint>,
    shifter_delay_sec: f64,
}

/// Plays a silent track at `speed` while the singer starts a 220 Hz tone at real
/// time 0.50 s (zero loopback delay), stepping the worker every block.
fn run_onset_replay_at_speed(speed: f64) -> OnsetReplay {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 1024);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    let src = AudioSource::from_mono(sr, &vec![0.0_f32; sr as usize * 3]);
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::SetPlaybackSpeed(speed), &mut events);
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);

    let block = 256usize;
    let total_blocks = (1.2 * f64::from(sr)) as usize / block;
    let onset_sample = (0.50 * f64::from(sr)) as usize;
    let mut pitch_points = Vec::new();
    for b in 0..total_blocks {
        let now_samples = b * block;
        let now_ns = (now_samples as f64 / f64::from(sr) * 1e9).round() as i64;
        let _ = ctrl.run_output_callback(block, Some(now_ns), Some(now_ns));
        let cap: Vec<f32> = (0..block)
            .map(|i| {
                let s_idx = now_samples + i;
                if s_idx >= onset_sample {
                    let t = (s_idx - onset_sample) as f64 / f64::from(sr);
                    (2.0 * std::f64::consts::PI * 220.0 * t).sin() as f32 * 0.45
                } else {
                    0.0
                }
            })
            .collect();
        ctrl.run_input_callback(&cap, Some(now_ns));
        events.clear();
        core.step(&mut events, false);
        pitch_points.extend(events.iter().filter_map(|ev| match ev {
            AudioEvent::PitchFrame(pt) => Some(*pt),
            _ => None,
        }));
    }

    let first_voiced_song_sec = pitch_points
        .iter()
        .find(|pt| pt.estimate.freq_hz.is_some())
        .map(|pt| pt.song_sec)
        .expect("expected detected voiced pitch frame");
    let shifter_delay_sec = core
        .timing_model()
        .expect("timing model")
        .components
        .pitch_shifter_delay_sec;
    OnsetReplay {
        first_voiced_song_sec,
        pitch_points,
        shifter_delay_sec,
    }
}

#[test]
fn slowed_voice_onset_maps_to_song_time_at_seventy_percent() {
    let full = run_onset_replay_at_speed(1.0);
    let slow = run_onset_replay_at_speed(0.7);
    assert!(full.shifter_delay_sec.abs() < f64::EPSILON);
    assert!(
        slow.shifter_delay_sec > 0.0,
        "0.7 speed engages the shifter"
    );

    // Same real onset; song time elapses at 0.7 and the shifter delay is real time.
    let expected = 0.7 * (full.first_voiced_song_sec - slow.shifter_delay_sec);
    let err_ms = (slow.first_voiced_song_sec - expected).abs() * 1_000.0;
    assert!(
        err_ms < 8.0,
        "slow onset {:.4}s, expected {expected:.4}s (full {:.4}s), err {err_ms:.2} ms",
        slow.first_voiced_song_sec,
        full.first_voiced_song_sec
    );
}

#[test]
fn pitch_points_carry_real_and_song_durations_at_speed() {
    let slow = run_onset_replay_at_speed(0.7);
    assert!(!slow.pitch_points.is_empty());
    for pt in &slow.pitch_points {
        assert!((pt.duration_sec - 0.010).abs() < 1e-12, "real duration");
        assert!(
            (pt.song_duration_sec - 0.007).abs() < 1e-12,
            "song duration {}",
            pt.song_duration_sec
        );
    }
}

fn latest_telemetry(events: &[AudioEvent]) -> Option<rusty_voice_audio::AudioTelemetry> {
    events.iter().rev().find_map(|ev| match ev {
        AudioEvent::Telemetry(t) => Some((**t).clone()),
        _ => None,
    })
}

#[test]
fn slowed_playback_presents_seven_tenths_of_a_song_second_per_real_second() {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 1024);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    let src = AudioSource::from_mono(sr, &vec![0.1_f32; sr as usize * 5]);
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(AudioCommand::SetPlaybackSpeed(0.7), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);

    let block = 256usize;
    let blocks = sr as usize / block; // one real second
    for b in 0..blocks {
        let ns = (b as i64 * block as i64) * 1_000_000_000 / i64::from(sr);
        let _ = ctrl.run_output_callback(block, Some(ns), Some(ns));
        events.clear();
        core.step(&mut events, false);
    }
    events.clear();
    core.step(&mut events, true);
    let t = latest_telemetry(&events).expect("telemetry");
    assert!((t.playback_speed - 0.7).abs() < 1e-12);
    assert!(
        (t.position_sec - 0.7).abs() < 0.02,
        "one real second at 0.7 should present ~0.7 song seconds, got {}",
        t.position_sec
    );
}

#[test]
fn speed_change_mid_pass_flushes_stale_frames_like_a_seek() {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 9600);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    let src = AudioSource::from_mono(sr, &vec![0.1_f32; sr as usize * 3]);
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);
    let gen_before = core
        .shared()
        .presented_generation_id
        .load(Ordering::Acquire);

    // Old-generation capture waiting in the input ring.
    ctrl.run_input_callback(&sine(440.0, sr, 0, 2048), Some(0));

    core.handle_command(AudioCommand::SetPlaybackSpeed(0.7), &mut events);
    let gen_after = core.shared().flush_below_generation.load(Ordering::Acquire);
    assert!(
        gen_after > gen_before,
        "speed change must start a new generation"
    );

    events.clear();
    core.step(&mut events, true);
    for ev in &events {
        if let AudioEvent::PitchFrame(pt) = ev {
            assert!(
                pt.generation_id >= gen_after,
                "stale generation {} leaked after speed change to {gen_after}",
                pt.generation_id
            );
        }
    }
    let t = latest_telemetry(&events).expect("telemetry");
    assert!((t.playback_speed - 0.7).abs() < 1e-12);

    // The deep ring had rendered ~0.2 s ahead; playback must resume from what was
    // presented (0 s), not skip forward to the render-ahead position.
    let _ = ctrl.run_output_callback(256, Some(5_000_000), Some(5_000_000));
    events.clear();
    core.step(&mut events, true);
    let t = latest_telemetry(&events).expect("telemetry");
    assert!(
        t.position_sec < 0.01,
        "speed change must not skip ahead, presented {}",
        t.position_sec
    );
}

#[test]
fn timing_rebuild_keeps_playback_speed_and_shifter_delay() {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 1024);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    let src = AudioSource::from_mono(sr, &vec![0.0_f32; sr as usize]);
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::SetPlaybackSpeed(0.7), &mut events);
    // Opening the microphone rebuilds the timing model.
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    let m = core.timing_model().expect("timing model");
    assert!((m.playback_speed() - 0.7).abs() < 1e-12);
    assert!(m.components.pitch_shifter_delay_sec > 0.0);

    core.handle_command(AudioCommand::SetPlaybackSpeed(1.0), &mut events);
    let m = core.timing_model().expect("timing model");
    assert!((m.playback_speed() - 1.0).abs() < 1e-12);
    assert!(m.components.pitch_shifter_delay_sec.abs() < f64::EPSILON);
}

#[test]
fn presented_song_time_within_a_render_block_advances_at_speed() {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 4096);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();

    let src = AudioSource::from_mono(sr, &vec![0.1_f32; sr as usize]);
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(AudioCommand::SetPlaybackSpeed(0.7), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);

    // A 128-frame callback ends mid-way through the worker's first render block.
    let _ = ctrl.run_output_callback(128, Some(0), Some(0));
    events.clear();
    core.step(&mut events, true);
    let t = latest_telemetry(&events).expect("telemetry");
    let expected = 127.0 * 0.7 / f64::from(sr);
    assert!(
        (t.position_sec - expected).abs() < 1e-9,
        "frame 127 at 0.7 speed is song {expected}, got {}",
        t.position_sec
    );
}

/// Runs 256-frame real-time callbacks from `*clock_frames` for up to `blocks`, stopping at
/// the first loop completion; returns the completed generation ids seen.
fn run_until_loop_completion(
    ctrl: &FakeBackendControl,
    core: &mut AudioWorkerCore<FakeAudioBackend>,
    clock_frames: &mut i64,
    blocks: usize,
) -> Vec<u64> {
    let block = 256_usize;
    let mut completions = Vec::new();
    for _ in 0..blocks {
        let ns = *clock_frames * 1_000_000_000 / i64::from(ctrl.out_sr);
        *clock_frames += block as i64;
        let _ = ctrl.run_output_callback(block, Some(ns), Some(ns));
        ctrl.run_input_callback(&vec![0.0_f32; block], Some(ns));
        let mut evs = Vec::new();
        core.step(&mut evs, false);
        completions.extend(evs.into_iter().filter_map(|e| match e {
            AudioEvent::LoopPassCompleted {
                completed_generation_id,
                ..
            } => Some(completed_generation_id),
            _ => None,
        }));
        if !completions.is_empty() {
            break;
        }
    }
    completions
}

#[test]
fn ladder_step_restart_replays_loop_from_its_start_at_the_new_speed() {
    let sr = 48_000_u32;
    let ctrl = FakeBackendControl::new(sr, sr, 4096);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();
    let mut clock = 0_i64;

    let src = AudioSource::from_mono(sr, &vec![0.1_f32; sr as usize * 3]);
    core.handle_command(AudioCommand::LoadSource(src), &mut events);
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    core.handle_command(
        AudioCommand::SetLoopRegion(Some(LoopRegion::from_seconds(1.0, 1.5, sr, true))),
        &mut events,
    );
    core.handle_command(AudioCommand::SetPlaybackSpeed(0.7), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);

    // First pass at 70%: 0.5 song s = 0.714 real s, plus capture latency.
    let first = run_until_loop_completion(&ctrl, &mut core, &mut clock, 300);
    assert_eq!(first.len(), 1, "first pass completes once");

    // What the controller sends on a ladder step.
    events.clear();
    core.handle_command(AudioCommand::SetPlaybackSpeed(0.8), &mut events);
    core.handle_command(AudioCommand::RestartPhrase, &mut events);
    let restart_generation = core.shared().flush_below_generation.load(Ordering::Acquire);
    core.step(&mut events, true);

    // The ring is still full of stale frames, so the first callback after the flush only
    // discards them; the worker then renders the restarted pass.
    for frames in [256_usize, 128] {
        let ns = clock * 1_000_000_000 / i64::from(sr);
        clock += frames as i64;
        let _ = ctrl.run_output_callback(frames, Some(ns), Some(ns));
        events.clear();
        core.step(&mut events, true);
    }
    let t = latest_telemetry(&events).expect("telemetry");
    let expected = 1.0 + 127.0 * 0.8 / f64::from(sr);
    assert!(
        (t.position_sec - expected).abs() < 1e-6,
        "restart presents the loop start at 80%: expected {expected}, got {}",
        t.position_sec
    );

    // No stale completion from the old pass; the new pass (0.625 real s) completes once.
    assert!(
        run_until_loop_completion(&ctrl, &mut core, &mut clock, 50).is_empty(),
        "no completion within 0.27 s of the restart"
    );
    let next = run_until_loop_completion(&ctrl, &mut core, &mut clock, 300);
    assert_eq!(next.len(), 1);
    assert!(
        next[0] >= restart_generation,
        "completion {} belongs to the restarted pass (>= {restart_generation})",
        next[0]
    );
}

// ---- Plan 14 Task 2: take audio ----

/// A core playing 3 s of silence with the microphone open, and no count-in.
fn playing_core(ctrl: &FakeBackendControl) -> AudioWorkerCore<FakeAudioBackend> {
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();
    let silence = AudioSource::from_mono(ctrl.out_sr, &vec![0.0; ctrl.out_sr as usize * 3]);
    for cmd in [
        AudioCommand::LoadSource(silence),
        AudioCommand::StartMicCapture,
        AudioCommand::SetCountIn(false),
        AudioCommand::Play,
    ] {
        core.handle_command(cmd, &mut events);
    }
    core.step(&mut events, false);
    core
}

/// Quiet samples numbered from `first`, so a test can tell which ones arrived.
fn numbered(first: usize, len: usize) -> Vec<f32> {
    (first..first + len).map(|i| i as f32 * 1e-6).collect()
}

fn feed_mic(
    ctrl: &FakeBackendControl,
    core: &mut AudioWorkerCore<FakeAudioBackend>,
    samples: &[f32],
) -> Vec<AudioEvent> {
    ctrl.run_input_callback(samples, Some(0));
    let mut events = Vec::new();
    for _ in 0..4 {
        core.step(&mut events, false);
    }
    events
}

/// Take audio as `(generation, first frame, samples)`.
fn take_audio(events: &[AudioEvent]) -> Vec<(u64, i64, Vec<f32>)> {
    events
        .iter()
        .filter_map(|e| match e {
            AudioEvent::TakeAudio {
                generation_id,
                start_frame,
                samples,
                sample_rate_hz,
            } => {
                assert_eq!(*sample_rate_hz, 44_100, "takes use the microphone's rate");
                Some((*generation_id, *start_frame, samples.clone()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn no_microphone_audio_leaves_the_worker_unless_recording() {
    let ctrl = FakeBackendControl::new(48_000, 44_100, 4096);
    let mut core = playing_core(&ctrl);
    let quiet = |core: &mut AudioWorkerCore<FakeAudioBackend>, cmd: Option<AudioCommand>| {
        if let Some(cmd) = cmd {
            core.handle_command(cmd, &mut Vec::new());
        }
        take_audio(&feed_mic(&ctrl, core, &numbered(0, 500))).is_empty()
    };

    assert!(quiet(&mut core, None), "off by default");
    assert!(!quiet(
        &mut core,
        Some(AudioCommand::SetTakeRecording(true))
    ));
    assert!(quiet(
        &mut core,
        Some(AudioCommand::SetMode(PracticeMode::ListenOnly))
    ));
    core.handle_command(AudioCommand::SetMode(PracticeMode::SingAlong), &mut vec![]);
    assert!(quiet(&mut core, Some(AudioCommand::Pause)));
    core.handle_command(AudioCommand::Play, &mut vec![]);
    assert!(quiet(
        &mut core,
        Some(AudioCommand::SetTakeRecording(false))
    ));
}

#[test]
fn recorded_audio_matches_the_microphone_and_skips_the_count_in() {
    let ctrl = FakeBackendControl::new(48_000, 44_100, 48_000 * 3);
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();
    let silence = AudioSource::from_mono(48_000, &vec![0.0; 48_000 * 3]);
    for cmd in [
        AudioCommand::SetTakeRecording(true),
        AudioCommand::LoadSource(silence),
        AudioCommand::StartMicCapture,
        AudioCommand::SetCountIn(true),
        AudioCommand::Play,
    ] {
        core.handle_command(cmd, &mut events);
    }
    let during_count_in = feed_mic(&ctrl, &mut core, &numbered(0, 500));
    assert!(take_audio(&during_count_in).is_empty());

    // Rendering has now passed the 2 s count-in.
    let sung = numbered(500, 3_000);
    let heard = take_audio(&feed_mic(&ctrl, &mut core, &sung));
    let samples: Vec<f32> = heard.iter().flat_map(|(_, _, s)| s.clone()).collect();
    assert_eq!(samples, sung);
    for pair in heard.windows(2) {
        assert_eq!(pair[1].1, pair[0].1 + pair[0].2.len() as i64);
    }
}

#[test]
fn take_audio_is_dropped_when_events_are_not_read() {
    let ctrl = FakeBackendControl::new(48_000, 44_100, 4096);
    let mut core = playing_core(&ctrl);
    core.handle_command(AudioCommand::SetTakeRecording(true), &mut Vec::new());

    core.set_event_backlog(MAX_TAKE_EVENT_BACKLOG + 1);
    let unread = feed_mic(&ctrl, &mut core, &numbered(0, 500));
    assert!(take_audio(&unread).is_empty());
    assert!(
        unread.iter().any(|e| matches!(e, AudioEvent::Telemetry(_))),
        "other events still flow"
    );

    core.set_event_backlog(0);
    let read = take_audio(&feed_mic(&ctrl, &mut core, &numbered(500, 500)));
    assert_eq!(
        read.first().map(|(_, _, s)| s[0]),
        Some(numbered(500, 1)[0])
    );
}

#[test]
fn a_playing_take_counts_as_a_reference_tone() {
    let ctrl = FakeBackendControl::new(48_000, 44_100, 4096);
    let mut core = playing_core(&ctrl);
    let mut events = Vec::new();
    core.handle_command(AudioCommand::Pause, &mut events);
    core.handle_command(
        AudioCommand::PlayTake {
            sample_rate_hz: 48_000,
            samples: vec![0.5; 48_000].into(),
        },
        &mut events,
    );
    core.step(&mut events, true);
    let t = latest_telemetry(&events).expect("telemetry");
    assert!(t.take_playing);
    assert!(t.reference_tone_active, "so warm-ups and range ignore it");
    assert!(!t.playing);

    core.handle_command(AudioCommand::StopTake, &mut events);
    core.step(&mut events, true);
    let t = latest_telemetry(&events).expect("telemetry");
    assert!(!t.take_playing && !t.reference_tone_active);
}

/// A tone, exercise or calibration needs the output to itself.
#[test]
fn a_tone_or_calibration_stops_a_take() {
    let ctrl = FakeBackendControl::new(48_000, 44_100, 4096);
    let mut core = playing_core(&ctrl);
    let mut events = Vec::new();
    core.handle_command(AudioCommand::Pause, &mut events);
    let tone = AudioCommand::TriggerReferenceTone {
        midi: 57.0,
        duration_sec: 0.5,
    };
    for (name, sound) in [
        ("reference tone", tone),
        ("test tone", AudioCommand::TriggerTestTone),
        ("calibration", AudioCommand::StartLoopbackCalibration),
    ] {
        core.handle_command(
            AudioCommand::PlayTake {
                sample_rate_hz: 48_000,
                samples: vec![0.5; 480_000].into(),
            },
            &mut events,
        );
        core.handle_command(sound, &mut events);
        core.step(&mut events, true);
        let t = latest_telemetry(&events).expect("telemetry");
        assert!(!t.take_playing, "{name}");
    }
}

// ---- Plan 15: flushing on pause, source replacement and reconnect ----

/// Playing a loud source, with a full output queue and unread microphone samples.
fn core_with_full_queues(ctrl: &FakeBackendControl) -> AudioWorkerCore<FakeAudioBackend> {
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();
    for cmd in [
        AudioCommand::LoadSource(level_source(ctrl.out_sr, 0.8)),
        AudioCommand::StartMicCapture,
        AudioCommand::SetCountIn(false),
        AudioCommand::SetMasterVolume(1.0),
        AudioCommand::Play,
    ] {
        core.handle_command(cmd, &mut events);
    }
    core.step(&mut events, false);
    assert!(ctrl.run_output_callback(256, Some(0), Some(0))[0] > 0.1);
    ctrl.run_input_callback(&sine(440.0, ctrl.in_sr, 0, 8192), Some(0));
    core
}

fn level_source(sr: u32, level: f32) -> AudioSource {
    AudioSource::from_mono(sr, &vec![level; sr as usize * 3])
}

/// No pitch from the 440 Hz sung before the change may be reported after it.
fn assert_no_stale_pitch(events: &[AudioEvent]) {
    assert!(
        !events.iter().any(|e| matches!(
            e,
            AudioEvent::PitchFrame(p) if p.estimate.freq_hz.is_some()
        )),
        "pitch sung before the change was reported after it"
    );
}

#[test]
fn pausing_silences_queued_audio_and_drops_unread_microphone_samples() {
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let mut core = core_with_full_queues(&ctrl);
    let mut events = Vec::new();
    core.handle_command(AudioCommand::Pause, &mut events);
    let heard = ctrl.run_output_callback(2048, Some(0), Some(0));
    assert!(heard.iter().all(|&s| s == 0.0));
    core.step(&mut events, true);
    assert_no_stale_pitch(&events);

    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);
    assert_no_stale_pitch(&events);
    assert!(peak_heard(&ctrl, &mut core) > 0.1, "the song resumes");
}

#[test]
fn replacing_the_source_discards_the_old_audio_and_microphone_samples() {
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let mut core = core_with_full_queues(&ctrl);
    let mut events = Vec::new();
    core.handle_command(
        AudioCommand::LoadSource(level_source(48_000, -0.8)),
        &mut events,
    );
    // The song stays silent, or plays the new source, from the moment it is replaced.
    let heard = ctrl.run_output_callback(2048, Some(0), Some(0));
    assert!(heard.iter().all(|&s| s <= 0.0), "the old source was heard");
    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);
    assert_no_stale_pitch(&events);
    let heard = ctrl.run_output_callback(2048, Some(0), Some(0));
    assert!(heard.iter().all(|&s| s <= 0.0), "the old source was heard");
    assert!(heard.iter().any(|&s| s < -0.1), "the new source plays");
}

/// PRD mandatory regression: unplug, then reconnect at a different sample rate.
#[test]
fn reconnecting_at_another_rate_starts_clean() {
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let mut core = core_with_full_queues(&ctrl);
    let mut events = Vec::new();
    core.shared().output_fault.store(true, Ordering::Release);
    core.step(&mut events, true);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AudioEvent::DeviceLost { .. }))
    );
    assert_no_stale_pitch(&events);

    ctrl.reopen_sr.store(44_100, Ordering::Release);
    events.clear();
    core.handle_command(
        AudioCommand::SelectOutputDevice { device_id: None },
        &mut events,
    );
    let signature = &core.timing_model().unwrap().signature;
    assert_eq!(signature.output_sample_rate_hz, 44_100);
    core.handle_command(AudioCommand::StartMicCapture, &mut events);
    core.step(&mut events, true);
    let telemetry = latest_telemetry(&events).unwrap();
    assert!(!telemetry.playing);
    assert!(!telemetry.monitoring_enabled);
    assert_eq!(telemetry.output_sample_rate_hz, 44_100);
    let heard = ctrl.run_output_callback(2048, Some(0), Some(0));
    assert!(heard.iter().all(|&s| s == 0.0));

    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, true);
    assert!(ctrl.run_output_callback(256, Some(0), Some(0))[0] > 0.1);
    let signature = core.timing_model().unwrap().signature.clone();
    assert_eq!(signature.output_sample_rate_hz, 44_100);
    assert_eq!(signature.input_sample_rate_hz, 44_100);
    assert_no_stale_pitch(&events);
}

/// Runs output blocks for half a second and returns the loudest sample heard.
fn peak_heard(ctrl: &FakeBackendControl, core: &mut AudioWorkerCore<FakeAudioBackend>) -> f32 {
    let mut events = Vec::new();
    let mut peak = 0.0_f32;
    for _ in 0..94 {
        core.step(&mut events, false);
        for s in ctrl.run_output_callback(256, Some(0), Some(0)) {
            peak = peak.max(s.abs());
        }
    }
    peak
}

/// Ways playback stops, other than the song ending.
fn stop_playback(
    how: &str,
    ctrl: &FakeBackendControl,
    core: &mut AudioWorkerCore<FakeAudioBackend>,
) {
    let mut events = Vec::new();
    match how {
        "pause" => core.handle_command(AudioCommand::Pause, &mut events),
        "output change" => core.handle_command(
            AudioCommand::SelectOutputDevice { device_id: None },
            &mut events,
        ),
        "device loss" => {
            core.handle_command(AudioCommand::SimulateDeviceLoss("x".into()), &mut events);
        }
        "overrun" => {
            core.shared().overrun_count.fetch_add(1, Ordering::Relaxed);
            core.step(&mut events, false);
        }
        "calibration" => {
            core.handle_command(AudioCommand::StartLoopbackCalibration, &mut events);
            for _ in 0..1_000 {
                core.step(&mut events, false);
                let _ = ctrl.run_output_callback(256, Some(0), Some(0));
                ctrl.run_input_callback(&[0.0; 256], Some(0));
                if events
                    .iter()
                    .any(|e| matches!(e, AudioEvent::CalibrationCompleted(_)))
                {
                    return;
                }
            }
            panic!("calibration did not finish");
        }
        other => unreachable!("{other}"),
    }
}

const STOPS: [&str; 5] = [
    "pause",
    "output change",
    "device loss",
    "overrun",
    "calibration",
];

/// AUD-01, PRA-04 and Plan 14: these sounds are mostly used while the song is stopped.
#[test]
fn tones_and_takes_are_heard_after_playback_stops() {
    for how in STOPS {
        for (name, sound) in [
            ("a test tone", AudioCommand::TriggerTestTone),
            (
                "a reference tone",
                AudioCommand::TriggerReferenceTone {
                    midi: 57.0,
                    duration_sec: 0.4,
                },
            ),
            (
                "a take",
                AudioCommand::PlayTake {
                    sample_rate_hz: 48_000,
                    samples: vec![0.5; 19_200].into(),
                },
            ),
        ] {
            let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
            let mut core = playing_core(&ctrl);
            stop_playback(how, &ctrl, &mut core);
            core.handle_command(sound, &mut Vec::new());
            let peak = peak_heard(&ctrl, &mut core);
            assert!(peak > 0.05, "{name} after {how} was silent");
        }
    }
}

/// Underruns are a release measurement, so a stopped song must not add to them.
#[test]
fn a_stopped_song_is_silent_and_adds_no_underruns() {
    for how in STOPS {
        let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        let mut core = core_with_full_queues(&ctrl);
        stop_playback(how, &ctrl, &mut core);
        // The first block may find the queue flushed and not yet refilled.
        let _ = ctrl.run_output_callback(256, Some(0), Some(0));
        core.step(&mut Vec::new(), false);
        let before = core.shared().underrun_count.load(Ordering::Relaxed);
        assert_eq!(peak_heard(&ctrl, &mut core), 0.0, "{how}");
        let after = core.shared().underrun_count.load(Ordering::Relaxed);
        assert_eq!(after, before, "{how}");
    }
}

/// The queue holds several passes of a short loop; all of them must go.
#[test]
fn stopping_a_short_loop_silences_every_queued_pass() {
    for how in ["pause", "device loss", "overrun"] {
        let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        let mut core = core_with_full_queues(&ctrl);
        let mut events = Vec::new();
        let region = LoopRegion::from_seconds(0.0, 0.05, 48_000, true);
        core.handle_command(AudioCommand::SetLoopRegion(Some(region)), &mut events);
        core.handle_command(AudioCommand::RestartPhrase, &mut events);
        core.step(&mut events, false);
        assert!(ctrl.run_output_callback(256, Some(0), Some(0))[0] > 0.1);
        // The flushed frames have gone, so this fills the queue with the loop.
        core.step(&mut events, false);
        stop_playback(how, &ctrl, &mut core);
        assert_eq!(peak_heard(&ctrl, &mut core), 0.0, "{how}");
    }
}

/// AUD-03: a route whose buffer size is not known is not the route that has 256 frames.
#[test]
fn a_calibration_for_256_frames_is_refused_when_the_size_is_unknown() {
    let calibrated_after = |buffer_frames| {
        let mut ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        ctrl.buffer_frames = buffer_frames;
        let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl });
        let mut events = Vec::new();
        core.handle_command(AudioCommand::StartMicCapture, &mut events);
        let mut signature = core.timing_model().unwrap().signature.clone();
        assert_eq!(signature.input_buffer_frames, buffer_frames);
        assert_eq!(signature.output_buffer_frames, buffer_frames);

        signature.input_buffer_frames = Some(256);
        signature.output_buffer_frames = Some(256);
        core.handle_command(
            AudioCommand::ApplyCalibration {
                signature,
                measured_offset_sec: 0.042,
                manual_offset_sec: 0.0,
            },
            &mut events,
        );
        core.timing_model().unwrap().calibrated
    };
    assert!(calibrated_after(Some(256)));
    assert!(!calibrated_after(None));
}

// ---- Plan 27: a stopped song goes on from what was heard ----

/// 3 s in which every sample tells its own number: see [`heard`].
fn numbered_source(sr: u32) -> AudioSource {
    AudioSource::from_mono(sr, &numbered(0, sr as usize * 3))
}

/// The numbers of the source samples heard in one output block, without silence. Between
/// two samples, when the rates differ, they are fractions.
fn heard(ctrl: &FakeBackendControl) -> Vec<f64> {
    let block = ctrl.run_output_callback(256, Some(0), Some(0));
    let left = block.iter().step_by(2).filter(|s| **s != 0.0);
    left.map(|s| f64::from(*s) * 1e6).collect()
}

/// A core that has played `source` for `blocks` output blocks, the last of which the
/// worker has not looked at yet, with the queue full as in the app.
fn playing_for(
    ctrl: &FakeBackendControl,
    setup: Vec<AudioCommand>,
    source: AudioSource,
    blocks: usize,
) -> (AudioWorkerCore<FakeAudioBackend>, Vec<f64>) {
    let mut core = AudioWorkerCore::new(FakeAudioBackend { ctrl: ctrl.clone() });
    let mut events = Vec::new();
    core.handle_command(AudioCommand::LoadSource(source), &mut events);
    for cmd in [
        AudioCommand::StartMicCapture,
        AudioCommand::SetCountIn(false),
        AudioCommand::SetMasterVolume(1.0),
    ]
    .into_iter()
    .chain(setup)
    .chain([AudioCommand::Play])
    {
        core.handle_command(cmd, &mut events);
    }
    let mut all = Vec::new();
    for _ in 0..blocks {
        core.step(&mut events, false);
        all.extend(heard(ctrl));
    }
    (core, all)
}

/// Plays on and returns the samples heard in the next `blocks` output blocks.
fn play_on(
    ctrl: &FakeBackendControl,
    core: &mut AudioWorkerCore<FakeAudioBackend>,
    blocks: usize,
) -> Vec<f64> {
    let mut events = Vec::new();
    core.handle_command(AudioCommand::Play, &mut events);
    let mut all = Vec::new();
    for _ in 0..blocks {
        core.step(&mut events, false);
        all.extend(heard(ctrl));
    }
    all
}

/// What is heard after a stop starts one step after what was heard before it.
fn assert_goes_on(name: &str, before: &[f64], after: &[f64], step: f64) {
    let skipped = after[0] - before.last().unwrap() - step;
    assert!(skipped.abs() < 0.1, "{name}: {skipped} samples skipped");
}

#[test]
fn a_stopped_song_goes_on_with_the_next_sample() {
    for how in STOPS {
        for rate in [48_000, 44_100] {
            let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
            let (mut core, before) = playing_for(&ctrl, vec![], numbered_source(rate), 100);
            stop_playback(how, &ctrl, &mut core);
            let after = play_on(&ctrl, &mut core, 4);
            assert_goes_on(how, &before, &after, f64::from(rate) / 48_000.0);
        }
    }
}

/// The last fifth of a second is queued when the song itself has already ended.
#[test]
fn a_song_stopped_just_before_its_end_still_plays_the_rest() {
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let source = AudioSource::from_mono(48_000, &numbered(0, 24_000));
    let (mut core, before) = playing_for(&ctrl, vec![], source, 80);
    let mut events = Vec::new();
    core.step(&mut events, true);
    let queued = 80 * 256 + 9600;
    assert!(queued > 24_000, "all is queued");
    let playing = |events: &[AudioEvent]| latest_telemetry(events).unwrap().playing;
    assert!(playing(&events), "the end is still to be heard");
    core.handle_command(AudioCommand::Pause, &mut events);
    core.step(&mut events, true);
    assert!(!playing(&events), "stopped at once");
    let after = play_on(&ctrl, &mut core, 40);
    assert_goes_on("near the end", &before, &after, 1.0);
    assert_eq!(after.last().unwrap().round(), 23_999.0);
}

/// Losing a device and choosing another stops the song twice.
#[test]
fn stopping_again_or_after_a_seek_does_not_move_the_song() {
    for speed in [1.0, 0.7] {
        let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        let setup = vec![AudioCommand::SetPlaybackSpeed(speed)];
        let (mut core, _) = playing_for(&ctrl, setup, numbered_source(48_000), 100);
        let position_after = |core: &mut AudioWorkerCore<_>, cmds: Vec<AudioCommand>| {
            let mut events = Vec::new();
            for cmd in cmds {
                core.handle_command(cmd, &mut events);
            }
            core.step(&mut events, true);
            latest_telemetry(&events).unwrap().position_sec
        };
        let first = position_after(&mut core, vec![AudioCommand::Pause]);
        // The pitch shifter, used only when slowed, held back 1,536 samples.
        let held_back = if speed < 1.0 { 1_536.0 } else { 0.0 };
        let heard_sec = (100.0 * 256.0 - held_back) * speed / 48_000.0;
        assert!((first - heard_sec).abs() < 1e-9, "{first}, not {heard_sec}");
        let lost = AudioCommand::SimulateDeviceLoss("x".into());
        let chosen = AudioCommand::SelectOutputDevice { device_id: None };
        let again = position_after(&mut core, vec![AudioCommand::Pause, lost, chosen]);
        assert_eq!(again, first, "stopped again, speed {speed}");
        let played = position_after(&mut core, vec![AudioCommand::Play, AudioCommand::Pause]);
        assert_eq!(played, first, "nothing heard in between, speed {speed}");
        let moved = vec![AudioCommand::SeekSeconds(1.5), AudioCommand::Pause];
        assert_eq!(position_after(&mut core, moved), 1.5, "speed {speed}");
    }
}

/// Song audio is queued behind the clicks, so stopping must not skip that either.
#[test]
fn a_song_stopped_in_the_count_in_starts_where_it_would_have() {
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let setup = vec![
        AudioCommand::SeekSeconds(1.0),
        AudioCommand::SetCountIn(true),
    ];
    // 2 s are 375 blocks; the queue holds 36 more.
    let (mut core, _) = playing_for(&ctrl, setup, numbered_source(48_000), 370);
    let mut events = Vec::new();
    core.handle_command(AudioCommand::Pause, &mut events);
    core.handle_command(AudioCommand::SetCountIn(false), &mut events);
    assert_eq!(play_on(&ctrl, &mut core, 2)[0].round(), 48_000.0);
}

/// The queue holds later passes, and the last sample heard may be the loop's last.
#[test]
fn a_stopped_loop_goes_on_in_the_same_pass() {
    // Loops of 2,400 samples end within a block, those of 2,560 with one.
    for (length, blocks, from) in [
        (2_400, 27, 0),
        (2_400, 30, 0),
        (2_560, 25, 0),
        (2_560, 30, 0),
        // Started late in the loop, then heard from its start.
        (2_400, 6, 1_200),
    ] {
        let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        let start = 48_000;
        let region = LoopRegion {
            start_frame: start,
            end_frame: start + length,
            sample_rate_hz: 48_000,
            enabled: true,
        };
        let setup = vec![
            AudioCommand::SetLoopRegion(Some(region)),
            AudioCommand::SeekSeconds((start + from) as f64 / 48_000.0),
        ];
        let (mut core, before) = playing_for(&ctrl, setup, numbered_source(48_000), blocks);
        core.handle_command(AudioCommand::Pause, &mut Vec::new());
        let after = play_on(&ctrl, &mut core, 2);
        let last = before.last().unwrap().round() as i64;
        let next = (last + 1 - start) % length + start;
        assert_eq!(
            after[0].round() as i64,
            next,
            "{length} samples, {blocks} blocks"
        );
    }
}

/// A loop that is switched off has no say in where the song goes on.
#[test]
fn a_song_stopped_where_a_disabled_loop_ends_goes_on_past_it() {
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let region = LoopRegion {
        start_frame: 1_000,
        end_frame: 100 * 256,
        sample_rate_hz: 48_000,
        enabled: false,
    };
    let setup = vec![AudioCommand::SetLoopRegion(Some(region))];
    let (mut core, before) = playing_for(&ctrl, setup, numbered_source(48_000), 100);
    core.handle_command(AudioCommand::Pause, &mut Vec::new());
    let after = play_on(&ctrl, &mut core, 2);
    assert_goes_on("disabled loop", &before, &after, 1.0);
}

/// The pitch shifter holds back about 32 ms, which it forgets when the song stops.
#[test]
fn slowed_song_audio_held_back_by_the_pitch_shifter_is_heard_after_a_pause() {
    let sr = 48_000_usize;
    let peak = |block: &[f32]| block.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
    // Where the song is when it stops, and with it a burst that has not come out yet.
    let blocks = 100;
    let stops_at = (blocks as f64 * 256.0 * 0.7) as usize;
    let mut mono = vec![0.0; sr];
    let burst = sine(440.0, 48_000, 0, 480);
    mono[stops_at - 520..stops_at - 40].copy_from_slice(&burst);
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let setup = vec![AudioCommand::SetPlaybackSpeed(0.7)];
    let source = AudioSource::from_mono(48_000, &mono);
    let (mut core, before) = playing_for(&ctrl, setup, source, blocks);
    assert!(before.iter().all(|n| n.abs() < 20_000.0), "heard too early");
    let mut events = Vec::new();
    core.handle_command(AudioCommand::Pause, &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    let mut loudest = 0.0_f32;
    for _ in 0..40 {
        core.step(&mut events, false);
        loudest = loudest.max(peak(&ctrl.run_output_callback(256, Some(0), Some(0))));
    }
    assert!(loudest > 0.1, "the burst was lost, loudest {loudest}");
}

// ---- Plan 28: every finished loop pass is reported ----

/// What the worker reported while a loop played, for an app that keeps only the pitch
/// frames of the generation it was last told about.
#[derive(Default)]
struct LoopReplay {
    clock_frames: i64,
    position_sec: f64,
    /// How often the position heard went back.
    wraps: usize,
    generation: u64,
    kept_pitch_frames: usize,
    /// Song time of the last of them.
    sung_sec: f64,
    /// The completed generation, the generation the app was in, and what it had kept.
    passes: Vec<(u64, u64, usize)>,
}

impl LoopReplay {
    /// Plays `frames` in real time, with the microphone open.
    fn play(
        &mut self,
        ctrl: &FakeBackendControl,
        core: &mut AudioWorkerCore<FakeAudioBackend>,
        frames: usize,
    ) {
        let block = 256_usize;
        for _ in 0..frames.div_ceil(block) {
            let ns = self.clock_frames * 1_000_000_000 / i64::from(ctrl.out_sr);
            self.clock_frames += block as i64;
            let _ = ctrl.run_output_callback(block, Some(ns), Some(ns));
            ctrl.run_input_callback(&vec![0.0_f32; block], Some(ns));
            let mut events = Vec::new();
            core.step(&mut events, true);
            for event in events {
                match event {
                    AudioEvent::Telemetry(t) => {
                        self.wraps += usize::from(t.position_sec < self.position_sec);
                        self.position_sec = t.position_sec;
                        self.enter(t.generation_id);
                    }
                    AudioEvent::PitchFrame(p) if p.generation_id == self.generation => {
                        self.kept_pitch_frames += 1;
                        self.sung_sec = p.song_sec;
                    }
                    AudioEvent::LoopPassCompleted {
                        completed_generation_id,
                        new_generation_id,
                    } => {
                        let kept = self.kept_pitch_frames;
                        self.passes
                            .push((completed_generation_id, self.generation, kept));
                        self.enter(new_generation_id);
                    }
                    _ => {}
                }
            }
        }
    }

    fn enter(&mut self, generation: u64) {
        if generation != self.generation {
            self.generation = generation;
            self.kept_pitch_frames = 0;
        }
    }

    /// Every pass that was heard to its end can be scored, with nearly all of its singing.
    fn assert_all_scored(&self, name: &str, real_sec: f64) {
        assert_eq!(self.passes.len(), self.wraps, "{name}: passes reported");
        for (i, (completed, current, kept)) in self.passes.iter().enumerate() {
            assert_eq!(completed, current, "{name}: generation of pass {i}");
            // A pitch frame every 10 ms. The first pass also waits for the first window.
            let expected = (real_sec - if i == 0 { 0.05 } else { 0.02 }) * 100.0;
            assert!(*kept as f64 > expected, "{name}: pass {i} kept {kept}");
        }
    }
}

fn loop_of(start_frame: i64, frames: i64, sample_rate_hz: u32) -> LoopRegion {
    LoopRegion {
        start_frame,
        end_frame: start_frame + frames,
        sample_rate_hz,
        enabled: true,
    }
}

#[test]
fn every_finished_loop_pass_is_reported_whatever_its_length() {
    for (rate, frames, speed) in [
        (48_000, 51_200, 1.0), // whole render blocks of 512 frames
        (48_000, 25_600, 1.0),
        (48_000, 48_000, 1.0),
        (48_000, 384_000, 1.0), // the 8 s that `Loop A–B` starts with
        (48_000, 48_001, 1.0),
        (44_100, 44_100, 1.0),
        (44_100, 47_040, 1.0), // 51,200 frames at 48 kHz
        (48_000, 25_600, 0.5),
        (48_000, 30_000, 0.7),
    ] {
        let name = format!("{frames} samples of {rate} Hz at {speed}");
        let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        let source = AudioSource::from_mono(rate, &vec![0.1; frames as usize + 2_000]);
        let setup = vec![
            AudioCommand::SetPlaybackSpeed(speed),
            AudioCommand::SetLoopRegion(Some(loop_of(1_000, frames, rate))),
        ];
        let (mut core, _) = playing_for(&ctrl, setup, source, 0);
        core.step(&mut Vec::new(), false);

        let real_sec = frames as f64 / f64::from(rate) / speed;
        let mut replay = LoopReplay::default();
        // Four passes, and long enough after them for the last report, but not a fifth.
        let frames_heard = (real_sec * 4.0 * 48_000.0) as usize + 19_200;
        replay.play(&ctrl, &mut core, frames_heard);
        assert_eq!(replay.wraps, 4, "{name}: passes heard");
        replay.assert_all_scored(&name, real_sec);
    }
}

/// Dragging a loop over a part already played moves the song back to its start.
#[test]
fn the_first_pass_of_a_loop_set_behind_the_song_is_scored() {
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let (mut core, _) = playing_for(&ctrl, vec![], level_source(48_000, 0.1), 0);
    core.step(&mut Vec::new(), false);
    let mut replay = LoopReplay::default();
    replay.play(&ctrl, &mut core, 96_000);

    let region = Some(loop_of(10_000, 30_000, 48_000));
    core.handle_command(AudioCommand::SetLoopRegion(region), &mut Vec::new());
    replay.play(&ctrl, &mut core, 9_600 + 3 * 30_000 + 14_400);

    assert_eq!(replay.wraps, 4, "once back to the loop, then three passes");
    replay.wraps -= 1; // The song before the loop was no pass.
    replay.assert_all_scored("loop behind", 0.625);
}

/// The app ends its loops with the song at the latest (Plan 49).
#[test]
fn a_loop_that_ends_with_the_song_goes_round() {
    for (rate, speed) in [(48_000, 1.0), (44_100, 1.0), (48_000, 0.7)] {
        let name = format!("{rate} Hz at {speed}");
        let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        let frames = i64::from(rate);
        let source = AudioSource::from_mono(rate, &vec![0.1; 1_000 + rate as usize]);
        let setup = vec![
            AudioCommand::SetPlaybackSpeed(speed),
            AudioCommand::SetLoopRegion(Some(loop_of(1_000, frames, rate))),
        ];
        let (mut core, _) = playing_for(&ctrl, setup, source, 0);
        core.step(&mut Vec::new(), false);
        let mut replay = LoopReplay::default();
        replay.play(&ctrl, &mut core, (4.0 / speed * 48_000.0) as usize + 19_200);
        assert_eq!(replay.wraps, 4, "{name}: passes heard");
        replay.assert_all_scored(&name, 1.0 / speed);
    }
}

/// The playhead stands at the end of the song, which is also where the loop ends.
#[test]
fn a_song_played_to_its_end_can_be_looped() {
    let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
    let source = AudioSource::from_mono(48_000, &vec![0.1; 48_000]);
    // The microphone delivers nothing, so the wait for the last singing runs out.
    let (mut core, _) = playing_for(&ctrl, vec![], source, 2 * 48_000 / 256 + 40);
    let mut events = Vec::new();
    core.step(&mut events, true);
    let ended = latest_telemetry(&events).unwrap();
    assert!(!ended.playing);
    assert!(ended.position_sec > 0.999, "{ended:?}");

    let region = Some(loop_of(9_600, 38_400, 48_000));
    core.handle_command(AudioCommand::SetLoopRegion(region), &mut events);
    core.handle_command(AudioCommand::Play, &mut events);
    core.step(&mut events, false);
    let mut replay = LoopReplay::default();
    replay.play(&ctrl, &mut core, 4 * 38_400 + 19_200);
    assert_eq!(replay.wraps, 4);
    replay.assert_all_scored("after the end", 0.8);
}

// ---- Plan 50: every loop pass keeps its last singing ----

/// A singer who follows a loop of 2 s that starts at 1 s: 220 Hz in its first half, and
/// 330 Hz in its second. The voice reaches the app `delay_sec` after the song is heard.
struct LateSinger {
    delay_sec: f64,
    speed: f64,
    mic_rate: u32,
    block: usize,
    loop_sec: f64,
    /// Whether the devices tell when sound is played and captured.
    timestamps: bool,
}

impl Default for LateSinger {
    fn default() -> Self {
        Self {
            delay_sec: 0.0,
            speed: 1.0,
            mic_rate: 48_000,
            block: 256,
            loop_sec: 2.0,
            timestamps: true,
        }
    }
}

/// What an app keeps of one finished pass: it ignores all but the generation it is in.
#[derive(Default)]
struct KeptPass {
    pitch: Vec<rusty_voice_audio::LivePitchPoint>,
    /// First capture frame and samples of each piece of the recording.
    take: Vec<(i64, Vec<f32>)>,
}

impl LateSinger {
    /// Sings `passes` passes, and returns those reported as finished.
    fn sing(&self, passes: usize) -> Vec<KeptPass> {
        let ctrl = FakeBackendControl::new(48_000, self.mic_rate, 9600);
        let loop_frames = (self.loop_sec * 48_000.0) as i64;
        let setup = vec![
            AudioCommand::SetPlaybackSpeed(self.speed),
            AudioCommand::SetManualOffsetMs(self.delay_sec * 1_000.0),
            AudioCommand::SetTakeRecording(true),
            AudioCommand::SetLoopRegion(Some(loop_of(48_000, loop_frames, 48_000))),
        ];
        let source = AudioSource::from_mono(48_000, &vec![0.1; 48_000 * 4]);
        let (mut core, _) = playing_for(&ctrl, setup, source, 0);
        let mut first = Vec::new();
        core.step(&mut first, true);
        let mut generation = latest_telemetry(&first).unwrap().generation_id;
        let shifter_sec = core
            .timing_model()
            .unwrap()
            .components
            .pitch_shifter_delay_sec;

        let real_sec = passes as f64 * self.loop_sec / self.speed + self.delay_sec + 0.2;
        let (mut finished, mut pass) = (Vec::new(), KeptPass::default());
        // The microphone is already open when the song starts.
        let block_ns = self.block as i64 * 1_000_000_000 / 48_000;
        let silence = vec![0.0; self.block * self.mic_rate as usize / 48_000];
        ctrl.run_input_callback(&silence, self.timestamps.then_some(-block_ns));
        let mut sung = 0_usize;
        for b in 0..(real_sec * 48_000.0) as usize / self.block {
            let ns = (b * self.block) as i64 * 1_000_000_000 / 48_000;
            let ns = self.timestamps.then_some(ns);
            let _ = ctrl.run_output_callback(self.block, ns, ns);
            let mut events = Vec::new();
            core.step(&mut events, true);
            let until = (b + 1) * self.block * self.mic_rate as usize / 48_000;
            let voice: Vec<f32> = (sung..until)
                .map(|i| {
                    let sec = i as f64 / f64::from(self.mic_rate) - self.delay_sec - shifter_sec;
                    self.voice(sec)
                })
                .collect();
            sung = until;
            ctrl.run_input_callback(&voice, ns);
            for _ in 0..self.block.div_ceil(256) {
                core.step(&mut events, true);
            }
            for event in events {
                match event {
                    AudioEvent::Telemetry(t) if t.generation_id != generation => {
                        generation = t.generation_id;
                        pass = KeptPass::default();
                    }
                    AudioEvent::PitchFrame(p) if p.generation_id == generation => {
                        pass.pitch.push(p);
                    }
                    AudioEvent::TakeAudio {
                        generation_id,
                        start_frame,
                        samples,
                        ..
                    } if generation_id == generation => pass.take.push((start_frame, samples)),
                    AudioEvent::LoopPassCompleted {
                        completed_generation_id,
                        new_generation_id,
                    } => {
                        assert_eq!(completed_generation_id, generation);
                        generation = new_generation_id;
                        finished.push(std::mem::take(&mut pass));
                    }
                    AudioEvent::StreamDiscontinuity { reason, .. } => panic!("{reason}"),
                    _ => {}
                }
            }
        }
        finished
    }

    /// The voice `sec` after the song started.
    fn voice(&self, sec: f64) -> f32 {
        if sec < 0.0 {
            return 0.0;
        }
        let hz = self.note_at(1.0 + (sec * self.speed) % self.loop_sec);
        (2.0 * std::f64::consts::PI * hz * sec).sin() as f32 * 0.45
    }

    fn note_at(&self, song_sec: f64) -> f64 {
        if song_sec < 1.0 + self.loop_sec / 2.0 {
            220.0
        } else {
            330.0
        }
    }
}

#[test]
fn a_loop_pass_keeps_all_its_singing_however_late_it_arrives() {
    let cases = [0.0, 0.03, 0.1, 0.2, 0.3, 0.5].map(|delay_sec| LateSinger {
        delay_sec,
        ..LateSinger::default()
    });
    let others = [
        LateSinger {
            delay_sec: 0.2,
            speed: 0.7,
            ..LateSinger::default()
        },
        LateSinger {
            delay_sec: 0.2,
            mic_rate: 44_100,
            ..LateSinger::default()
        },
        LateSinger {
            delay_sec: 0.2,
            block: 2_048,
            ..LateSinger::default()
        },
        LateSinger {
            delay_sec: 0.2,
            timestamps: false,
            ..LateSinger::default()
        },
    ];
    for singer in cases.into_iter().chain(others) {
        let name = format!(
            "{} s late at {}, {} Hz, blocks of {}, timestamps {}",
            singer.delay_sec, singer.speed, singer.mic_rate, singer.block, singer.timestamps
        );
        let passes = singer.sing(4);
        assert_eq!(passes.len(), 4, "{name}");
        // The first pass starts with the song, and has nothing before it to be confused with.
        for (i, pass) in passes.iter().enumerate().skip(1) {
            let name = format!("{name}, pass {i}");
            let (first, last) = (pass.pitch[0].song_sec, pass.pitch.last().unwrap().song_sec);
            let edge = 0.02 + if singer.block > 256 { 0.03 } else { 0.0 };
            assert!(
                (1.0 - 0.001..1.0 + edge).contains(&first),
                "{name}: from {first}"
            );
            assert!(
                (3.0 - edge..3.0 + 0.001).contains(&last),
                "{name}: to {last}"
            );
            let step = 0.010 * singer.speed;
            for pair in pass.pitch.windows(2) {
                let gap = pair[1].song_sec - pair[0].song_sec;
                assert!((gap - step).abs() < 0.004, "{name}: {pair:?}");
            }
            // Without timestamps, the blocks are only known to the nearest one.
            if singer.timestamps {
                let heard = || {
                    let pitched = |p: &rusty_voice_audio::LivePitchPoint| {
                        Some((p.song_sec, p.estimate.freq_hz? > 275.0))
                    };
                    pass.pitch.iter().filter_map(pitched)
                };
                let (last_low, _) = heard().rfind(|(sec, high)| *sec < 2.5 && !high).unwrap();
                let (first_high, _) = heard().find(|(sec, high)| *sec > 1.5 && *high).unwrap();
                let change = (last_low + first_high) / 2.0;
                assert!((change - 2.0).abs() < 0.010, "{name}: changed at {change}");
            }
            // Between the notes the window hears both.
            for p in &pass.pitch {
                let sung = singer.note_at(p.song_sec);
                let near_change = [1.0, 2.0, 3.0]
                    .iter()
                    .any(|at| (p.song_sec - at).abs() < 0.06);
                assert!(
                    near_change || p.estimate.freq_hz.is_some_and(|hz| (hz - sung).abs() < 5.0),
                    "{name}: {p:?}, sung {sung}"
                );
            }
        }
    }
}

#[test]
fn the_recording_of_a_loop_pass_ends_where_its_singing_does() {
    for (delay_sec, block) in [(0.0, 256), (0.2, 256), (0.2, 2_048)] {
        let singer = LateSinger {
            delay_sec,
            block,
            ..LateSinger::default()
        };
        let name = format!("{delay_sec} s late, blocks of {block}");
        let passes = singer.sing(4);
        assert_eq!(passes.len(), 4, "{name}");
        let mut next = 0;
        for (i, pass) in passes.iter().enumerate() {
            // No sample is lost, or in two recordings.
            for (start, samples) in &pass.take {
                assert_eq!(*start, next, "{name}: pass {i}");
                next += samples.len() as i64;
            }
            // When the end of the pass was sung. Blocks are not split, which costs a little.
            let start = block as i64 + (delay_sec * 48_000.0) as i64;
            let end = start + (i + 1) as i64 * 96_000;
            assert!(
                (next - end).abs() < 200,
                "{name}: pass {i} ends at {next}, not {end}"
            );
        }
    }
}

/// The samples of a new microphone are counted from 0 again, so the wait for the last
/// singing of a pass cannot be measured with them.
#[test]
fn a_new_microphone_does_not_hold_up_a_finished_pass() {
    for silent_passes in [0, 3] {
        let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        let region = Some(loop_of(48_000, 48_000, 48_000));
        let setup = vec![
            AudioCommand::SetManualOffsetMs(200.0),
            AudioCommand::SetLoopRegion(region),
        ];
        let (mut core, _) = playing_for(&ctrl, setup, level_source(48_000, 0.1), 0);
        core.step(&mut Vec::new(), false);
        let mut replay = LoopReplay::default();
        // Just past the end of the first pass, before its last singing has arrived.
        replay.play(&ctrl, &mut core, 48_000 + 1_024);
        assert_eq!((replay.wraps, replay.passes.len()), (1, 0));

        if silent_passes > 0 {
            core.handle_command(AudioCommand::StopMicCapture, &mut Vec::new());
            for _ in 0..silent_passes * 48_000 / 256 {
                let ns = replay.clock_frames * 1_000_000_000 / 48_000;
                replay.clock_frames += 256;
                let _ = ctrl.run_output_callback(256, Some(ns), Some(ns));
                core.step(&mut Vec::new(), false);
            }
            core.handle_command(AudioCommand::StartMicCapture, &mut Vec::new());
        } else {
            let other = AudioCommand::SelectInputDevice {
                device_id: Some("Other Mic".into()),
                channel: 0,
            };
            core.handle_command(other, &mut Vec::new());
        }
        replay.play(&ctrl, &mut core, 4_800);
        assert_eq!(replay.passes.len(), 1, "reported within 0.1 s");
        replay.play(&ctrl, &mut core, 14_400);
        // The delay, and half a window of 2,048 samples.
        let expected = replay.position_sec - 0.2 - 1_024.0 / 48_000.0;
        let error = (replay.sung_sec - expected).abs();
        assert!(error < 0.015, "sung {}, not {expected}", replay.sung_sec);
        replay.play(&ctrl, &mut core, 2 * 48_000);
        assert_eq!(replay.passes.len(), 3);
        // The pass after the change is whole, and in the app's own generation.
        let (completed, current, kept) = replay.passes[2];
        assert_eq!(completed, current);
        assert!(kept >= 98, "kept {kept}");
    }
}

/// A loop can be shorter than the delay. The passes that are reported are whole.
#[test]
fn a_loop_shorter_than_the_delay_still_gives_whole_passes() {
    let singer = LateSinger {
        delay_sec: 0.5,
        loop_sec: 0.4,
        ..LateSinger::default()
    };
    let passes = singer.sing(12);
    assert!(passes.len() >= 6, "{} passes", passes.len());
    for (i, pass) in passes.iter().enumerate().skip(1) {
        let inside = |p: &&rusty_voice_audio::LivePitchPoint| (1.0..1.4).contains(&p.song_sec);
        let kept = pass.pitch.iter().filter(inside).count();
        assert!(kept >= 38, "pass {i} kept {kept}");
    }
}

/// A callback may be marking its samples while the song is moved.
#[test]
fn samples_from_before_a_seek_that_arrive_after_it_are_dropped() {
    let sung_after = |late: usize| {
        let ctrl = FakeBackendControl::new(48_000, 48_000, 4096);
        let mut core = playing_core(&ctrl);
        let before = core
            .shared()
            .presented_generation_id
            .load(Ordering::Acquire);
        feed_mic(&ctrl, &mut core, &[0.0; 256]);
        core.handle_command(AudioCommand::SeekSeconds(1.0), &mut Vec::new());
        core.step(&mut Vec::new(), false);
        for sample in sine(440.0, 48_000, 0, late) {
            let mut input = ctrl.input_end.lock().unwrap();
            let input = input.as_mut().unwrap();
            let frame = input
                .shared
                .input_captured_frames
                .fetch_add(1, Ordering::AcqRel);
            let late = CapturedSample {
                sample,
                generation_id: before,
                capture_frame: frame as i64,
                capture_ns: Some(0),
            };
            input.producer.push(late).unwrap();
        }
        let mut events = Vec::new();
        // The first of these only discards what was queued before the seek.
        for _ in 0..2 {
            let _ = ctrl.run_output_callback(256, Some(0), Some(0));
            core.step(&mut events, false);
        }
        ctrl.run_input_callback(&sine(220.0, 48_000, 0, 4_096), Some(0));
        for _ in 0..4 {
            core.step(&mut events, false);
        }
        let pitch = events.iter().filter_map(|e| match e {
            AudioEvent::PitchFrame(p) => Some((p.song_sec, p.estimate.freq_hz.unwrap())),
            _ => None,
        });
        pitch.collect::<Vec<_>>()
    };
    let (clean, late) = (sung_after(0), sung_after(1_500));
    assert!(clean[0].0 > 0.9, "{clean:?}");
    assert_eq!(clean.len(), late.len());
    for (a, b) in clean.iter().zip(&late) {
        assert!((b.1 - 220.0).abs() < 3.0, "{late:?}");
        assert!((a.0 - b.0).abs() < 0.001, "{clean:?} {late:?}");
    }
}

// ---- Plan 51: a song is scored to its end ----

/// A song of 3 s that is sung to its end, as the app is told of it.
struct SongReplay {
    ctrl: FakeBackendControl,
    core: AudioWorkerCore<FakeAudioBackend>,
    block: usize,
    clock_frames: i64,
    /// Output frame at which the end of the song is heard.
    end_frame: i64,
    /// Song times of the frames that count, for as long as the song is reported to play.
    scored: Vec<f64>,
    take_frames: usize,
    /// Output frame and song time at which the app learns that the song stopped.
    stopped: Option<(i64, f64)>,
    interrupted: bool,
}

impl SongReplay {
    fn new(delay_sec: f64, speed: f64, block: usize) -> Self {
        let ctrl = FakeBackendControl::new(48_000, 48_000, 9600);
        let setup = vec![
            AudioCommand::SetPlaybackSpeed(speed),
            AudioCommand::SetManualOffsetMs(delay_sec * 1_000.0),
            AudioCommand::SetTakeRecording(true),
        ];
        let (mut core, _) = playing_for(&ctrl, setup, level_source(48_000, 0.1), 0);
        core.step(&mut Vec::new(), true);
        Self {
            ctrl,
            core,
            block,
            clock_frames: 0,
            end_frame: (3.0 / speed * 48_000.0) as i64,
            scored: Vec::new(),
            take_frames: 0,
            stopped: None,
            interrupted: false,
        }
    }

    /// Plays on until `sec` after the end of the song is heard, or before it if negative.
    fn play_until(&mut self, sec: f64, microphone: bool) {
        while self.clock_frames < self.end_frame + (sec * 48_000.0) as i64 {
            let ns = Some(self.clock_frames * 1_000_000_000 / 48_000);
            let _ = self.ctrl.run_output_callback(self.block, ns, ns);
            if microphone {
                let voice = sine(220.0, 48_000, self.clock_frames as usize, self.block);
                self.ctrl.run_input_callback(&voice, ns);
            }
            self.clock_frames += self.block as i64;
            for _ in 0..self.block.div_ceil(256) {
                self.step();
            }
        }
    }

    fn step(&mut self) {
        let mut events = Vec::new();
        self.core.step(&mut events, true);
        for event in events {
            match event {
                AudioEvent::PitchFrame(p) if p.scorable => {
                    assert!(self.stopped.is_none(), "counted after the song stopped");
                    self.scored.push(p.song_sec);
                }
                AudioEvent::TakeAudio { samples, .. } => self.take_frames += samples.len(),
                AudioEvent::Telemetry(t) if t.playing => {
                    assert!(self.stopped.is_none(), "played again");
                }
                AudioEvent::Telemetry(t) => {
                    self.stopped
                        .get_or_insert((self.clock_frames, t.position_sec));
                }
                AudioEvent::StreamDiscontinuity { .. } => self.interrupted = true,
                _ => {}
            }
        }
    }

    /// Seconds from when the end was heard to when the app learned that the song stopped.
    fn stopped_after_sec(&self) -> f64 {
        let (frame, _) = self.stopped.expect("the song never stopped");
        (frame - self.end_frame) as f64 / 48_000.0
    }
}

#[test]
fn a_song_is_scored_to_its_end_however_late_the_singing_arrives() {
    // At 0.75 the song ends exactly with a rendered block.
    for speed in [1.0, 0.7, 0.75] {
        for (delay_sec, block) in [
            (0.0, 256),
            (0.1, 256),
            (0.2, 1_024),
            (0.5, 256),
            (0.0, 2_048),
            (-0.1, 256),
        ] {
            let name = format!("{delay_sec} s late, speed {speed}, blocks of {block}");
            let mut song = SongReplay::new(delay_sec, speed, block);
            song.play_until(1.0, true);

            // The app finishes a pass only if the song stops within 0.15 s of its end.
            let (_, position_sec) = song.stopped.expect(&name);
            assert!((position_sec - 3.0).abs() < 0.05, "{name}: {position_sec}");
            let last = song.scored.iter().copied().fold(0.0, f64::max);
            assert!((2.98..3.0).contains(&last), "{name}: scored to {last}");
            // The delays, then half a window and the blocks that fill it.
            let shifter = &song.core.timing_model().unwrap().components;
            let late_sec = delay_sec + shifter.pitch_shifter_delay_sec;
            let after = song.stopped_after_sec();
            let expected = late_sec.max(0.0) + 0.06 + 2.0 * block as f64 / 48_000.0;
            assert!((0.0..=expected).contains(&after), "{name}: after {after}");

            // The recording ends with the singing too, and not later.
            let sung = song.end_frame + (late_sec * 48_000.0) as i64;
            let missing = sung - song.take_frames as i64;
            assert!(missing.abs() < 200, "{name}: {missing} samples missing");
        }
    }
}

/// Otherwise the song would seem to play for ever.
#[test]
fn a_song_ends_when_no_more_singing_can_arrive() {
    let other_mic = || AudioCommand::SelectInputDevice {
        device_id: Some("Other Mic".into()),
        channel: 0,
    };
    // Seconds from the end of the song to the change, and when it must stop.
    let cases = [
        (
            "no microphone",
            -2.0,
            Some(AudioCommand::StopMicCapture),
            0.0..=0.02,
        ),
        (
            "closed",
            0.1,
            Some(AudioCommand::StopMicCapture),
            0.1..=0.12,
        ),
        ("changed", 0.1, Some(other_mic()), 0.1..=0.12),
        ("silent", -0.1, None, 0.99..=1.05),
        ("silent late", 0.1, None, 0.99..=1.05),
        ("changed early", -0.1, Some(other_mic()), 0.99..=1.05),
        // Its end was queued, and is never heard.
        (
            "output lost",
            -0.1,
            Some(AudioCommand::SimulateDeviceLoss("unplugged".into())),
            -0.1..=-0.08,
        ),
        (
            "output changed",
            -0.1,
            Some(AudioCommand::SelectOutputDevice { device_id: None }),
            -0.1..=-0.08,
        ),
    ];
    for (name, change_sec, command, stops) in cases {
        let mut song = SongReplay::new(0.5, 1.0, 256);
        song.play_until(change_sec, true);
        assert_eq!(song.stopped, None, "{name}: stopped early");
        if let Some(command) = command {
            song.core.handle_command(command, &mut Vec::new());
        }
        let scored = song.scored.len();
        // Only here does the new microphone deliver, which must not make the song go on.
        song.play_until(1.5, name == "changed");
        let after = song.stopped_after_sec();
        assert!(stops.contains(&after), "{name}: {after}");
        assert_eq!(song.scored.len(), scored, "{name}");
    }
}

/// There is nothing left to sing, so nothing may count.
#[test]
fn playing_a_song_that_is_at_its_end_does_nothing() {
    let mut song = SongReplay::new(0.5, 1.0, 256);
    song.play_until(1.0, true);
    song.core
        .handle_command(AudioCommand::Play, &mut Vec::new());
    // Fails if the song is reported to play, or a frame counts.
    song.play_until(2.0, true);
}

/// Singing that was lost must not be scored as if it had been missed.
#[test]
fn losing_singing_after_a_song_was_heard_interrupts_it() {
    let mut song = SongReplay::new(0.5, 1.0, 256);
    song.play_until(0.1, true);
    song.ctrl.run_input_callback(&vec![0.0; 96_000], None);
    song.step();
    assert!(song.interrupted);
    assert!(song.stopped.is_some());
}
