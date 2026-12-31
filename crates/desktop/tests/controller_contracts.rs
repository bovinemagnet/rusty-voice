//! Headless application controller and semantic egui interaction tests (Plan 1).
//!
//! Runs deterministically with temporary SQLite storage, fake audio/worker ports,
//! and headless `egui::Context` — requiring no microphone, speakers, OS window,
//! network access, or personal files.

use std::sync::atomic::AtomicBool;

use egui::{Event, Key, Modifiers, RawInput, Rect, pos2};
use rusty_voice_analysis::{
    ANALYSIS_ALGORITHM_VERSION, AnalysisInputMode, AnalysisJobState, AnalysisQualityState,
    AnalysisResult, MelodyRevision, SongAnalyzer, read_midi_parts,
};
use rusty_voice_audio::{AudioCommand, AudioEvent, AudioTelemetry, LivePitchPoint, MicStatus};
use rusty_voice_desktop::controller::{SessionState, open_storage};
use rusty_voice_desktop::{
    ActiveTab, AppController, DeterministicClock, FakeAudioHandle, FakeAudioPort, FakeWorkerHandle,
    FakeWorkerPort, ImportRequest, RustyVoiceApp, WorkerEvent,
};
use rusty_voice_fixtures::{smf_bytes, synth_vocal_tone, write_wav_pcm16};
use rusty_voice_library::{
    LibraryDb, StemCache, TakeStore, TrackAnalysisStatus, TrackListItem, decode_audio_file,
    scan_and_probe_paths,
};
use rusty_voice_pitch::PitchEstimate;
use rusty_voice_scoring::{
    ConfidenceClass, NoteEvent, OnsetVerdict, TrendDirection, TrendStatus, compute_range_summary,
    hz_to_midi, midi_to_hz,
};
use rusty_voice_transport::{LoopRegion, PracticeMode};
use tempfile::TempDir;

struct TestHarness {
    _tmp: TempDir,
    ctrl: AppController,
    audio: FakeAudioHandle,
    worker: FakeWorkerHandle,
}

impl TestHarness {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let db = LibraryDb::open(&tmp.path().join("test.sqlite")).unwrap();
        let cache = StemCache::open(tmp.path().join("stems"), 64 * 1024 * 1024).unwrap();
        let (audio_port, audio) = FakeAudioPort::new_pair();
        let (worker_port, worker) = FakeWorkerPort::new_pair();
        let clock = DeterministicClock::new();
        let ctrl = AppController::new_with_ports(
            db,
            cache,
            Box::new(audio_port),
            Box::new(worker_port),
            Box::new(clock),
        );
        Self {
            _tmp: tmp,
            ctrl,
            audio,
            worker,
        }
    }

    fn make_wav(&self, name: &str, freq_hz: f64, dur_sec: f64) -> std::path::PathBuf {
        let sr = 44_100_u32;
        let mono = synth_vocal_tone(freq_hz, dur_sec, sr, 0.45, 0.0);
        let mut stereo = Vec::with_capacity(mono.len() * 2);
        for &s in &mono {
            stereo.push(s);
            stereo.push(s);
        }
        let path = self._tmp.path().join(name);
        write_wav_pcm16(&path, sr, 2, &stereo).unwrap();
        path
    }

    fn base_telemetry(&self) -> AudioTelemetry {
        self.ctrl.telemetry.clone()
    }
}

fn synthetic_analysis_for(notes: Vec<NoteEvent>, sr: u32, duration_sec: f64) -> AnalysisResult {
    let range_summary = compute_range_summary(&notes);
    AnalysisResult {
        sample_rate_hz: sr,
        duration_sec,
        input_mode: AnalysisInputMode::IsolatedVocal,
        algorithm_version: ANALYSIS_ALGORITHM_VERSION.into(),
        separator_version: "none-isolated".into(),
        contour: Vec::new(),
        frame_ambiguous: Vec::new(),
        notes,
        range_summary,
        quality_state: AnalysisQualityState::Usable,
        has_aligned_stems: false,
    }
}

#[test]
fn headless_import_ready_open_play_loop_saves_summary_and_ignores_stale_generations() {
    let mut h = TestHarness::new();
    let wav = h.make_wav("warmup_a3.wav", 220.0, 3.0);

    // 1. Trigger import (non-blocking submit to worker).
    h.ctrl.handle_import_paths(std::slice::from_ref(&wav));
    assert!(h.ctrl.import_in_progress);
    let import_reqs = h.worker.take_import_requests();
    assert_eq!(import_reqs.len(), 1);

    // Complete background scan deterministically.
    let batch = scan_and_probe_paths(&import_reqs[0].paths, &AtomicBool::new(false));
    h.worker.push_event(WorkerEvent::ImportCompleted {
        request_id: import_reqs[0].request_id,
        batch,
    });
    h.ctrl.poll_background_events();
    assert!(!h.ctrl.import_in_progress);
    assert_eq!(h.ctrl.track_items.len(), 1);
    let track_id = h.ctrl.track_items[0].track.id.clone();

    // 2. Analysis request submitted to worker; simulate progress and completion -> Ready.
    let analysis_reqs = h.worker.take_analysis_requests();
    assert_eq!(analysis_reqs.len(), 1);
    assert_eq!(analysis_reqs[0].track_id, track_id);
    let notes = vec![NoteEvent::new(
        1,
        0.2,
        2.6,
        44_100,
        57.0, // A3 = 220 Hz
        ConfidenceClass::Reliable,
        0.95,
    )];
    h.worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: analysis_reqs[0].job_id,
        track_id: track_id.clone(),
        result: Box::new(synthetic_analysis_for(notes, 44_100, 3.0)),
        stem_cache_path: None,
    });
    h.ctrl.poll_background_events();
    assert_eq!(
        h.ctrl.track_items[0].track.analysis_status,
        TrackAnalysisStatus::Ready
    );

    // 3. Open track for practice (async decode -> loaded into Practice tab).
    h.ctrl.open_track_for_practice(&track_id, None);
    let decode_reqs = h.worker.take_decode_requests();
    assert_eq!(decode_reqs.len(), 1);
    let decoded = decode_audio_file(&decode_reqs[0].source_path).unwrap();
    h.worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: decode_reqs[0].request_id,
        track_id: track_id.clone(),
        decoded: Box::new(decoded),
        seek_sec: None,
    });
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.active_tab, ActiveTab::Practice);
    assert!(h.ctrl.loaded_track.is_some());

    // 4. Play on generation 2 with active mic; push stale generation 1 frame + valid gen 2 frames.
    h.ctrl.play();
    let mut tel = h.base_telemetry();
    tel.playing = true;
    tel.generation_id = 2;
    tel.duration_sec = 3.0;
    tel.mode = PracticeMode::SingAlong;
    tel.mic_status = MicStatus::Active {
        device_name: "Fake Mic".into(),
        channel: 0,
        sample_rate_hz: 48_000,
    };
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));

    // Stale frame from generation 1 (way off pitch: 440 Hz) MUST be discarded!
    h.audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
        generation_id: 1,
        song_sec: 1.0,
        duration_sec: 0.5,
        song_duration_sec: 0.5,
        estimate: PitchEstimate {
            freq_hz: Some(440.0),
            midi: Some(69.0),
            confidence: 0.95,
            rms: 0.2,
            peak: 0.3,
            clipped: false,
        },
        scorable: true,
    }));

    // Valid in-tune frames on generation 2 across 0.3..2.5s.
    for i in 0..220 {
        h.audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 2,
            song_sec: 0.3 + i as f64 * 0.01,
            duration_sec: 0.01,
            song_duration_sec: 0.01,
            estimate: PitchEstimate {
                freq_hz: Some(220.0),
                midi: Some(57.0),
                confidence: 0.95,
                rms: 0.2,
                peak: 0.3,
                clipped: false,
            },
            scorable: true,
        }));
    }

    // Complete loop pass on generation 2 -> transitions to generation 3 & saves summary.
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();

    assert_eq!(h.ctrl.current_generation_id, 3);
    assert!(
        h.ctrl.live_trace.is_empty(),
        "live trace must flush on new loop generation"
    );
    assert_eq!(
        h.ctrl.track_attempts.len(),
        1,
        "completed loop pass must save exactly one attempt"
    );
    let summary = h.ctrl.last_score_summary.as_ref().expect("summary saved");
    assert!(
        summary.pitch_accuracy.unwrap() > 0.99,
        "stale off-pitch frame from gen 1 must not pollute gen 2 accuracy"
    );

    // A late LoopPassCompleted for stale generation 2 must NOT save a second attempt.
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 4,
    });
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
}

#[test]
fn listen_only_mode_never_persists_scored_attempts() {
    let mut h = TestHarness::new();
    let wav = h.make_wav("listen_only.wav", 220.0, 2.5);
    let batch = scan_and_probe_paths(std::slice::from_ref(&wav), &AtomicBool::new(false));
    h.ctrl.commit_import_batch(batch);
    let track_id = h.ctrl.track_items[0].track.id.clone();

    let notes = vec![NoteEvent::new(
        1,
        0.1,
        2.3,
        44_100,
        57.0,
        ConfidenceClass::Reliable,
        0.95,
    )];
    h.ctrl
        .db
        .save_analysis(&track_id, &synthetic_analysis_for(notes, 44_100, 2.5), None)
        .unwrap();

    h.ctrl.open_track_for_practice(&track_id, None);
    let req = h.worker.take_decode_requests().pop().unwrap();
    let decoded = decode_audio_file(&req.source_path).unwrap();
    h.worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: req.request_id,
        track_id: track_id.clone(),
        decoded: Box::new(decoded),
        seek_sec: None,
    });
    h.ctrl.poll_background_events();

    // Switch to ListenOnly mode and play while microphone picks up playback leakage.
    h.ctrl.set_practice_mode(PracticeMode::ListenOnly);
    let mut tel = h.base_telemetry();
    tel.playing = true;
    tel.generation_id = 5;
    tel.mode = PracticeMode::ListenOnly;
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));

    for i in 0..200 {
        h.audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 5,
            song_sec: 0.1 + i as f64 * 0.01,
            duration_sec: 0.01,
            song_duration_sec: 0.01,
            estimate: PitchEstimate {
                freq_hz: Some(220.0),
                midi: Some(57.0),
                confidence: 0.9,
                rms: 0.2,
                peak: 0.3,
                clipped: false,
            },
            scorable: false,
        }));
    }
    h.ctrl.poll_background_events();
    assert!(
        h.ctrl.playback_leakage_warning,
        "listen-only leakage detection should still warn the user"
    );

    // Pausing in ListenOnly must NOT save any scored attempt.
    h.ctrl.pause();
    assert!(
        h.ctrl.track_attempts.is_empty(),
        "listen-only mode must never persist scored attempts"
    );
    assert!(
        h.ctrl
            .db
            .list_attempts(&h.ctrl.active_profile_id, &track_id)
            .unwrap()
            .0
            .is_empty()
    );
}

#[test]
fn repository_write_failure_surfaces_actionable_error_and_preserves_last_good_state() {
    let mut h = TestHarness::new();
    let wav = h.make_wav("persist_guard.wav", 220.0, 2.0);
    let batch = scan_and_probe_paths(std::slice::from_ref(&wav), &AtomicBool::new(false));
    h.ctrl.commit_import_batch(batch);
    assert_eq!(h.ctrl.track_items.len(), 1);

    // Save a valid manual comfortable range first.
    h.ctrl.manual_low_text = "A2".into();
    h.ctrl.manual_high_text = "C4".into();
    h.ctrl.save_manual_range();
    let good_range = h.ctrl.active_profile().unwrap().comfortable_range.unwrap();
    assert!(h.ctrl.last_error.is_none());

    // Switch SQLite into read-only mode to trigger real write failures.
    h.ctrl.db.set_query_only(true).unwrap();

    // 1. Attempt to change comfortable range -> must surface error and preserve `good_range`.
    h.ctrl.manual_low_text = "C3".into();
    h.ctrl.manual_high_text = "G4".into();
    h.ctrl.save_manual_range();
    assert!(
        h.ctrl.last_error.is_some(),
        "DB write failure must produce an actionable error"
    );
    assert_eq!(
        h.ctrl.active_profile().unwrap().comfortable_range,
        Some(good_range),
        "failed DB write must preserve the last good profile range"
    );

    // 2. Attempt to add a profile -> must surface error and preserve profile list.
    h.ctrl.clear_error();
    let prev_profile_count = h.ctrl.profiles.len();
    h.ctrl.add_profile("Blocked Singer");
    assert!(h.ctrl.last_error.is_some());
    assert_eq!(h.ctrl.profiles.len(), prev_profile_count);

    // 3. Attempt to delete track data -> must surface error and preserve track_items.
    h.ctrl.clear_error();
    let tid = h.ctrl.track_items[0].track.id.clone();
    h.ctrl.delete_track_data(&tid);
    assert!(h.ctrl.last_error.is_some());
    assert_eq!(
        h.ctrl.track_items.len(),
        1,
        "failed delete must keep existing track list intact"
    );

    h.ctrl.db.set_query_only(false).unwrap();
}

#[test]
fn headless_egui_semantic_accessibility_keyboard_and_retry_actions() {
    let mut h = TestHarness::new();
    let wav = h.make_wav("ui_test.wav", 220.0, 2.5);
    let batch = scan_and_probe_paths(std::slice::from_ref(&wav), &AtomicBool::new(false));
    h.ctrl.commit_import_batch(batch);
    let track_id = h.ctrl.track_items[0].track.id.clone();

    let (analysis, _) = SongAnalyzer::default().analyze_stereo(
        &decode_audio_file(&wav).unwrap().stereo_interleaved,
        44_100,
        AnalysisInputMode::IsolatedVocal,
        |_| {},
    );
    h.ctrl.db.save_analysis(&track_id, &analysis, None).unwrap();
    h.ctrl.open_track_for_practice(&track_id, None);
    let req = h.worker.take_decode_requests().pop().unwrap();
    let decoded = decode_audio_file(&req.source_path).unwrap();
    h.worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: req.request_id,
        track_id: track_id.clone(),
        decoded: Box::new(decoded),
        seek_sec: None,
    });
    h.ctrl.poll_background_events();

    // Simulate denied microphone so Retry Mic button appears in Practice screen.
    let mut tel = h.base_telemetry();
    tel.mic_status = MicStatus::Denied {
        reason: "OS permission denied".into(),
    };
    tel.duration_sec = 2.5;
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
    h.ctrl.poll_background_events();
    let _ = h.audio.take_commands();

    let mut app = RustyVoiceApp::from_controller(h.ctrl);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();

    let screen_rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 800.0));

    let run_frame =
        |ctx: &egui::Context, app: &mut RustyVoiceApp, events: Vec<Event>| -> egui::FullOutput {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen_rect),
                    events,
                    ..Default::default()
                },
                |ui| app.render_ui(ui),
            );
            out.textures_delta.clear();
            out
        };

    // Frame 1: Render UI and inspect AccessKit semantic labels on essential controls.
    let out1 = run_frame(&ctx, &mut app, Vec::new());
    let ak_update = out1
        .platform_output
        .accesskit_update
        .expect("AccessKit semantic tree must be emitted");
    let labels: Vec<String> = ak_update
        .nodes
        .iter()
        .filter_map(|(_, node)| node.label().map(str::to_string))
        .collect();

    for expected in [
        "Library",
        "Practice",
        "Profile & Range",
        "Audio & Privacy",
        "Retry Mic",
        "▶ Play (Space)",
        "↺ Restart Phrase (R)",
    ] {
        assert!(
            labels.iter().any(|l| l.contains(expected)),
            "expected accessible control label containing '{expected}', got: {labels:?}"
        );
    }

    // Frame 2: Press Space -> Play, ArrowUp -> +1 semitone, R -> RestartPhrase.
    let _ = run_frame(
        &ctx,
        &mut app,
        vec![
            Event::Key {
                key: Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Key {
                key: Key::ArrowUp,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Key {
                key: Key::R,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );

    let cmds = h.audio.take_commands();
    assert!(
        cmds.iter().any(|c| matches!(c, AudioCommand::Play)),
        "Space shortcut must dispatch Play"
    );
    assert!(
        cmds.iter()
            .any(|c| matches!(c, AudioCommand::SetSemitoneShift(1))),
        "ArrowUp shortcut must dispatch +1 semitone shift"
    );
    assert!(
        cmds.iter()
            .any(|c| matches!(c, AudioCommand::RestartPhrase)),
        "R shortcut must dispatch RestartPhrase"
    );

    // Frame 3: Verify Tab focus advances cleanly across focusable controls.
    let _ = run_frame(
        &ctx,
        &mut app,
        vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(
        ctx.memory(|m| m.focused().is_some()),
        "Tab navigation must move keyboard focus onto an interactive control"
    );

    // Frame 4: Invoke Retry Mic via AccessKit action (keyboard / screen reader activation).
    let retry_id = ak_update
        .nodes
        .iter()
        .find_map(|(id, node)| {
            node.label()
                .filter(|l| l.contains("Retry Mic"))
                .map(|_| *id)
        })
        .expect("Retry Mic node id");
    let _ = run_frame(
        &ctx,
        &mut app,
        vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node: retry_id,
                data: None,
            },
        )],
    );
    let retry_cmds = h.audio.take_commands();
    assert!(
        retry_cmds
            .iter()
            .any(|c| matches!(c, AudioCommand::StartMicCapture)),
        "activating Retry Mic must dispatch StartMicCapture"
    );

    let _ = midi_to_hz(57.0);
}

// ---- Plan 8 Task 7: playback speed and progressive tempo in the controller ----

/// Imports, analyses (A3 note 0.2..2.6 s) and opens a 3 s track for practice.
fn open_practice_track(h: &mut TestHarness) {
    open_practice_track_with_note(h, 0.2, 2.6);
}

/// Imports, analyses (one A3 note from `start_sec` to `end_sec`) and opens a 3 s track.
fn open_practice_track_with_note(h: &mut TestHarness, start_sec: f64, end_sec: f64) {
    open_practice_track_with(h, start_sec, end_sec, ConfidenceClass::Reliable);
}

/// As [`open_practice_track_with_note`], with the note's analysis confidence.
fn open_practice_track_with(
    h: &mut TestHarness,
    start_sec: f64,
    end_sec: f64,
    confidence: ConfidenceClass,
) {
    let notes = vec![NoteEvent::new(
        1, start_sec, end_sec, 44_100, 57.0, confidence, 0.95,
    )];
    open_analysed_track(h, synthetic_analysis_for(notes, 44_100, 3.0));
}

/// Imports a 3 s track, completes its analysis with `result` and opens it.
fn open_analysed_track(h: &mut TestHarness, result: AnalysisResult) {
    let wav = h.make_wav("speed_a3.wav", 220.0, 3.0);
    h.ctrl.handle_import_paths(std::slice::from_ref(&wav));
    let import_reqs = h.worker.take_import_requests();
    let batch = scan_and_probe_paths(&import_reqs[0].paths, &AtomicBool::new(false));
    h.worker.push_event(WorkerEvent::ImportCompleted {
        request_id: import_reqs[0].request_id,
        batch,
    });
    h.ctrl.poll_background_events();
    let track_id = h.ctrl.track_items[0].track.id.clone();
    let analysis_reqs = h.worker.take_analysis_requests();
    h.worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: analysis_reqs[0].job_id,
        track_id: track_id.clone(),
        result: Box::new(result),
        stem_cache_path: None,
    });
    h.ctrl.poll_background_events();
    decode_and_open(h, track_id);
}

fn decode_and_open(h: &mut TestHarness, track_id: String) {
    h.ctrl.open_track_for_practice(&track_id, None);
    let decode_reqs = h.worker.take_decode_requests();
    let decoded = decode_audio_file(&decode_reqs[0].source_path).unwrap();
    h.worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: decode_reqs[0].request_id,
        track_id,
        decoded: Box::new(decoded),
        seek_sec: None,
    });
    h.ctrl.poll_background_events();
    assert!(h.ctrl.loaded_track.is_some());
}

/// Engine telemetry for an active scored pass on `generation_id` at `speed`.
fn push_playing_telemetry(h: &TestHarness, generation_id: u64, speed: f64) {
    let mut tel = h.base_telemetry();
    tel.playing = true;
    tel.generation_id = generation_id;
    tel.duration_sec = 3.0;
    tel.playback_speed = speed;
    tel.mode = PracticeMode::SingAlong;
    tel.mic_status = MicStatus::Active {
        device_name: "Fake Mic".into(),
        channel: 0,
        sample_rate_hz: 48_000,
    };
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
}

/// In-tune A3 frames from `from_sec` to `to_sec` of song time, 10 ms real each.
fn push_sung_frames(h: &TestHarness, generation_id: u64, speed: f64, from_sec: f64, to_sec: f64) {
    push_frames(h, generation_id, speed, from_sec, to_sec, Some(220.0));
}

/// Frames from `from_sec` to `to_sec` of song time, 10 ms real each, at `freq_hz`
/// (`None` for silence).
fn push_frames(
    h: &TestHarness,
    generation_id: u64,
    speed: f64,
    from_sec: f64,
    to_sec: f64,
    freq_hz: Option<f64>,
) {
    let song_step = 0.010 * speed;
    let count = ((to_sec - from_sec) / song_step).round() as usize;
    for i in 0..count {
        h.audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id,
            song_sec: from_sec + i as f64 * song_step,
            duration_sec: 0.010,
            song_duration_sec: song_step,
            estimate: PitchEstimate {
                freq_hz,
                midi: freq_hz.and_then(hz_to_midi),
                confidence: 0.95,
                rms: 0.2,
                peak: 0.3,
                clipped: false,
            },
            scorable: true,
        }));
    }
}

fn sent_speeds(commands: &[AudioCommand]) -> Vec<f64> {
    commands
        .iter()
        .filter_map(|c| match c {
            AudioCommand::SetPlaybackSpeed(s) => Some(*s),
            _ => None,
        })
        .collect()
}

#[test]
fn speed_command_reaches_audio_port() {
    let mut h = TestHarness::new();
    assert!((h.ctrl.playback_speed - 1.0).abs() < f64::EPSILON);
    h.ctrl.set_playback_speed(0.73);
    h.ctrl.set_playback_speed(0.2);
    h.ctrl.set_playback_speed(1.7);
    assert_eq!(sent_speeds(&h.audio.take_commands()), vec![0.75, 0.5, 1.0]);
    assert!((h.ctrl.playback_speed - 1.0).abs() < f64::EPSILON);
}

#[test]
fn slowed_pass_scores_coverage_in_song_time() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_playback_speed(0.7);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 0.7);
    // Half of the 2.4 s note, sung in real time at 70%.
    push_sung_frames(&h, 2, 0.7, 0.2, 1.4);
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();

    let coverage = h
        .ctrl
        .last_score_summary
        .as_ref()
        .unwrap()
        .coverage
        .unwrap();
    assert!(
        (0.45..=0.55).contains(&coverage),
        "half-sung note at 70% should cover ~0.5, got {coverage}"
    );
}

#[test]
fn progressive_tempo_steps_after_successful_pass() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_progressive_tempo(true);
    assert!(h.ctrl.progressive_tempo);
    assert_eq!(sent_speeds(&h.audio.take_commands()), vec![0.7]);

    h.ctrl.play();
    push_playing_telemetry(&h, 2, 0.7);
    push_sung_frames(&h, 2, 0.7, 0.2, 2.6);
    h.ctrl.poll_background_events();
    let _ = h.audio.take_commands();

    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();

    let summary = h.ctrl.last_score_summary.as_ref().unwrap();
    assert!(summary.overall_score.unwrap() >= 80.0, "{summary:?}");
    let commands = h.audio.take_commands();
    let speed_at = commands
        .iter()
        .position(|c| matches!(c, AudioCommand::SetPlaybackSpeed(s) if (*s - 0.8).abs() < 1e-12))
        .expect("ladder steps to 80%");
    let restart_at = commands
        .iter()
        .position(|c| matches!(c, AudioCommand::RestartPhrase))
        .expect("new tempo restarts the phrase");
    assert!(
        speed_at < restart_at,
        "speed must change before the restart"
    );
    assert!((h.ctrl.playback_speed - 0.8).abs() < 1e-12);

    // The finished pass is saved at the speed it ran.
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert!((h.ctrl.track_attempts[0].settings_snapshot.playback_speed - 0.7).abs() < 1e-12);
}

#[test]
fn progressive_tempo_holds_after_interrupted_pass() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_progressive_tempo(true);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 0.7);
    push_sung_frames(&h, 2, 0.7, 0.2, 2.6);
    h.audio.push_event(AudioEvent::StreamDiscontinuity {
        reason: "Input overrun".into(),
        generation_id: 2,
    });
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();
    let _ = h.audio.take_commands();
    assert!((h.ctrl.playback_speed - 0.7).abs() < 1e-12);
}

#[test]
fn progressive_tempo_holds_after_pass_with_no_samples() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_progressive_tempo(true);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 0.7);
    push_sung_frames(&h, 2, 0.7, 0.2, 2.6);
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();
    assert!((h.ctrl.playback_speed - 0.8).abs() < 1e-12);

    // A silent pass leaves the earlier 80+ summary in place; it must not step again.
    push_playing_telemetry(&h, 4, 0.8);
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 4,
        new_generation_id: 5,
    });
    h.ctrl.poll_background_events();
    assert!((h.ctrl.playback_speed - 0.8).abs() < 1e-12);
}

#[test]
fn reopening_attempt_restores_its_speed() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_playback_speed(0.7);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 0.7);
    push_sung_frames(&h, 2, 0.7, 0.2, 2.6);
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();
    let attempt_id = h.ctrl.track_attempts[0].id.clone();

    h.ctrl.set_playback_speed(1.0);
    let _ = h.audio.take_commands();
    h.ctrl.piano_roll.selected_note_id = Some(1);
    h.ctrl.reopen_attempt(&attempt_id);
    // Its melody may be another revision, where the ID means another note (Plan 22).
    assert_eq!(h.ctrl.piano_roll.selected_note_id, None);
    assert!((h.ctrl.playback_speed - 0.7).abs() < 1e-12);
    assert_eq!(sent_speeds(&h.audio.take_commands()), vec![0.7]);
}

#[test]
fn guided_range_stability_uses_real_time_at_slow_speed() {
    let mut h = TestHarness::new();
    h.ctrl.set_playback_speed(0.7);
    h.ctrl.start_range_exercise();
    let mut tel = h.base_telemetry();
    tel.playback_speed = 0.7;
    tel.mic_status = MicStatus::Active {
        device_name: "Fake Mic".into(),
        channel: 0,
        sample_rate_hz: 48_000,
    };
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
    let target_hz = midi_to_hz(h.ctrl.range_exercise.as_ref().unwrap().current_target_midi);

    // 1.01 s of real time held in tune; as song time it would be only 0.707 s.
    for i in 0..101 {
        h.audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 1,
            song_sec: i as f64 * 0.007,
            duration_sec: 0.010,
            song_duration_sec: 0.007,
            estimate: PitchEstimate {
                freq_hz: Some(target_hz),
                midi: None,
                confidence: 0.95,
                rms: 0.2,
                peak: 0.3,
                clipped: false,
            },
            scorable: false,
        }));
    }
    h.ctrl.poll_background_events();
    assert_eq!(
        h.ctrl
            .range_exercise
            .as_ref()
            .unwrap()
            .stable_attempts_on_current,
        1,
        "one second of real time completes a stable hold"
    );
}

// ---- Plan 9 Task 3: phrase-entry timing in the controller ----

#[test]
fn finished_pass_reports_late_entry_timing() {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, 1.0, 2.6);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    // Silence from 0.5 s, then the singer enters 150 ms after the 1.0 s target.
    push_frames(&h, 2, 1.0, 0.5, 1.15, None);
    push_sung_frames(&h, 2, 1.0, 1.15, 2.6);
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();

    let timing = h
        .ctrl
        .last_score_summary
        .as_ref()
        .and_then(|s| s.timing.clone())
        .expect("finished pass carries entry timing");
    assert_eq!(timing.entries.len(), 1, "{timing:?}");
    assert_eq!(timing.entries[0].verdict, OnsetVerdict::Late);
    let offset = timing.entries[0].offset_ms.unwrap();
    assert!((offset - 150.0).abs() < 1.0, "offset {offset}");
    assert_eq!(timing.provisional, !h.ctrl.telemetry.calibrated);

    // The saved attempt keeps the same timing.
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert_eq!(h.ctrl.track_attempts[0].summary.timing, Some(timing));
}

#[test]
fn late_but_in_tune_pass_still_steps_the_tempo_ladder() {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, 1.0, 2.6);
    h.ctrl.set_progressive_tempo(true);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 0.7);
    // 150 ms real late at 70% is 105 ms of song after the target.
    push_frames(&h, 2, 0.7, 0.5, 1.105, None);
    push_sung_frames(&h, 2, 0.7, 1.105, 2.6);
    h.ctrl.poll_background_events();
    let _ = h.audio.take_commands();
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();

    let summary = h.ctrl.last_score_summary.as_ref().unwrap();
    let timing = summary.timing.as_ref().expect("entry timing");
    assert_eq!(timing.entries[0].verdict, OnsetVerdict::Late, "{timing:?}");
    assert!(summary.overall_score.unwrap() >= 80.0, "{summary:?}");
    // Timing never feeds the ladder: the in-tune pass still steps up.
    assert!((h.ctrl.playback_speed - 0.8).abs() < 1e-12);
}

// ---- Plan 10 Task 2: phrase progress ----

/// Sings one completed loop pass on `generation_id` at `speed`: the A3 note
/// from 0.2 s, sung in tune until `sung_to_sec` of song time.
fn sing_loop_pass(h: &mut TestHarness, generation_id: u64, speed: f64, sung_to_sec: f64) {
    push_playing_telemetry(h, generation_id, speed);
    push_sung_frames(h, generation_id, speed, 0.2, sung_to_sec);
    h.ctrl.poll_background_events();
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: generation_id,
        new_generation_id: generation_id + 1,
    });
    h.ctrl.poll_background_events();
}

#[test]
fn four_sung_passes_give_a_pitch_trend() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    // Two half-sung passes, then two full ones.
    for (i, sung_to) in [1.4, 1.4, 2.6, 2.6].into_iter().enumerate() {
        sing_loop_pass(&mut h, 2 + i as u64, 1.0, sung_to);
    }
    assert_eq!(h.ctrl.track_attempts.len(), 4);

    let progress = h.ctrl.phrase_progress();
    let TrendStatus::Trend(trend) = progress.pitch else {
        panic!("expected a pitch trend: {progress:?}");
    };
    assert_eq!(trend.direction, TrendDirection::Improving, "{trend:?}");
    assert_eq!(trend.attempts, 4);
    assert!(trend.earlier < 60.0 && trend.recent > 90.0, "{trend:?}");
    // The harness is uncalibrated, so no timing trend.
    assert_eq!(progress.timing, TrendStatus::NotEnough { have: 0 });
    assert_eq!(progress.tempo_reached, Some(1.0));
    assert!(progress.any_attempts);
}

#[test]
fn deleting_an_attempt_drops_the_trend_below_the_minimum() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    for i in 0..4 {
        sing_loop_pass(&mut h, 2 + i, 1.0, 2.6);
    }
    assert!(matches!(
        h.ctrl.phrase_progress().pitch,
        TrendStatus::Trend(_)
    ));

    let newest = h.ctrl.track_attempts[0].id.clone();
    h.ctrl.delete_attempt(&newest);
    assert_eq!(
        h.ctrl.phrase_progress().pitch,
        TrendStatus::NotEnough { have: 3 }
    );
}

#[test]
fn tempo_reached_survives_a_ladder_step() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let fresh = h.ctrl.phrase_progress();
    assert!(!fresh.any_attempts);
    assert_eq!(fresh.tempo_reached, None);

    h.ctrl.set_progressive_tempo(true);
    h.ctrl.play();
    sing_loop_pass(&mut h, 2, 0.7, 2.6);
    assert!((h.ctrl.playback_speed - 0.8).abs() < 1e-12);
    // The engine now reports the faster pass.
    push_playing_telemetry(&h, 3, 0.8);
    h.ctrl.poll_background_events();

    let progress = h.ctrl.phrase_progress();
    // No attempt at 80% yet, so the comparable group is empty...
    assert_eq!(progress.pitch, TrendStatus::NotEnough { have: 0 });
    // ...but the tempo line keeps the 70% pass.
    assert_eq!(progress.tempo_reached, Some(0.7));
    assert!(progress.any_attempts);
}

#[test]
fn calibrated_entry_timing_gives_a_timing_trend() {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, 1.0, 2.6);
    h.ctrl.play();
    // Two entries 150 ms late (outside the 80 ms Standard tolerance), then two on time.
    for (i, entry_sec) in [1.15, 1.15, 1.0, 1.0].into_iter().enumerate() {
        let generation_id = 2 + i as u64;
        let mut tel = h.base_telemetry();
        tel.playing = true;
        tel.generation_id = generation_id;
        tel.duration_sec = 3.0;
        tel.playback_speed = 1.0;
        tel.mode = PracticeMode::SingAlong;
        tel.calibrated = true;
        tel.mic_status = MicStatus::Active {
            device_name: "Fake Mic".into(),
            channel: 0,
            sample_rate_hz: 48_000,
        };
        h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
        push_frames(&h, generation_id, 1.0, 0.5, entry_sec, None);
        push_sung_frames(&h, generation_id, 1.0, entry_sec, 2.6);
        h.ctrl.poll_background_events();
        h.audio.push_event(AudioEvent::LoopPassCompleted {
            completed_generation_id: generation_id,
            new_generation_id: generation_id + 1,
        });
        h.ctrl.poll_background_events();
    }
    assert_eq!(h.ctrl.track_attempts.len(), 4);

    let TrendStatus::Trend(timing) = h.ctrl.phrase_progress().timing else {
        panic!("expected a timing trend: {:?}", h.ctrl.phrase_progress());
    };
    assert_eq!(timing.direction, TrendDirection::Improving, "{timing:?}");
    assert!(timing.earlier < 1.0 && timing.recent > 99.0, "{timing:?}");
    assert_eq!(timing.attempts, 4);
}

#[test]
fn paused_partial_pass_counts_as_a_low_scoring_attempt() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    // A quarter of the note, then Pause: saved as completed and scored over the
    // whole phrase, as in the attempt history (HIS-01).
    push_sung_frames(&h, 2, 1.0, 0.2, 0.8);
    h.ctrl.poll_background_events();
    h.ctrl.pause();

    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert_eq!(h.ctrl.track_attempts[0].completion_status, "completed");
    let overall = h.ctrl.track_attempts[0].summary.overall_score.unwrap();
    assert!(overall < 40.0, "{overall}");
    let progress = h.ctrl.phrase_progress();
    assert_eq!(progress.pitch, TrendStatus::NotEnough { have: 1 });
    // Below the ladder's 80, so it does not count as tempo reached.
    assert_eq!(progress.tempo_reached, None);
}

// ---- Plan 11 Task 3: octave practice ----

#[test]
fn octave_down_scores_a_sung_octave_below() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_octave_shift(-1);
    assert_eq!(h.ctrl.target_shift(), -12);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    // A2 against the written A3, sung an octave down on purpose.
    push_frames(&h, 2, 1.0, 0.2, 2.6, Some(110.0));
    h.ctrl.poll_background_events();
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    h.ctrl.poll_background_events();

    let summary = h.ctrl.last_score_summary.as_ref().unwrap();
    assert!(summary.overall_score.unwrap() >= 90.0, "{summary:?}");
    let timing = summary.timing.as_ref().expect("entry in scope");
    assert_eq!(timing.entries[0].target_name, "A2");
    let attempt = &h.ctrl.track_attempts[0];
    assert_eq!(attempt.settings_snapshot.octave_shift, -1);
    // The saved key is still the playback key.
    assert_eq!(attempt.semitone_shift, 0);
}

#[test]
fn changing_octave_sends_nothing_to_the_engine() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let _ = h.audio.take_commands();
    h.ctrl.set_octave_shift(1);
    assert!(h.audio.take_commands().is_empty());
    assert_eq!(h.ctrl.telemetry.semitone_shift, 0);
    assert_eq!(h.ctrl.target_shift(), 12);
    // Clamped to one octave either way.
    h.ctrl.set_octave_shift(3);
    assert_eq!(h.ctrl.octave_shift, 1);
    h.ctrl.set_octave_shift(-3);
    assert_eq!(h.ctrl.octave_shift, -1);
}

#[test]
fn changing_octave_mid_pass_discards_the_mixed_pass() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    push_sung_frames(&h, 2, 1.0, 0.2, 2.6);
    h.ctrl.poll_background_events();
    let _ = h.audio.take_commands();

    h.ctrl.set_octave_shift(-1);
    let commands = h.audio.take_commands();
    // Without a loop the song keeps playing from where it is; restarting would
    // seek back to 0:00.
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, AudioCommand::RestartPhrase)),
        "no loop: an octave change must not jump back to the start"
    );
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, AudioCommand::SetSemitoneShift(_))),
        "the octave never reaches the engine"
    );
    // Samples sung for the written octave are not saved as an octave-down pass.
    h.ctrl.pause();
    assert!(h.ctrl.track_attempts.is_empty());
}

#[test]
fn reopening_attempt_restores_its_octave() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_octave_shift(-1);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    push_frames(&h, 2, 1.0, 0.2, 2.6, Some(110.0));
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    let attempt_id = h.ctrl.track_attempts[0].id.clone();

    h.ctrl.set_octave_shift(0);
    h.ctrl.reopen_attempt(&attempt_id);
    assert_eq!(h.ctrl.octave_shift, -1);
}

#[test]
fn applying_a_preset_keeps_the_octave() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.save_current_preset();
    let preset = h.ctrl.saved_presets[0].clone();
    h.ctrl.set_octave_shift(1);
    h.ctrl.apply_preset(&preset);
    assert_eq!(h.ctrl.octave_shift, 1);
}

#[test]
fn progress_does_not_mix_octaves() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    for i in 0..4 {
        sing_loop_pass(&mut h, 2 + i, 1.0, 2.6);
    }
    assert!(matches!(
        h.ctrl.phrase_progress().pitch,
        TrendStatus::Trend(_)
    ));

    h.ctrl.set_octave_shift(-1);
    let progress = h.ctrl.phrase_progress();
    assert_eq!(progress.pitch, TrendStatus::NotEnough { have: 0 });
    assert_eq!(progress.tempo_reached, None);
    assert!(!progress.any_attempts);
}

#[test]
fn practice_range_fit_follows_the_octave() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    assert!(h.ctrl.practice_range_fit().is_none(), "no range saved yet");
    h.ctrl.manual_low_text = "A2".into();
    h.ctrl.manual_high_text = "C4".into();
    h.ctrl.save_manual_range();

    let fit_at = |h: &mut TestHarness, octave: i8| {
        h.ctrl.set_octave_shift(octave);
        h.ctrl.practice_range_fit().expect("range saved").fit_ratio
    };
    assert!((fit_at(&mut h, 0) - 1.0).abs() < 1e-9);
    assert!((fit_at(&mut h, -1) - 1.0).abs() < 1e-9);
    assert!(fit_at(&mut h, 1).abs() < 1e-9);
}

#[test]
fn changing_octave_in_a_playing_loop_restarts_the_phrase() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl
        .set_loop_region(Some(LoopRegion::from_seconds(0.2, 2.6, 44_100, true)));
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    h.ctrl.poll_background_events();
    let _ = h.audio.take_commands();

    h.ctrl.set_octave_shift(1);
    assert!(
        h.audio
            .take_commands()
            .iter()
            .any(|c| matches!(c, AudioCommand::RestartPhrase)),
        "a looped phrase restarts at the new octave"
    );
}

#[test]
fn octave_change_moves_the_piano_roll_with_the_targets() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let (low, high) = (
        h.ctrl.piano_roll.view_low_midi,
        h.ctrl.piano_roll.view_high_midi,
    );
    h.ctrl.set_octave_shift(-1);
    assert!((h.ctrl.piano_roll.view_low_midi - (low - 12.0)).abs() < 1e-9);
    assert!((h.ctrl.piano_roll.view_high_midi - (high - 12.0)).abs() < 1e-9);
    // Clamped clicks change nothing.
    h.ctrl.set_octave_shift(-1);
    assert!((h.ctrl.piano_roll.view_low_midi - (low - 12.0)).abs() < 1e-9);
}

#[test]
fn range_fit_is_hidden_when_no_target_is_scoreable() {
    let mut h = TestHarness::new();
    open_practice_track_with(&mut h, 0.2, 2.6, ConfidenceClass::Ambiguous);
    h.ctrl.manual_low_text = "A2".into();
    h.ctrl.manual_high_text = "C4".into();
    h.ctrl.save_manual_range();
    // An unreviewed uncertain note has no eligible time, so there is no fit to show.
    assert!(h.ctrl.practice_range_fit().is_none());
}

#[test]
fn opening_a_track_keeps_the_octave() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_octave_shift(-1);
    let track_id = h.ctrl.loaded_track.as_ref().unwrap().id.clone();
    h.ctrl.open_track_for_practice(&track_id, None);
    let decode_reqs = h.worker.take_decode_requests();
    let decoded = decode_audio_file(&decode_reqs[0].source_path).unwrap();
    h.worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: decode_reqs[0].request_id,
        track_id,
        decoded: Box::new(decoded),
        seek_sec: None,
    });
    h.ctrl.poll_background_events();
    assert!(h.ctrl.loaded_track.is_some());
    assert_eq!(h.ctrl.octave_shift, -1);
}

#[test]
fn interrupted_pass_keeps_the_octave_it_was_sung_at() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    push_sung_frames(&h, 2, 1.0, 0.2, 1.4);
    // A dropout saves the pass at once, as an incomplete attempt as written.
    h.audio.push_event(AudioEvent::StreamDiscontinuity {
        reason: "Input overrun".into(),
        generation_id: 2,
    });
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert_eq!(h.ctrl.track_attempts[0].completion_status, "incomplete");
    assert_eq!(h.ctrl.track_attempts[0].settings_snapshot.octave_shift, 0);

    // A later octave change adds nothing for that pass.
    h.ctrl.set_octave_shift(-1);
    h.ctrl.pause();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
}

// ---- Plan 12 Task 2: range warm-ups in the controller ----

fn warmup_harness(low: &str, high: &str) -> TestHarness {
    let mut h = TestHarness::new();
    h.ctrl.set_active_tab(ActiveTab::Profile);
    h.ctrl.manual_low_text = low.into();
    h.ctrl.manual_high_text = high.into();
    h.ctrl.save_manual_range();
    assert!(h.ctrl.active_profile().unwrap().comfortable_range.is_some());
    let _ = h.audio.take_commands();
    h
}

fn set_mic(h: &mut TestHarness, reference_tone_active: bool) {
    let mut tel = h.base_telemetry();
    tel.mic_status = MicStatus::Active {
        device_name: "Fake Mic".into(),
        channel: 0,
        sample_rate_hz: 48_000,
    };
    tel.reference_tone_active = reference_tone_active;
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
    h.ctrl.poll_background_events();
}

fn sing_midi(h: &mut TestHarness, midi: f64, secs: f64) {
    let frames = (secs / 0.01).round() as usize;
    for i in 0..frames {
        h.audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 1,
            song_sec: i as f64 * 0.01,
            duration_sec: 0.01,
            song_duration_sec: 0.01,
            estimate: PitchEstimate {
                freq_hz: Some(midi_to_hz(midi)),
                midi: Some(midi),
                confidence: 0.95,
                rms: 0.2,
                peak: 0.3,
                clipped: false,
            },
            scorable: false,
        }));
    }
    h.ctrl.poll_background_events();
}

fn tones(commands: &[AudioCommand]) -> Vec<f64> {
    commands
        .iter()
        .filter_map(|c| match c {
            AudioCommand::TriggerReferenceTone { midi, .. } => Some(*midi),
            _ => None,
        })
        .collect()
}

fn warmup_target(h: &TestHarness) -> Option<f64> {
    h.ctrl
        .warmup
        .as_ref()
        .and_then(|w| w.current_step())
        .map(|s| s.target_midi)
}

#[test]
fn warmup_needs_a_saved_range() {
    let mut h = TestHarness::new();
    h.ctrl.set_active_tab(ActiveTab::Profile);
    let _ = h.audio.take_commands();
    assert_eq!(
        h.ctrl.warmup_unavailable_reason().as_deref(),
        Some("Save a comfortable range to generate a warm-up.")
    );
    h.ctrl.start_warmup();
    assert!(h.ctrl.warmup.is_none());
    let commands = h.audio.take_commands();
    assert!(tones(&commands).is_empty());
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, AudioCommand::StartMicCapture)),
        "no capture without a warm-up"
    );
}

#[test]
fn starting_a_warmup_plays_the_first_root_and_starts_the_mic() {
    let mut h = warmup_harness("A2", "C4");
    assert_eq!(h.ctrl.warmup_unavailable_reason(), None);
    h.ctrl.start_warmup();
    assert_eq!(warmup_target(&h), Some(45.0));
    let commands = h.audio.take_commands();
    assert_eq!(tones(&commands), vec![45.0]);
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, AudioCommand::StartMicCapture))
    );
}

#[test]
fn holding_each_note_steps_through_the_warmup() {
    let mut h = warmup_harness("A2", "C4");
    h.ctrl.start_warmup();
    set_mic(&mut h, false);
    let _ = h.audio.take_commands();
    sing_midi(&mut h, 45.0, 0.5);
    assert_eq!(warmup_target(&h), Some(47.0));
    sing_midi(&mut h, 47.0, 0.5);
    assert_eq!(warmup_target(&h), Some(49.0));
    assert_eq!(h.ctrl.warmup.as_ref().unwrap().matched, 2);
    assert!(
        tones(&h.audio.take_commands()).is_empty(),
        "no tone mid-repetition"
    );
}

#[test]
fn frames_during_a_reference_tone_do_not_count() {
    let mut h = warmup_harness("A2", "C4");
    h.ctrl.start_warmup();
    set_mic(&mut h, true);
    sing_midi(&mut h, 45.0, 1.0);
    let w = h.ctrl.warmup.as_ref().unwrap();
    assert_eq!((w.matched, w.hold_sec), (0, 0.0));
    assert_eq!(warmup_target(&h), Some(45.0));
}

#[test]
fn a_new_repetition_plays_its_root() {
    let mut h = warmup_harness("A2", "C4");
    h.ctrl.start_warmup();
    set_mic(&mut h, false);
    let _ = h.audio.take_commands();
    for _ in 0..8 {
        h.ctrl.skip_warmup_note();
    }
    assert!(tones(&h.audio.take_commands()).is_empty());
    sing_midi(&mut h, 45.0, 0.5);
    assert_eq!(warmup_target(&h), Some(46.0));
    assert_eq!(tones(&h.audio.take_commands()), vec![46.0]);
    // Skipping into a repetition plays its root too.
    for _ in 0..9 {
        h.ctrl.skip_warmup_note();
    }
    assert_eq!(warmup_target(&h), Some(47.0));
    assert_eq!(tones(&h.audio.take_commands()), vec![47.0]);
    h.ctrl.replay_warmup_note();
    assert_eq!(tones(&h.audio.take_commands()), vec![47.0]);
}

#[test]
fn finishing_the_warmup_stops_the_mic_and_keeps_the_range() {
    let mut h = warmup_harness("A2", "E3");
    let before = h.ctrl.active_profile().unwrap().comfortable_range;
    h.ctrl.start_warmup();
    set_mic(&mut h, false);
    for _ in 0..8 {
        h.ctrl.skip_warmup_note();
    }
    let _ = h.audio.take_commands();
    sing_midi(&mut h, 45.0, 0.5);
    let w = h.ctrl.warmup.as_ref().unwrap();
    assert!(!w.active);
    assert_eq!((w.matched, w.skipped), (1, 8));
    let commands = h.audio.take_commands();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, AudioCommand::StopMicCapture))
    );
    assert!(tones(&commands).is_empty());
    assert_eq!(h.ctrl.active_profile().unwrap().comfortable_range, before);
}

#[test]
fn stopping_the_warmup_stops_the_mic() {
    let mut h = warmup_harness("A2", "C4");
    h.ctrl.start_warmup();
    set_mic(&mut h, false);
    let _ = h.audio.take_commands();
    h.ctrl.stop_warmup();
    assert!(!h.ctrl.warmup.as_ref().unwrap().active);
    assert!(
        h.audio
            .take_commands()
            .iter()
            .any(|c| matches!(c, AudioCommand::StopMicCapture))
    );
}

#[test]
fn warmup_and_range_exercise_never_run_together() {
    let mut h = warmup_harness("A2", "C4");
    h.ctrl.start_range_exercise();
    h.ctrl.start_warmup();
    assert!(!h.ctrl.range_exercise.as_ref().unwrap().active);
    assert!(h.ctrl.warmup.as_ref().unwrap().active);
    h.ctrl.start_range_exercise();
    assert!(h.ctrl.range_exercise.as_ref().unwrap().active);
    assert!(!h.ctrl.warmup.as_ref().unwrap().active);
}

#[test]
fn warmup_only_listens_on_the_profile_tab() {
    let mut h = warmup_harness("A2", "C4");
    h.ctrl.start_warmup();
    // Practice keeps the microphone on for sing-along, so frames still arrive there.
    h.ctrl.set_active_tab(ActiveTab::Practice);
    set_mic(&mut h, false);
    let _ = h.audio.take_commands();
    sing_midi(&mut h, 45.0, 0.5);
    assert_eq!(h.ctrl.warmup.as_ref().unwrap().matched, 0);
    assert_eq!(warmup_target(&h), Some(45.0));
    assert!(tones(&h.audio.take_commands()).is_empty());
    // Back on the Profile tab it carries on where it was.
    h.ctrl.set_active_tab(ActiveTab::Profile);
    sing_midi(&mut h, 45.0, 0.5);
    assert_eq!(warmup_target(&h), Some(47.0));
}

#[test]
fn leaving_the_profile_tab_pauses_warmup_capture() {
    let mut h = warmup_harness("A2", "C4");
    h.ctrl.start_warmup();
    set_mic(&mut h, false);
    let _ = h.audio.take_commands();
    h.ctrl.set_active_tab(ActiveTab::Library);
    assert!(
        h.audio
            .take_commands()
            .iter()
            .any(|c| matches!(c, AudioCommand::StopMicCapture))
    );
    let mut tel = h.base_telemetry();
    tel.mic_status = MicStatus::Inactive;
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
    h.ctrl.poll_background_events();
    h.ctrl.set_active_tab(ActiveTab::Profile);
    assert!(
        h.audio
            .take_commands()
            .iter()
            .any(|c| matches!(c, AudioCommand::StartMicCapture))
    );
    assert!(h.ctrl.warmup.as_ref().unwrap().active);
}

// ---- Plan 13 Task 3: MIDI melodies in the controller ----

/// A key with its start and end beat.
type BeatNote = (u8, u32, u32);

/// Writes a MIDI file with one track per part, at 120 BPM (half a second a beat).
fn write_midi_file(
    h: &TestHarness,
    file: &str,
    parts: &[(&str, &[BeatNote])],
) -> std::path::PathBuf {
    let tracks: Vec<_> = parts
        .iter()
        .map(|(name, notes)| {
            let mut title = vec![0xFF, 0x03, name.len() as u8];
            title.extend(name.as_bytes());
            let mut track = vec![(0, title)];
            let mut beat = 0;
            for &(key, start, end) in *notes {
                track.push(((start - beat) * 480, vec![0x90, key, 100]));
                track.push(((end - start) * 480, vec![0x80, key, 0]));
                beat = end;
            }
            track
        })
        .collect();
    let path = h._tmp.path().join(file);
    std::fs::write(&path, smf_bytes(1, 480, &tracks)).unwrap();
    path
}

/// Active targets as `(midi, start, end)`.
fn targets(h: &TestHarness) -> Vec<(f64, f64, f64)> {
    h.ctrl
        .active_notes()
        .iter()
        .map(|n| (n.midi_center, n.start_sec, n.end_sec))
        .collect()
}

fn set_playhead(h: &mut TestHarness, position_sec: f64) {
    let mut tel = h.base_telemetry();
    tel.position_sec = position_sec;
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
    h.ctrl.poll_background_events();
}

const ANALYSED: [(f64, f64, f64); 1] = [(57.0, 0.2, 2.6)];

#[test]
fn importing_midi_with_a_single_part_replaces_the_melody_until_undone() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.piano_roll.selected_note_id = Some(1);
    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(60, 1, 2), (62, 2, 4)])]);
    h.ctrl.import_melody_midi(&midi);
    assert_eq!(targets(&h), [(60.0, 0.5, 1.0), (62.0, 1.0, 2.0)]);
    assert_eq!(h.ctrl.active_notes()[0].sample_rate_hz, 44_100);
    assert!(h.ctrl.midi_parts.is_empty());
    assert_eq!(h.ctrl.piano_roll.selected_note_id, None);
    assert!(h.ctrl.melody_unsaved());
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Imported 2 notes from \"Tune\". Save Revision to keep them.")
    );
    // Nothing is stored yet.
    let track_id = h.ctrl.loaded_track.as_ref().unwrap().id.clone();
    let stored = |h: &TestHarness| {
        let rev = h.ctrl.db.get_latest_melody_revision(&track_id);
        rev.unwrap().unwrap().notes.len()
    };
    assert_eq!(stored(&h), 1);

    h.ctrl.melody_editor.as_mut().unwrap().undo();
    assert_eq!(targets(&h), ANALYSED);
    assert!(!h.ctrl.melody_unsaved());

    h.ctrl.melody_editor.as_mut().unwrap().redo();
    h.ctrl.save_current_melody_revision();
    assert!(!h.ctrl.melody_unsaved());
    assert_eq!(stored(&h), 2);
}

#[test]
fn midi_import_says_what_was_left_out() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    // Two chord notes under E4, then a key above C7.
    let path = h._tmp.path().join("chord.mid");
    let on = |key| (0, vec![0x90, key, 100]);
    let track = vec![
        on(60),
        on(62),
        on(64),
        (480, vec![0x80, 60, 0]),
        (0, vec![0x80, 62, 0]),
        (0, vec![0x80, 64, 0]),
        on(100),
        (480, vec![0x80, 100, 0]),
    ];
    std::fs::write(&path, smf_bytes(0, 480, &[track])).unwrap();
    h.ctrl.import_melody_midi(&path);
    assert_eq!(targets(&h), [(64.0, 0.0, 0.5)]);
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some(
            "Imported 1 note from \"Track 1\". Left out 2 lower chord notes. Left out 1 note outside C1–C7 or too short to sing. Save Revision to keep them."
        )
    );
}

#[test]
fn several_midi_parts_wait_for_a_choice() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let midi = write_midi_file(
        &h,
        "band.mid",
        &[
            ("Bass", &[(36, 0, 4)]),
            ("Vocals", &[(60, 0, 1), (64, 1, 2)]),
        ],
    );
    h.ctrl.import_melody_midi(&midi);
    assert_eq!(targets(&h), ANALYSED, "nothing changes before a choice");
    let labels: Vec<_> = h.ctrl.midi_parts.iter().map(|p| p.label()).collect();
    assert_eq!(labels, ["Bass (1 note, C2–C2)", "Vocals (2 notes, C4–E4)"]);
    h.ctrl.use_midi_part(1);
    assert_eq!(targets(&h), [(60.0, 0.0, 0.5), (64.0, 0.5, 1.0)]);
    assert!(h.ctrl.midi_parts.is_empty());
    h.ctrl.use_midi_part(1); // A stale click does nothing.
    assert_eq!(targets(&h).len(), 2);
}

#[test]
fn a_bad_midi_file_leaves_the_melody_alone() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let huge = h._tmp.path().join("huge.mid");
    std::fs::write(&huge, vec![0_u8; 1024 * 1024 + 1]).unwrap();
    let audio = h._tmp.path().join("speed_a3.wav");
    std::fs::write(h._tmp.path().join("text.mid"), "not midi").unwrap();
    for (path, expected) in [
        (h._tmp.path().join("missing.mid"), "MIDI import failed"),
        (h._tmp.path().join("text.mid"), "not a readable MIDI file"),
        (huge, "larger than 1 MiB"),
        (audio, "not a readable MIDI file"),
    ] {
        h.ctrl.clear_error();
        h.ctrl.import_melody_midi(&path);
        let error = h.ctrl.last_error.clone().unwrap_or_default();
        assert!(error.contains(expected), "{error:?} lacks {expected:?}");
        assert_eq!(targets(&h), ANALYSED);
        assert!(!h.ctrl.melody_unsaved());
    }
}

#[test]
fn midi_needs_an_analysed_track() {
    let mut h = TestHarness::new();
    let wav = h.make_wav("fresh.wav", 220.0, 3.0);
    h.ctrl.handle_import_paths(std::slice::from_ref(&wav));
    let import = h.worker.take_import_requests().remove(0);
    let batch = scan_and_probe_paths(&import.paths, &AtomicBool::new(false));
    h.worker.push_event(WorkerEvent::ImportCompleted {
        request_id: import.request_id,
        batch,
    });
    h.ctrl.poll_background_events();
    let track_id = h.ctrl.track_items[0].track.id.clone();
    decode_and_open(&mut h, track_id);
    let reason = "Analyse this track before importing or exporting its melody.";
    assert_eq!(h.ctrl.midi_unavailable_reason(), Some(reason));

    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(60, 0, 1)])]);
    h.ctrl.import_melody_midi(&midi);
    assert!(h.ctrl.active_notes().is_empty());
    assert!(h.ctrl.last_error.as_deref().unwrap().contains(reason));

    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    assert_eq!(h.ctrl.midi_unavailable_reason(), None);
}

#[test]
fn a_midi_melody_gives_a_track_without_vocals_a_range() {
    let mut h = TestHarness::new();
    let mut analysis = synthetic_analysis_for(Vec::new(), 44_100, 3.0);
    analysis.quality_state = AnalysisQualityState::InsufficientVocalEvidence;
    open_analysed_track(&mut h, analysis);
    assert_eq!(h.ctrl.midi_unavailable_reason(), None);
    let low = |h: &TestHarness| {
        let range = h.ctrl.track_items[0].range_summary.clone();
        range.unwrap().sustained_low.map(|e| e.midi)
    };
    assert_eq!(low(&h), None);
    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(60, 0, 1), (64, 1, 4)])]);
    h.ctrl.import_melody_midi(&midi);
    h.ctrl.save_current_melody_revision();
    assert_eq!(low(&h), Some(60.0));
}

#[test]
fn midi_melody_starts_at_the_playhead() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(60, 0, 1), (62, 2, 3)])]);
    h.ctrl.import_melody_midi(&midi);
    set_playhead(&mut h, 0.75);
    h.ctrl.start_melody_at_playhead();
    assert_eq!(targets(&h), [(60.0, 0.75, 1.25), (62.0, 1.75, 2.25)]);
    h.ctrl.melody_editor.as_mut().unwrap().undo();
    assert_eq!(targets(&h)[0], (60.0, 0.0, 0.5));
}

#[test]
fn saving_a_midi_melody_drops_notes_past_the_end() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h); // 3 s long: beat 6.
    let midi = write_midi_file(
        &h,
        "tune.mid",
        &[("Tune", &[(60, 0, 1), (62, 5, 7), (64, 8, 9)])],
    );
    h.ctrl.import_melody_midi(&midi);
    assert_eq!(targets(&h).len(), 3, "kept until saved, so it can be moved");
    assert_eq!(
        h.ctrl.melody_past_end_readout().as_deref(),
        Some("1 note is past the end of the song. Save Revision leaves it out.")
    );
    h.ctrl.save_current_melody_revision();
    assert_eq!(targets(&h), [(60.0, 0.0, 0.5), (62.0, 2.5, 3.0)]);
    assert_eq!(h.ctrl.melody_past_end_readout(), None);
    assert!(!h.ctrl.melody_unsaved());
    let saved = &h.ctrl.loaded_revision.as_ref().unwrap().notes;
    assert_eq!(saved.len(), 2);
}

#[test]
fn a_pass_against_an_unsaved_midi_melody_is_not_saved() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(57, 0, 5)])]);
    h.ctrl.import_melody_midi(&midi);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    push_sung_frames(&h, 2, 1.0, 0.0, 2.5);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    assert!(
        h.ctrl.last_score_summary.is_some(),
        "still scored on screen"
    );
    assert!(h.ctrl.track_attempts.is_empty());
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some(
            "This pass was not added to your history: the melody has unsaved changes. Save Revision first."
        )
    );

    h.ctrl.save_current_melody_revision();
    h.ctrl.play();
    push_playing_telemetry(&h, 3, 1.0);
    push_sung_frames(&h, 3, 1.0, 0.0, 2.5);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert_eq!(
        h.ctrl.track_attempts[0].melody_revision_id,
        h.ctrl.loaded_revision.as_ref().unwrap().id
    );
}

#[test]
fn importing_or_moving_a_midi_melody_mid_pass_discards_its_samples() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(57, 1, 5)])]);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    push_sung_frames(&h, 2, 1.0, 0.2, 1.0);
    h.ctrl.poll_background_events();
    assert!(!h.ctrl.pass_samples.is_empty());
    h.ctrl.import_melody_midi(&midi);
    assert!(h.ctrl.pass_samples.is_empty());

    push_sung_frames(&h, 2, 1.0, 1.0, 1.5);
    h.ctrl.poll_background_events();
    assert!(!h.ctrl.pass_samples.is_empty());
    h.ctrl.start_melody_at_playhead();
    assert!(h.ctrl.pass_samples.is_empty());
}

#[test]
fn midi_export_writes_the_melody_and_refuses_other_extensions() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    assert_eq!(h.ctrl.midi_export_file_name(), "speed_a3.mid");
    let path = h._tmp.path().join("out.MID");
    h.ctrl.export_melody_midi(&path);
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Exported 1 note to out.MID.")
    );
    let parts = read_midi_parts(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(parts[0].label(), "speed_a3 (1 note, A3–A3)");

    // An export can never replace a song.
    let song = h._tmp.path().join("speed_a3.wav");
    let before = std::fs::read(&song).unwrap();
    h.ctrl.export_melody_midi(&song);
    assert_eq!(std::fs::read(&song).unwrap(), before);
    assert_eq!(
        h.ctrl.last_error.as_deref(),
        Some("MIDI export failed: Choose a file name ending in .mid.")
    );

    // Everything marked as accompaniment: there is no melody to write.
    h.ctrl.melody_editor.as_mut().unwrap().set_excluded(1, true);
    let empty = h._tmp.path().join("empty.mid");
    h.ctrl.export_melody_midi(&empty);
    assert!(!empty.exists());
    assert_eq!(
        h.ctrl.last_error.as_deref(),
        Some("MIDI export failed: There are no notes to export.")
    );
}

#[test]
fn midi_export_file_name_is_safe_on_every_platform() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.loaded_track.as_mut().unwrap().title = "AC/DC: Live? ".into();
    assert_eq!(h.ctrl.midi_export_file_name(), "AC-DC- Live-.mid");
    h.ctrl.loaded_track.as_mut().unwrap().title = " ".into();
    assert_eq!(h.ctrl.midi_export_file_name(), "melody.mid");
}

#[test]
fn opening_a_track_forgets_waiting_midi_parts() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let midi = write_midi_file(
        &h,
        "band.mid",
        &[("Bass", &[(36, 0, 4)]), ("Vocals", &[(60, 0, 1)])],
    );
    h.ctrl.import_melody_midi(&midi);
    assert_eq!(h.ctrl.midi_parts.len(), 2);
    let track_id = h.ctrl.loaded_track.as_ref().unwrap().id.clone();
    decode_and_open(&mut h, track_id);
    assert!(h.ctrl.midi_parts.is_empty());
}

/// Re-analyses the open track; the fresh analysis is one G3 note.
fn finish_reanalysis(h: &mut TestHarness) {
    finish_reanalysis_with(h, &[(0.5, 1.5)]);
}

/// Re-analyses the open track; the fresh analysis is G3 at each of these times.
fn finish_reanalysis_with(h: &mut TestHarness, times: &[(f64, f64)]) {
    let id = loaded_id(h);
    finish_reanalysis_of(h, &id, times);
}

/// As [`finish_reanalysis_with`], for a track that need not be open.
fn finish_reanalysis_of(h: &mut TestHarness, id: &str, times: &[(f64, f64)]) {
    let track = row(h, id).track.clone();
    h.ctrl
        .enqueue_analysis(&track, AnalysisInputMode::IsolatedVocal, 50);
    h.ctrl.pump_analysis_queue();
    let req = h.worker.take_analysis_requests().remove(0);
    let notes = (1..)
        .zip(times)
        .map(|(id, &(start, end))| {
            NoteEvent::new(id, start, end, 44_100, 55.0, ConfidenceClass::Reliable, 0.9)
        })
        .collect();
    h.worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: req.job_id,
        track_id: track.id,
        result: Box::new(synthetic_analysis_for(notes, 44_100, 3.0)),
        stem_cache_path: None,
    });
    h.ctrl.poll_background_events();
}

#[test]
fn reanalysis_reviews_a_saved_midi_melody() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(60, 0, 2), (62, 2, 4)])]);
    h.ctrl.import_melody_midi(&midi);
    h.ctrl.save_current_melody_revision();
    finish_reanalysis(&mut h);
    assert!(h.ctrl.reanalysis_review.is_some());
    assert_eq!(targets(&h).len(), 2);
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [(60.0, 0.0, 1.0), (62.0, 1.0, 2.0)]);
}

/// Moving the extracted melody is a correction too, so reanalysis must ask (ANA-04).
#[test]
fn reanalysis_reviews_an_extracted_melody_moved_without_midi() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    set_playhead(&mut h, 0.4);
    h.ctrl.start_melody_at_playhead();
    h.ctrl.save_current_melody_revision();
    finish_reanalysis(&mut h);
    assert!(h.ctrl.reanalysis_review.is_some());
    assert_eq!(targets(&h)[0].1, 0.4);
}

/// ANA-04: nothing is replaced until the singer answers, and declining keeps the edits.
#[test]
fn finishing_an_analysis_asks_before_replacing_an_unsaved_midi_melody() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(60, 0, 2)])]);
    h.ctrl.import_melody_midi(&midi);
    finish_reanalysis(&mut h);
    let id = loaded_id(&h);
    assert_eq!(targets(&h), [(60.0, 0.0, 1.0)]);
    assert_eq!(asked_about(&h), Some(id.as_str()));
    assert!(h.ctrl.db.get_pending_reanalysis(&id).unwrap().is_some());
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);

    h.ctrl.cancel_reanalysis_review();
    assert_eq!(targets(&h), [(60.0, 0.0, 1.0)]);
    assert!(h.ctrl.melody_unsaved(), "still for the singer to save");
}

// ---- Plan 14 Task 3: take recording ----

/// The rate of the simulated microphone. Low, so long takes stay small.
const TAKE_RATE: u32 = 100;

/// A practice track open with take recording on.
fn take_harness() -> TestHarness {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let store = take_store(&h);
    h.ctrl.use_take_store(store);
    h.ctrl.set_record_takes(true);
    h
}

fn take_store(h: &TestHarness) -> TakeStore {
    TakeStore::open(h._tmp.path().join("takes")).unwrap()
}

fn push_take_audio(h: &TestHarness, generation_id: u64, start_frame: i64, samples: &[f32]) {
    h.audio.push_event(AudioEvent::TakeAudio {
        generation_id,
        sample_rate_hz: TAKE_RATE,
        start_frame,
        samples: samples.to_vec(),
    });
}

/// Plays and sings the note on `generation_id`, with `samples` as the microphone audio.
fn sing_with_audio(h: &mut TestHarness, generation_id: u64, samples: &[f32]) {
    h.ctrl.play();
    push_playing_telemetry(h, generation_id, 1.0);
    push_take_audio(h, generation_id, 1_000, samples);
    push_sung_frames(h, generation_id, 1.0, 0.0, 2.5);
    h.ctrl.poll_background_events();
}

/// Does the I/O worker's part for every take waiting to be written.
fn write_takes(h: &mut TestHarness) {
    for req in h.worker.take_save_requests() {
        h.worker.push_event(req.run());
    }
    h.ctrl.poll_background_events();
}

/// One saved pass and its written take, returning the attempt's ID.
fn record_a_take(h: &mut TestHarness, generation_id: u64) -> String {
    sing_with_audio(h, generation_id, &[0.5; 40]);
    h.ctrl.pause();
    write_takes(h);
    let id = h.ctrl.track_attempts[0].id.clone();
    assert!(h.ctrl.has_take(&id));
    id
}

/// Take files on disk, finished or not.
fn take_files(h: &TestHarness) -> usize {
    std::fs::read_dir(h._tmp.path().join("takes")).map_or(0, Iterator::count)
}

const TAKE_DROPPED: &str = "Some audio was missing, so this pass was saved without its recording.";

#[test]
fn takes_are_off_by_default_and_nothing_is_written() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let store = take_store(&h);
    h.ctrl.use_take_store(store);
    assert!(!h.ctrl.record_takes);
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.pause();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert!(h.worker.take_save_requests().is_empty());
    assert!(
        !h.audio
            .take_commands()
            .iter()
            .any(|c| matches!(c, AudioCommand::SetTakeRecording(true)))
    );
}

#[test]
fn a_saved_attempt_keeps_its_take() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5, -0.5, 2.0, -2.0]);
    push_take_audio(&h, 2, 1_004, &[0.25]);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    let id = h.ctrl.track_attempts[0].id.clone();
    assert!(!h.ctrl.has_take(&id), "not offered until it is written");
    write_takes(&mut h);

    assert!(h.ctrl.has_take(&id));
    assert_eq!(h.ctrl.takes_bytes(), 44 + 2 * 5);
    let bytes = std::fs::read(take_store(&h).path(&id).unwrap()).unwrap();
    let samples: Vec<i16> = bytes[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    assert_eq!(samples, [16_384, -16_384, 32_767, -32_767, 8_192]);
}

#[test]
fn a_pass_that_is_not_saved_keeps_no_take() {
    let mut h = take_harness();
    h.ctrl.set_practice_mode(PracticeMode::ListenOnly);
    let mut tel = h.base_telemetry();
    tel.mode = PracticeMode::ListenOnly;
    tel.playing = true;
    tel.generation_id = 2;
    h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
    push_take_audio(&h, 2, 0, &[0.5; 40]);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    assert!(h.worker.take_save_requests().is_empty(), "listen-only");

    let midi = write_midi_file(&h, "tune.mid", &[("Tune", &[(57, 0, 5)])]);
    h.ctrl.import_melody_midi(&midi);
    sing_with_audio(&mut h, 3, &[0.5; 40]);
    h.ctrl.pause();
    assert!(h.ctrl.track_attempts.is_empty());
    assert!(h.worker.take_save_requests().is_empty(), "unsaved melody");
}

#[test]
fn a_new_pass_drops_the_previous_audio() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.audio.push_event(AudioEvent::LoopPassCompleted {
        completed_generation_id: 2,
        new_generation_id: 3,
    });
    push_take_audio(&h, 3, 1_040, &[0.25; 10]);
    push_sung_frames(&h, 3, 1.0, 0.0, 2.5);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    let lengths: Vec<usize> = h
        .worker
        .take_save_requests()
        .iter()
        .map(|r| r.samples.len())
        .collect();
    assert_eq!(lengths, [40, 10]);
}

#[test]
fn late_audio_after_a_pass_ends_starts_no_take() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.pause();
    assert_eq!(h.worker.take_save_requests().len(), 1);
    push_take_audio(&h, 2, 1_040, &[0.9; 40]);
    h.ctrl.poll_background_events();

    // The next pass gets only its own audio, even before telemetry names its generation.
    sing_with_audio(&mut h, 3, &[0.1; 5]);
    h.ctrl.pause();
    assert_eq!(h.worker.take_save_requests()[0].samples.len(), 5);
}

#[test]
fn changing_octave_mid_pass_drops_the_audio_so_far() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.set_octave_shift(-1);
    h.ctrl.set_octave_shift(0);
    push_take_audio(&h, 2, 1_040, &[0.25; 7]);
    push_sung_frames(&h, 2, 1.0, 0.0, 2.5);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    assert_eq!(h.worker.take_save_requests()[0].samples.len(), 7);
}

#[test]
fn a_gap_or_fault_drops_the_take_but_keeps_the_attempt() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    push_take_audio(&h, 2, 1_050, &[0.5; 40]);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert!(h.worker.take_save_requests().is_empty(), "ten frames lost");
    assert_eq!(h.ctrl.status_banner.as_deref(), Some(TAKE_DROPPED));

    sing_with_audio(&mut h, 3, &[0.5; 40]);
    h.audio.push_event(AudioEvent::StreamDiscontinuity {
        reason: "Overflow.".into(),
        generation_id: 3,
    });
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.track_attempts.len(), 2);
    assert!(h.worker.take_save_requests().is_empty(), "overrun");
    let banner = h.ctrl.status_banner.clone().unwrap();
    assert!(banner.starts_with("Overflow."), "{banner}");
    assert!(banner.contains(TAKE_DROPPED), "{banner}");
}

#[test]
fn a_take_stops_growing_at_ten_minutes() {
    let mut h = take_harness();
    let ten_minutes = 600 * TAKE_RATE as usize;
    sing_with_audio(&mut h, 2, &vec![0.5; ten_minutes - 10]);
    push_take_audio(&h, 2, 1_000 + ten_minutes as i64 - 10, &[0.5; 30]);
    push_take_audio(&h, 2, 1_020 + ten_minutes as i64, &[0.5; 30]);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    assert_eq!(h.worker.take_save_requests()[0].samples.len(), ten_minutes);
}

#[test]
fn turning_recording_off_mid_pass_discards_the_audio() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.set_record_takes(false);
    push_take_audio(&h, 2, 1_040, &[0.5; 40]);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert!(h.worker.take_save_requests().is_empty());
    let sent: Vec<bool> = h
        .audio
        .take_commands()
        .iter()
        .filter_map(|c| match c {
            AudioCommand::SetTakeRecording(on) => Some(*on),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [true, false]);
}

#[test]
fn deleting_an_attempt_track_profile_or_everything_deletes_takes() {
    type Delete = fn(&mut AppController, &str);
    let ways: [(&str, Delete); 5] = [
        ("take", |c, id| c.delete_take(id)),
        ("attempt", |c, id| c.delete_attempt(id)),
        ("track", |c, _| {
            let track = c.track_items[0].track.id.clone();
            c.delete_track_data(&track);
        }),
        ("profile", |c, _| {
            c.request_delete_profile();
            c.discard_edits_and_continue();
        }),
        ("everything", |c, _| c.delete_all_local_data()),
    ];
    for (what, delete) in ways {
        let mut h = take_harness();
        let singer = h.ctrl.active_profile_id.clone();
        h.ctrl.add_profile("Second");
        h.ctrl.switch_profile(singer);
        let id = record_a_take(&mut h, 2);
        assert_eq!(take_files(&h), 1);

        delete(&mut h.ctrl, &id);

        assert_eq!(take_files(&h), 0, "{what}");
        assert!(!h.ctrl.has_take(&id), "{what}");
        assert_eq!(h.ctrl.takes_bytes(), 0, "{what}");
        let kept = h.ctrl.db.get_attempt(&id).unwrap().is_some();
        assert_eq!(kept, what == "take", "{what}");
    }
}

#[test]
fn deleting_an_attempt_before_its_take_is_written_leaves_no_audio() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.pause();
    let id = h.ctrl.track_attempts[0].id.clone();
    h.ctrl.delete_attempt(&id);
    write_takes(&mut h);
    assert_eq!(take_files(&h), 0);
    assert!(!h.ctrl.has_take(&id));
}

#[test]
fn a_take_that_cannot_be_written_keeps_the_attempt_and_says_so() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.pause();
    std::fs::remove_dir_all(h._tmp.path().join("takes")).unwrap();
    write_takes(&mut h);
    let id = h.ctrl.track_attempts[0].id.clone();
    assert!(!h.ctrl.has_take(&id));
    let error = h.ctrl.last_error.clone().unwrap_or_default();
    assert!(
        error.starts_with("This pass was saved without its recording"),
        "{error}"
    );
}

#[test]
fn orphaned_takes_are_removed_at_start_up() {
    let mut h = take_harness();
    let id = record_a_take(&mut h, 2);
    let store = take_store(&h);
    store.save("no-such-attempt", TAKE_RATE, &[1, 2]).unwrap();

    h.ctrl.use_take_store(store.clone());

    assert!(store.path("no-such-attempt").is_none());
    assert!(h.ctrl.has_take(&id));
}

#[test]
fn a_database_that_cannot_be_opened_leaves_takes_alone() {
    let tmp = TempDir::new().unwrap();
    let store = TakeStore::open(tmp.path().join("takes")).unwrap();
    store.save("from-before", TAKE_RATE, &[1, 2]).unwrap();
    // A folder where the database should be cannot be opened as one.
    std::fs::create_dir(tmp.path().join("library.sqlite")).unwrap();

    let (_, takes, error) = open_storage(tmp.path());

    assert!(error.is_some());
    assert!(takes.is_none(), "no store, so nothing can be swept");
    assert!(store.path("from-before").is_some());

    std::fs::remove_dir(tmp.path().join("library.sqlite")).unwrap();
    let (_, takes, error) = open_storage(tmp.path());
    assert!(takes.is_some() && error.is_none());
}

#[test]
fn without_a_take_store_recording_is_unavailable() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    assert!(h.ctrl.take_recording_unavailable_reason().is_some());
    h.ctrl.set_record_takes(true);
    assert!(!h.ctrl.record_takes);

    let store = take_store(&h);
    h.ctrl.use_take_store(store);
    assert!(h.ctrl.take_recording_unavailable_reason().is_none());
}

#[test]
fn recording_choice_is_sent_after_a_restart_and_delete_all_turns_it_off() {
    let sent_on = |audio: &FakeAudioHandle| {
        audio
            .take_commands()
            .iter()
            .any(|c| matches!(c, AudioCommand::SetTakeRecording(true)))
    };
    let mut h = take_harness();
    h.audio.take_commands();
    // Saving the display preferences must not lose the choice.
    h.ctrl.save_ui_preferences();
    h.ctrl.record_takes = false;
    let store = take_store(&h);
    h.ctrl.use_take_store(store.clone());
    assert!(h.ctrl.record_takes);
    assert!(sent_on(&h.audio));

    h.ctrl.delete_all_local_data();
    assert!(!h.ctrl.record_takes);
    h.audio.take_commands();
    h.ctrl.use_take_store(store);
    assert!(!h.ctrl.record_takes);
    assert!(!sent_on(&h.audio));
}

#[test]
fn clearing_the_cache_keeps_takes() {
    let mut h = take_harness();
    let id = record_a_take(&mut h, 2);
    h.ctrl.clear_stem_cache();
    assert!(take_store(&h).path(&id).is_some());
}

#[test]
fn diagnostics_do_not_mention_takes() {
    let mut h = take_harness();
    let id = record_a_take(&mut h, 2);
    h.ctrl.export_redacted_diagnostics();
    let report = h.ctrl.last_diagnostic_preview.clone().unwrap();
    assert!(
        !report.contains(&id) && !report.contains("take"),
        "{report}"
    );
}

// ---- Plan 14 Task 4: playing takes ----

/// Does the I/O worker's part for every file waiting to be read.
fn read_files(h: &mut TestHarness) {
    for req in h.worker.take_decode_requests() {
        if req.cancel_flag.load(std::sync::atomic::Ordering::Acquire) {
            continue;
        }
        let event = match decode_audio_file(&req.source_path) {
            Ok(decoded) => WorkerEvent::DecodeCompleted {
                request_id: req.request_id,
                track_id: req.track_id,
                decoded: Box::new(decoded),
                seek_sec: req.seek_sec,
            },
            Err(e) => WorkerEvent::DecodeFailed {
                request_id: req.request_id,
                track_id: req.track_id,
                error: e.to_string(),
            },
        };
        h.worker.push_event(event);
    }
    h.ctrl.poll_background_events();
}

/// Lengths of the takes sent to the audio engine, and whether one was stopped last.
fn sent_takes(h: &TestHarness) -> (Vec<usize>, bool) {
    let commands = h.audio.take_commands();
    let played = commands
        .iter()
        .filter_map(|c| match c {
            AudioCommand::PlayTake { samples, .. } => Some(samples.len()),
            _ => None,
        })
        .collect();
    let stopped = commands.iter().any(|c| matches!(c, AudioCommand::StopTake));
    (played, stopped)
}

#[test]
fn playing_a_take_pauses_the_song() {
    let mut h = take_harness();
    let id = record_a_take(&mut h, 2);
    h.ctrl.play();
    push_playing_telemetry(&h, 3, 1.0);
    h.ctrl.poll_background_events();
    h.audio.take_commands();

    h.ctrl.play_take(&id);
    assert!(
        h.audio
            .take_commands()
            .iter()
            .any(|c| matches!(c, AudioCommand::Pause))
    );
    read_files(&mut h);
    let commands = h.audio.take_commands();
    let Some(AudioCommand::PlayTake {
        sample_rate_hz,
        samples,
    }) = commands.last()
    else {
        panic!("take not played");
    };
    assert_eq!(*sample_rate_hz, TAKE_RATE);
    assert_eq!(samples.len(), 40);
    assert!((samples[0] - 0.5).abs() < 1e-3);

    h.ctrl.stop_take();
    assert!(sent_takes(&h).1);
    h.ctrl.play_take("no-such-attempt");
    assert!(h.worker.take_decode_requests().is_empty());
}

#[test]
fn a_take_and_a_track_load_do_not_disturb_each_other() {
    let mut h = take_harness();
    let id = record_a_take(&mut h, 2);
    let track = h.ctrl.track_items[0].track.id.clone();
    let song_sec = h.ctrl.loaded_track.as_ref().unwrap().duration_sec;
    h.audio.take_commands();

    h.ctrl.open_track_for_practice(&track, None);
    h.ctrl.play_take(&id);
    assert!(h.ctrl.loading_track_id.is_some());
    read_files(&mut h);

    assert!(h.ctrl.loading_track_id.is_none(), "the track still opened");
    let commands = h.audio.take_commands();
    let loaded: Vec<f64> = commands
        .iter()
        .filter_map(|c| match c {
            AudioCommand::LoadSource(s) => Some(s.duration_sec()),
            _ => None,
        })
        .collect();
    assert_eq!(loaded.len(), 1);
    assert!(
        (loaded[0] - song_sec).abs() < 0.01,
        "the song, not the take"
    );
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, AudioCommand::PlayTake { .. }))
    );
}

#[test]
fn starting_something_else_cancels_a_take_still_loading() {
    type Start = fn(&mut AppController, &str);
    let starts: [(&str, Start); 4] = [
        ("open", |c, t| c.open_track_for_practice(t, None)),
        ("play", |c, _| c.play()),
        ("restart", |c, _| c.restart_phrase()),
        ("stop", |c, _| c.stop_take()),
    ];
    for (what, start) in starts {
        let mut h = take_harness();
        let id = record_a_take(&mut h, 2);
        let track = h.ctrl.track_items[0].track.id.clone();
        h.ctrl.play_take(&id);
        start(&mut h.ctrl, &track);
        h.audio.take_commands();
        // The worker may have finished reading before it saw the cancellation.
        for req in h.worker.take_decode_requests() {
            let decoded = decode_audio_file(&req.source_path).unwrap();
            h.worker.push_event(WorkerEvent::DecodeCompleted {
                request_id: req.request_id,
                track_id: req.track_id,
                decoded: Box::new(decoded),
                seek_sec: None,
            });
        }
        h.ctrl.poll_background_events();
        assert!(sent_takes(&h).0.is_empty(), "{what}");
    }
}

#[test]
fn deleting_a_playing_take_stops_it() {
    let mut h = take_harness();
    let first = record_a_take(&mut h, 2);
    let second = record_a_take(&mut h, 3);
    h.ctrl.play_take(&second);
    read_files(&mut h);
    h.audio.take_commands();

    h.ctrl.delete_take(&first);
    assert!(!sent_takes(&h).1, "another take plays on");
    h.ctrl.delete_attempt(&second);
    assert!(sent_takes(&h).1);
}

#[test]
fn a_take_that_cannot_be_read_says_so() {
    let mut h = take_harness();
    let id = record_a_take(&mut h, 2);
    std::fs::write(take_store(&h).path(&id).unwrap(), b"not audio").unwrap();
    h.ctrl.play_take(&id);
    read_files(&mut h);
    assert!(sent_takes(&h).0.is_empty());
    let error = h.ctrl.last_error.clone().unwrap_or_default();
    assert!(error.starts_with("Failed to read the recording"), "{error}");
    assert!(h.ctrl.loaded_track.is_some(), "the song stays open");
}

// ---- Plan 14: findings from the security review ----

#[cfg(unix)]
#[test]
fn delete_all_does_not_claim_success_while_a_recording_remains() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = take_harness();
    record_a_take(&mut h, 2);
    let folder = h._tmp.path().join("takes");
    let set_mode = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o555);
    h.ctrl.delete_all_local_data();
    set_mode(0o755);

    assert_eq!(take_files(&h), 1, "the folder could not be changed");
    let banner = h.ctrl.status_banner.clone().unwrap();
    assert!(
        banner.contains("ecordings could not be deleted"),
        "{banner}"
    );

    h.ctrl.delete_all_local_data();
    assert_eq!(take_files(&h), 0);
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("All local Rusty Voice data deleted.")
    );
}

#[test]
fn delete_all_without_a_take_store_forgets_the_choice_and_says_takes_were_not_checked() {
    let mut h = TestHarness::new();
    let mut prefs = h.ctrl.db.load_ui_preferences().unwrap();
    prefs.record_takes = true;
    h.ctrl.db.save_ui_preferences(&prefs).unwrap();

    h.ctrl.delete_all_local_data();

    assert!(!h.ctrl.db.load_ui_preferences().unwrap().record_takes);
    let banner = h.ctrl.status_banner.clone().unwrap();
    assert!(
        banner.contains("ecordings could not be deleted"),
        "{banner}"
    );
}

/// What one singer sang must never be scored or recorded as another's (HIS-01, PRO-01).
#[test]
fn changing_singer_mid_pass_discards_what_was_sung() {
    type Change = fn(&mut AppController, String);
    let changes: [(&str, Change); 3] = [
        ("switch", |c, other| c.switch_profile(other)),
        ("add", |c, _| c.add_profile("Third")),
        ("delete", |c, _| {
            c.request_delete_profile();
            c.discard_edits_and_continue();
        }),
    ];
    for (what, change) in changes {
        let mut h = take_harness();
        let first = h.ctrl.active_profile_id.clone();
        h.ctrl.add_profile("Second");
        let second = h.ctrl.active_profile_id.clone();
        h.ctrl.switch_profile(first.clone());
        sing_with_audio(&mut h, 2, &[0.5; 40]);

        change(&mut h.ctrl, second);
        assert_ne!(h.ctrl.active_profile_id, first);
        // The rest of the pass belongs to neither singer.
        push_take_audio(&h, 2, 1_040, &[0.5; 40]);
        push_sung_frames(&h, 2, 1.0, 0.0, 2.5);
        h.ctrl.poll_background_events();
        h.ctrl.pause();

        assert!(h.worker.take_save_requests().is_empty(), "{what}");
        assert!(h.ctrl.db.attempt_ids().unwrap().is_empty(), "{what}");

        sing_with_audio(&mut h, 3, &[0.5; 40]);
        h.ctrl.pause();
        assert_eq!(h.worker.take_save_requests().len(), 1, "{what}: next pass");
    }

    // Choosing the singer who is already active changes nothing.
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.switch_profile(h.ctrl.active_profile_id.clone());
    h.ctrl.pause();
    assert_eq!(h.worker.take_save_requests().len(), 1);
}

#[test]
fn delete_all_waits_for_a_recording_still_being_written() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.pause();
    h.ctrl.delete_all_local_data();
    let banner = h.ctrl.status_banner.clone().unwrap();
    assert!(banner.contains("still being finished"), "{banner}");

    write_takes(&mut h);
    assert_eq!(take_files(&h), 0);
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("All local Rusty Voice data deleted.")
    );
}

#[cfg(unix)]
#[test]
fn delete_all_does_not_claim_success_while_the_stem_cache_remains() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = take_harness();
    let folder = h._tmp.path().join("stems");
    std::fs::write(folder.join("song.rvstem"), b"stem").unwrap();
    let set_mode = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o555);
    h.ctrl.delete_all_local_data();
    set_mode(0o755);
    let banner = h.ctrl.status_banner.clone().unwrap();
    assert!(banner.contains("stem cache could not be"), "{banner}");
}

const DELETED: Option<&str> = Some("All local Rusty Voice data deleted.");

/// An import that is still scanning must not bring songs back after everything is deleted.
#[test]
fn delete_all_ignores_an_import_still_scanning() {
    let mut h = take_harness();
    let wav = h.make_wav("late.wav", 220.0, 1.0);
    h.ctrl.handle_import_paths(std::slice::from_ref(&wav));
    let late = h.worker.take_import_requests().remove(0);
    h.ctrl.delete_all_local_data();
    assert!(late.cancel_flag.load(std::sync::atomic::Ordering::Acquire));
    assert!(!h.ctrl.import_in_progress);

    // The scan had already finished when it was cancelled.
    let batch = scan_and_probe_paths(&late.paths, &AtomicBool::new(false));
    h.worker.push_event(WorkerEvent::ImportCompleted {
        request_id: late.request_id,
        batch,
    });
    h.ctrl.poll_background_events();
    assert!(h.ctrl.track_items.is_empty());
    assert_eq!(h.ctrl.status_banner.as_deref(), DELETED);

    // Importing afterwards works as usual.
    h.ctrl.handle_import_paths(std::slice::from_ref(&wav));
    let next = h.worker.take_import_requests().remove(0);
    let batch = scan_and_probe_paths(&next.paths, &AtomicBool::new(false));
    h.worker.push_event(WorkerEvent::ImportCompleted {
        request_id: next.request_id,
        batch,
    });
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.track_items.len(), 1);
}

/// An analysis can pass its last cancellation check just before it stores the separated
/// vocals, so they may appear after the cache was cleared.
#[test]
fn delete_all_removes_stems_from_an_analysis_that_was_finishing() {
    let mut h = take_harness();
    let track = h.ctrl.track_items[0].track.clone();
    h.ctrl
        .enqueue_analysis(&track, rusty_voice_analysis::AnalysisInputMode::FullMix, 1);
    h.ctrl.pump_analysis_queue();
    let job = h.worker.take_analysis_requests().remove(0);
    h.ctrl.delete_all_local_data();
    assert!(job.cancel_flag.load(std::sync::atomic::Ordering::Acquire));
    let banner = h.ctrl.status_banner.clone().unwrap();
    assert!(banner.contains("still being finished"), "{banner}");

    let stems = h._tmp.path().join("stems").join("late.rvstem");
    std::fs::write(&stems, b"stem").unwrap();
    h.worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: job.job_id,
        track_id: job.track_id,
        result: Box::new(synthetic_analysis_for(Vec::new(), 44_100, 3.0)),
        stem_cache_path: Some(stems.to_string_lossy().into_owned()),
    });
    h.ctrl.poll_background_events();
    assert!(!stems.exists());
    assert_eq!(h.ctrl.status_banner.as_deref(), DELETED);
}

#[cfg(unix)]
#[test]
fn delete_all_reports_a_late_recording_that_could_not_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.pause();
    h.ctrl.delete_all_local_data();
    for request in h.worker.take_save_requests() {
        h.worker.push_event(request.run());
    }
    let folder = h._tmp.path().join("takes");
    let set_mode = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    // The folder can be neither listed nor changed, so what is left is unknown.
    set_mode(0o000);
    h.ctrl.poll_background_events();
    set_mode(0o755);
    assert_eq!(take_files(&h), 1);
    let banner = h.ctrl.status_banner.clone().unwrap();
    assert!(
        banner.contains("ecordings could not be deleted"),
        "{banner}"
    );
}

// ---- Plan 15: analysis outcomes that are not published ----

fn track_status(h: &TestHarness, track_id: &str) -> TrackAnalysisStatus {
    let track = h.ctrl.db.get_track(track_id).unwrap().unwrap();
    // The library list must show the same status as the database.
    let listed = h.ctrl.track_items.iter().find(|i| i.track.id == track_id);
    assert_eq!(listed.unwrap().track.analysis_status, track.analysis_status);
    track.analysis_status
}

fn loaded_id(h: &TestHarness) -> String {
    h.ctrl.loaded_track.as_ref().unwrap().id.clone()
}

/// Queues the open track for analysis again and returns the ID of the started job.
fn start_reanalysis(h: &mut TestHarness) -> u64 {
    let track = h.ctrl.loaded_track.clone().unwrap();
    h.ctrl
        .enqueue_analysis(&track, AnalysisInputMode::IsolatedVocal, 50);
    h.ctrl.pump_analysis_queue();
    h.worker.take_analysis_requests().remove(0).job_id
}

/// A corrected and saved melody, with a fresh analysis waiting for review.
fn waiting_review() -> (TestHarness, String) {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    set_playhead(&mut h, 0.4);
    h.ctrl.start_melody_at_playhead();
    h.ctrl.save_current_melody_revision();
    finish_reanalysis(&mut h);
    assert!(h.ctrl.reanalysis_review.is_some());
    let id = loaded_id(&h);
    (h, id)
}

/// The corrected melody stays in use while the review waits, so the track is not
/// "Analysing", and keeping it must not leave the track stuck there (ANA-04).
#[test]
fn a_reanalysis_waiting_for_review_or_declined_keeps_the_track_ready() {
    let (mut h, id) = waiting_review();
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);
    let before = targets(&h);

    h.ctrl.cancel_reanalysis_review();
    assert!(h.ctrl.reanalysis_review.is_none());
    assert!(h.ctrl.db.get_pending_reanalysis(&id).unwrap().is_none());
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);
    assert_eq!(targets(&h), before);
}

#[test]
fn replacing_after_review_uses_only_the_fresh_analysis() {
    let (mut h, id) = waiting_review();
    h.ctrl.accept_reanalysis_replace();
    assert!(h.ctrl.reanalysis_review.is_none());
    assert_eq!(targets(&h), [(55.0, 0.5, 1.5)]);
    let saved = h.ctrl.db.get_latest_melody_revision(&id).unwrap().unwrap();
    assert!(!saved.user_modified);
    assert_eq!(saved.notes.len(), 1);
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);
}

#[test]
fn cancelling_a_reanalysis_keeps_the_melody_and_its_status() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let id = loaded_id(&h);
    let job_id = start_reanalysis(&mut h);
    h.ctrl.cancel_job(&id);
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);
    h.worker.push_event(WorkerEvent::AnalysisCancelled {
        job_id,
        track_id: id.clone(),
    });
    h.ctrl.poll_background_events();
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);
}

/// The worker reports a cancelled job once it stops, by when the track may be queued again.
#[test]
fn a_late_cancellation_does_not_stop_a_newer_job() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let id = loaded_id(&h);
    let cancelled = start_reanalysis(&mut h);
    h.ctrl.cancel_job(&id);
    let newer = start_reanalysis(&mut h);
    assert_ne!(cancelled, newer);

    h.worker.push_event(WorkerEvent::AnalysisCancelled {
        job_id: cancelled,
        track_id: id.clone(),
    });
    h.ctrl.poll_background_events();
    let job = &h.ctrl.analysis_queue.jobs()[0];
    assert!(matches!(job.state, AnalysisJobState::Running { .. }));
    let track = h.ctrl.db.get_track(&id).unwrap().unwrap();
    assert_eq!(track.analysis_status, TrackAnalysisStatus::Analysing);
    assert_eq!(h.ctrl.db.load_pending_queue_jobs().unwrap().len(), 1);
}

/// A full disk refuses the new rows although smaller writes still work (LIB-03).
#[test]
fn an_analysis_that_cannot_be_saved_is_failed_and_can_be_retried() {
    for reviewed in [false, true] {
        let mut h = TestHarness::new();
        open_practice_track(&mut h);
        if reviewed {
            set_playhead(&mut h, 0.4);
            h.ctrl.start_melody_at_playhead();
            h.ctrl.save_current_melody_revision();
        }
        let id = loaded_id(&h);
        let before = targets(&h);
        let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
        disk.execute_batch(
            "CREATE TRIGGER full_a BEFORE INSERT ON analyses
                 BEGIN SELECT RAISE(FAIL, 'disk full'); END;
             CREATE TRIGGER full_p BEFORE INSERT ON pending_reanalyses
                 BEGIN SELECT RAISE(FAIL, 'disk full'); END;",
        )
        .unwrap();

        finish_reanalysis(&mut h);
        assert!(h.ctrl.last_error.as_ref().unwrap().contains("disk full"));
        assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Failed);
        assert_eq!(targets(&h), before, "the melody in use is kept");
        let job = &h.ctrl.analysis_queue.jobs()[0];
        assert!(
            matches!(&job.state, AnalysisJobState::Failed { error } if error.contains("disk full"))
        );
        assert_eq!(
            h.ctrl.db.load_pending_queue_jobs().unwrap().len(),
            1,
            "the job resumes after a restart"
        );

        disk.execute_batch("DROP TRIGGER full_a; DROP TRIGGER full_p;")
            .unwrap();
        h.ctrl.retry_job(&id);
        h.ctrl.pump_analysis_queue();
        assert_eq!(h.worker.take_analysis_requests().len(), 1);
    }
}

/// AUD-04: losing the device ends the pass at once and keeps it as incomplete.
#[test]
fn losing_the_device_saves_an_incomplete_attempt_once() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    h.ctrl.set_monitoring(true, 0.5);
    push_playing_telemetry(&h, 2, 1.0);
    push_sung_frames(&h, 2, 1.0, 0.2, 1.4);
    h.audio.push_event(AudioEvent::DeviceLost {
        reason: "Unplugged".into(),
    });
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert_eq!(h.ctrl.track_attempts[0].completion_status, "incomplete");
    assert!(h.ctrl.live_trace.is_empty());
    assert!(!h.ctrl.monitoring_enabled_ui);
    assert_eq!(h.ctrl.device_loss_banner.as_deref(), Some("Unplugged"));

    h.ctrl.pause();
    let id = loaded_id(&h);
    let profile = h.ctrl.active_profile().unwrap().id.clone();
    let (saved, _) = h.ctrl.db.list_attempts(&profile, &id).unwrap();
    assert_eq!(saved.len(), 1, "stopping afterwards does not save it again");
}

/// A track that cannot be read must not leave its job running, which blocks the queue.
#[test]
fn an_unreadable_track_fails_its_job_instead_of_blocking_the_queue() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let id = loaded_id(&h);
    let job_id = start_reanalysis(&mut h);
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    disk.execute_batch("UPDATE tracks SET duration_sec = 'damaged';")
        .unwrap();
    h.worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id,
        track_id: id.clone(),
        result: Box::new(synthetic_analysis_for(Vec::new(), 44_100, 3.0)),
        stem_cache_path: None,
    });
    h.ctrl.poll_background_events();
    let job = &h.ctrl.analysis_queue.jobs()[0];
    assert!(matches!(job.state, AnalysisJobState::Failed { .. }));

    disk.execute_batch("UPDATE tracks SET duration_sec = 3.0;")
        .unwrap();
    h.ctrl.retry_job(&id);
    h.ctrl.pump_analysis_queue();
    assert_eq!(h.worker.take_analysis_requests().len(), 1);
}

/// The engine starts a generation when it pauses and another when it plays again.
#[test]
fn singing_again_after_a_pause_saves_two_attempts_and_no_empty_one() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    for generation_id in [2, 4] {
        h.ctrl.play();
        push_playing_telemetry(&h, generation_id, 1.0);
        push_sung_frames(&h, generation_id, 1.0, 0.2, 2.6);
        h.ctrl.poll_background_events();
        h.ctrl.pause();
        let mut paused = h.base_telemetry();
        paused.playing = false;
        paused.generation_id = generation_id + 1;
        h.audio.push_event(AudioEvent::Telemetry(Box::new(paused)));
        h.ctrl.poll_background_events();
        h.ctrl.pause();
    }
    let attempts = &h.ctrl.track_attempts;
    assert_eq!(attempts.len(), 2);
    for attempt in attempts {
        assert_eq!(attempt.completion_status, "completed");
        assert!(attempt.summary.overall_score.unwrap() > 90.0);
    }
}

// --- Plan 16: incremental import ---

/// Starts an import and returns its request ID.
fn start_import(h: &mut TestHarness) -> u64 {
    h.ctrl.handle_import_paths(&["folder".into()]);
    h.worker.take_import_requests().remove(0).request_id
}

/// Reports files read so far, with the import still going on.
fn import_found(h: &mut TestHarness, request_id: u64, paths: &[std::path::PathBuf]) {
    let batch = scan_and_probe_paths(paths, &AtomicBool::new(false));
    h.worker
        .push_event(WorkerEvent::ImportProgress { request_id, batch });
    h.ctrl.poll_background_events();
}

fn import_ended(h: &mut TestHarness, request_id: u64, paths: &[std::path::PathBuf]) {
    let batch = scan_and_probe_paths(paths, &AtomicBool::new(false));
    h.worker
        .push_event(WorkerEvent::ImportCompleted { request_id, batch });
    h.ctrl.poll_background_events();
}

/// Title, path and status of every listed track, in order.
fn listed(h: &TestHarness) -> Vec<(String, String, TrackAnalysisStatus)> {
    h.ctrl
        .track_items
        .iter()
        .map(|i| {
            let t = &i.track;
            (t.title.clone(), t.source_path.clone(), t.analysis_status)
        })
        .collect()
}

/// Core journey 1: a track can be opened, and is analysed, before the scan has ended.
#[test]
fn tracks_can_be_used_while_the_folder_is_still_scanned() {
    let mut h = TestHarness::new();
    let first = h.make_wav("first.wav", 220.0, 1.0);
    let request = start_import(&mut h);
    import_found(&mut h, request, std::slice::from_ref(&first));

    assert!(h.ctrl.import_in_progress);
    assert_eq!(listed(&h).len(), 1);
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Scanning… tracks added so far: 1")
    );
    assert_eq!(h.worker.take_analysis_requests().len(), 1);
    let id = h.ctrl.track_items[0].track.id.clone();
    h.ctrl.open_track_for_practice(&id, None);
    assert_eq!(h.worker.take_decode_requests()[0].source_path, first);

    import_ended(&mut h, request, &[]);
    assert!(!h.ctrl.import_in_progress);
    assert_eq!(listed(&h).len(), 1);
}

/// LIB-01: totals and failures cover the whole import, and the list is what a full
/// refresh would show, including tracks found at a new path.
#[test]
fn an_import_in_groups_ends_with_the_whole_result() {
    let mut h = TestHarness::new();
    h.ctrl.set_queue_paused(true);
    let old = h.make_wav("Old.wav", 200.0, 0.5);
    h.ctrl.commit_import_batch(scan_and_probe_paths(
        std::slice::from_ref(&old),
        &AtomicBool::new(false),
    ));
    let moved = h._tmp.path().join("elsewhere.wav");
    std::fs::rename(&old, &moved).unwrap();
    let broken = h._tmp.path().join("broken.flac");
    std::fs::write(&broken, b"broken").unwrap();
    let missing = h._tmp.path().join("missing.wav");
    let (zeta, alpha, mid) = (
        h.make_wav("zeta.wav", 220.0, 0.5),
        h.make_wav("Alpha.wav", 230.0, 0.5),
        h.make_wav("mid.wav", 240.0, 0.5),
    );

    let request = start_import(&mut h);
    import_found(&mut h, request, &[zeta, broken]);
    import_found(&mut h, request, &[moved.clone(), alpha]);
    import_ended(&mut h, request, &[mid, missing]);

    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Imported 3 tracks (1 unchanged, 0 unsupported ignored, 2 failed).")
    );
    assert_eq!(h.ctrl.import_failures.len(), 2);
    assert!(h.ctrl.import_failures[0].starts_with("broken.flac"));
    let shown = listed(&h);
    let titles: Vec<&str> = shown.iter().map(|t| t.0.as_str()).collect();
    assert_eq!(titles, ["Alpha", "mid", "Old", "zeta"]);
    assert_eq!(shown[2].1, moved.to_string_lossy());
    h.ctrl.refresh_library();
    assert_eq!(shown, listed(&h));

    // The next import starts with no failures.
    start_import(&mut h);
    assert!(h.ctrl.import_failures.is_empty());
}

/// A group is saved whole or not at all, and the rest of the folder is still imported.
#[test]
fn a_group_that_cannot_be_saved_is_reported_and_leaves_nothing_behind() {
    let mut h = TestHarness::new();
    h.ctrl.set_queue_paused(true);
    let paths = [
        h.make_wav("a.wav", 220.0, 0.5),
        h.make_wav("b.wav", 230.0, 0.5),
        h.make_wav("c.wav", 240.0, 0.5),
    ];
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    disk.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON analysis_queue WHEN NEW.track_title = 'b'
             BEGIN SELECT RAISE(FAIL, 'disk full'); END;",
    )
    .unwrap();

    let request = start_import(&mut h);
    import_found(&mut h, request, &paths[..2]);
    assert!(listed(&h).is_empty());
    assert!(h.ctrl.db.list_tracks().unwrap().is_empty());
    assert!(h.ctrl.analysis_queue.jobs().is_empty());
    assert!(h.ctrl.last_error.as_ref().unwrap().contains("disk full"));
    assert_eq!(h.ctrl.import_failures.len(), 2);
    assert!(h.ctrl.import_failures[1].starts_with("b.wav: "));

    import_ended(&mut h, request, &paths[2..]);
    assert_eq!(listed(&h).len(), 1);
    assert_eq!(h.ctrl.db.load_pending_queue_jobs().unwrap().len(), 1);
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Imported 1 tracks (0 unchanged, 0 unsupported ignored, 2 failed).")
    );
}

/// Changing the mode affects later imports only, and one import ending does not end another.
#[test]
fn each_import_keeps_the_mode_it_started_with() {
    let mut h = TestHarness::new();
    h.ctrl.set_queue_paused(true);
    let mix = h.make_wav("mix.wav", 220.0, 0.5);
    let voice = h.make_wav("voice.wav", 230.0, 0.5);
    h.ctrl.import_analysis_mode = AnalysisInputMode::FullMix;
    let first = start_import(&mut h);
    h.ctrl.import_analysis_mode = AnalysisInputMode::IsolatedVocal;
    let second = start_import(&mut h);

    import_ended(&mut h, first, &[mix]);
    assert!(h.ctrl.import_in_progress);
    h.ctrl.import_analysis_mode = AnalysisInputMode::FullMix;
    import_found(&mut h, second, &[voice]);
    import_ended(&mut h, second, &[]);
    assert!(!h.ctrl.import_in_progress);
    let modes: Vec<_> = h
        .ctrl
        .analysis_queue
        .jobs()
        .iter()
        .map(|j| (j.track_title.as_str(), j.mode))
        .collect();
    assert_eq!(
        modes,
        [
            ("mix", AnalysisInputMode::FullMix),
            ("voice", AnalysisInputMode::IsolatedVocal)
        ]
    );
    assert!(
        h.ctrl
            .status_banner
            .as_ref()
            .unwrap()
            .starts_with("Imported 1 tracks")
    );
}

/// The count must not hide what another action has just reported.
#[test]
fn import_progress_does_not_replace_another_message() {
    let mut h = TestHarness::new();
    let paths = [
        h.make_wav("a.wav", 220.0, 0.5),
        h.make_wav("b.wav", 230.0, 0.5),
    ];
    for message in [Some("Track file relinked cleanly.".to_string()), None] {
        let request = start_import(&mut h);
        h.ctrl.status_banner = message.clone();
        import_found(&mut h, request, &paths[..1]);
        assert_eq!(h.ctrl.status_banner, message);
        import_ended(&mut h, request, &paths[1..]);
        assert!(h.ctrl.status_banner.as_ref().unwrap().contains("Imported"));
    }
}

/// Deleting everything stops every import, and files they had already read stay out.
#[test]
fn delete_all_stops_every_import_and_ignores_what_they_had_read() {
    let mut h = take_harness();
    let wav = h.make_wav("late.wav", 220.0, 0.5);
    for _ in 0..2 {
        h.ctrl.handle_import_paths(std::slice::from_ref(&wav));
    }
    let imports = h.worker.take_import_requests();
    h.ctrl.delete_all_local_data();
    for import in &imports {
        assert!(
            import
                .cancel_flag
                .load(std::sync::atomic::Ordering::Acquire)
        );
        import_found(&mut h, import.request_id, std::slice::from_ref(&wav));
        import_ended(&mut h, import.request_id, std::slice::from_ref(&wav));
    }
    assert!(h.ctrl.track_items.is_empty());
    assert!(h.ctrl.db.list_tracks().unwrap().is_empty());
    assert_eq!(h.ctrl.status_banner.as_deref(), DELETED);
}

// --- Plan 18: stopping an import ---

fn import_was_told_to_stop(import: &ImportRequest) -> bool {
    import
        .cancel_flag
        .load(std::sync::atomic::Ordering::Acquire)
}

fn import_cancelled(h: &mut TestHarness, request_id: u64) {
    h.worker
        .push_event(WorkerEvent::ImportCancelled { request_id });
    h.ctrl.poll_background_events();
}

/// LIB-01: what was already found stays, and the final count includes it.
#[test]
fn stopping_an_import_keeps_the_tracks_found_so_far() {
    let mut h = TestHarness::new();
    let paths = [
        h.make_wav("a.wav", 220.0, 0.5),
        h.make_wav("b.wav", 230.0, 0.5),
    ];
    assert!(!h.ctrl.can_stop_import());
    h.ctrl.handle_import_paths(&["folder".into()]);
    let import = h.worker.take_import_requests().remove(0);
    let request = import.request_id;
    import_found(&mut h, request, &paths[..1]);
    assert!(h.ctrl.can_stop_import());
    assert!(!import_was_told_to_stop(&import));

    h.ctrl.stop_imports();
    assert!(import_was_told_to_stop(&import));
    // The worker is still on a file, so the import has not ended, but there is no more to stop.
    assert!(h.ctrl.import_in_progress);
    assert!(!h.ctrl.can_stop_import());
    let stopping = Some("Stopping the import…");
    assert_eq!(h.ctrl.status_banner.as_deref(), stopping);

    // A group sent before the worker noticed is kept, and does not look like more scanning.
    import_found(&mut h, request, &paths[1..]);
    assert_eq!(listed(&h).len(), 2);
    assert_eq!(h.ctrl.status_banner.as_deref(), stopping);

    import_cancelled(&mut h, request);
    assert!(!h.ctrl.import_in_progress);
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Import stopped. Imported 2 tracks (0 unchanged, 0 unsupported ignored, 0 failed).")
    );
    assert_eq!(listed(&h).len(), 2);
    assert_eq!(h.ctrl.analysis_queue.pending_count(), 2);
}

/// A scan that ends just before it is told to stop has read everything, so it says so.
#[test]
fn an_import_that_ends_before_it_can_be_stopped_is_reported_as_complete() {
    let mut h = TestHarness::new();
    let wav = h.make_wav("a.wav", 220.0, 0.5);
    let request = start_import(&mut h);
    h.ctrl.stop_imports();
    import_ended(&mut h, request, std::slice::from_ref(&wav));
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Imported 1 tracks (0 unchanged, 0 unsupported ignored, 0 failed).")
    );
    assert!(!h.ctrl.can_stop_import());
}

/// One waiting behind another must not replace the count with its own zero.
#[test]
fn imports_stopped_together_are_reported_as_one_and_a_later_one_goes_on() {
    let mut h = TestHarness::new();
    let paths = [
        h.make_wav("a.wav", 220.0, 0.5),
        h.make_wav("b.wav", 230.0, 0.5),
    ];
    for _ in 0..2 {
        h.ctrl.handle_import_paths(&["folder".into()]);
    }
    let stopped = h.worker.take_import_requests();
    import_found(&mut h, stopped[0].request_id, &paths[..1]);
    h.ctrl.stop_imports();
    assert!(stopped.iter().all(import_was_told_to_stop));

    h.ctrl.handle_import_paths(&["other".into()]);
    let later = h.worker.take_import_requests().remove(0);
    assert!(!import_was_told_to_stop(&later));
    assert!(h.ctrl.can_stop_import());

    for import in &stopped {
        import_cancelled(&mut h, import.request_id);
    }
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Import stopped. Imported 1 tracks (0 unchanged, 0 unsupported ignored, 0 failed).")
    );
    assert!(h.ctrl.import_in_progress);
    import_ended(&mut h, later.request_id, &paths[1..]);
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Imported 1 tracks (0 unchanged, 0 unsupported ignored, 0 failed).")
    );
    assert_eq!(listed(&h).len(), 2);
}

#[test]
fn stopping_without_an_import_changes_nothing() {
    let mut h = TestHarness::new();
    h.ctrl.status_banner = Some("Track file relinked cleanly.".into());
    h.ctrl.stop_imports();
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Track file relinked cleanly.")
    );
}

// --- Plan 17: updating one track's row ---

/// The list must be what reading the whole library again would show. Leaves the list as
/// it was, so that a stale row is not repaired by checking it.
fn assert_list_is_current(h: &mut TestHarness, after: &str) {
    let shown = h.ctrl.track_items.clone();
    h.ctrl.refresh_library();
    let current = std::mem::replace(&mut h.ctrl.track_items, shown);
    assert_eq!(
        format!("{:#?}", h.ctrl.track_items),
        format!("{current:#?}"),
        "{after}"
    );
}

/// Imports this many tracks and starts analysing one of them.
fn import_tracks(h: &mut TestHarness, count: u8) {
    let paths: Vec<_> = (0..count)
        .map(|n| {
            let name = format!("{}.wav", char::from(b'a' + n));
            h.make_wav(&name, 200.0 + 10.0 * f64::from(n), 0.5)
        })
        .collect();
    h.ctrl
        .commit_import_batch(scan_and_probe_paths(&paths, &AtomicBool::new(false)));
    h.ctrl.pump_analysis_queue();
}

fn row<'a>(h: &'a TestHarness, track_id: &str) -> &'a TrackListItem {
    let mut items = h.ctrl.track_items.iter();
    items.find(|i| i.track.id == track_id).unwrap()
}

/// Ends the running analysis with a melody of one note, and returns its track's ID.
fn finish_next_analysis(h: &mut TestHarness, midi: f64) -> String {
    let job = h.worker.take_analysis_requests().remove(0);
    let note = NoteEvent::new(1, 0.1, 0.4, 44_100, midi, ConfidenceClass::Reliable, 0.95);
    h.worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: job.job_id,
        track_id: job.track_id.clone(),
        result: Box::new(synthetic_analysis_for(vec![note], 44_100, 0.5)),
        stem_cache_path: None,
    });
    h.ctrl.poll_background_events();
    job.track_id
}

/// Fails the running analysis, and returns its track's ID.
fn fail_next_analysis(h: &mut TestHarness) -> String {
    let job = h.worker.take_analysis_requests().remove(0);
    h.worker.push_event(WorkerEvent::AnalysisFailed {
        job_id: job.job_id,
        track_id: job.track_id.clone(),
        error: "no melody".into(),
    });
    h.ctrl.poll_background_events();
    job.track_id
}

/// The track being analysed.
fn running_track(h: &TestHarness) -> String {
    let mut jobs = h.ctrl.analysis_queue.jobs().iter();
    let running = jobs.find(|j| matches!(j.state, AnalysisJobState::Running { .. }));
    running.unwrap().track_id.clone()
}

/// LIB-03: the cost of finishing one analysis must not grow with the library. Another
/// track's melody is made unreadable, so reading it again would be reported.
#[test]
fn finishing_an_analysis_reads_no_other_melody() {
    let mut h = TestHarness::new();
    import_tracks(&mut h, 4);
    finish_next_analysis(&mut h, 57.0);
    let other = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let damaged = other
        .execute("UPDATE melody_revisions SET notes_json = 'damaged'", [])
        .unwrap();
    assert_eq!(damaged, 1);

    let finished = finish_next_analysis(&mut h, 60.0);
    assert_eq!(h.ctrl.last_error, None, "after a finished analysis");
    assert!(row(&h, &finished).range_summary.is_some());
    fail_next_analysis(&mut h);
    assert_eq!(h.ctrl.last_error, None, "after a failed analysis");
    let last = running_track(&h);
    h.ctrl.cancel_job(&last);
    assert_eq!(h.ctrl.last_error, None, "after a cancelled analysis");
}

/// LIB-03, LIB-04: the status filter reads the listed status, so it must follow the queue.
#[test]
fn the_list_follows_every_job_of_every_track() {
    let mut h = TestHarness::new();
    h.ctrl.manual_low_text = "A2".into();
    h.ctrl.manual_high_text = "C4".into();
    h.ctrl.save_manual_range();
    import_tracks(&mut h, 3);
    assert_list_is_current(&mut h, "the first job started");

    // The next job starts as this one ends.
    let finished = finish_next_analysis(&mut h, 57.0);
    assert_list_is_current(&mut h, "an analysis finished and the next started");
    assert!(row(&h, &finished).fit_summary.is_some());
    let next = running_track(&h);
    assert_eq!(track_status(&h, &next), TrackAnalysisStatus::Analysing);

    let failed = fail_next_analysis(&mut h);
    assert_list_is_current(&mut h, "an analysis failed");
    h.ctrl.retry_job(&failed);
    assert_list_is_current(&mut h, "a failed analysis was queued again");
    let running = running_track(&h);
    h.ctrl.cancel_job(&running);
    assert_list_is_current(&mut h, "a running analysis was cancelled");

    let track = row(&h, &finished).track.clone();
    h.ctrl
        .enqueue_analysis(&track, AnalysisInputMode::FullMix, 50);
    assert_list_is_current(&mut h, "an analysed track was queued again");
}

/// ANA-04: a melody waiting for review keeps the row of the melody in use.
#[test]
fn a_reanalysis_waiting_for_review_leaves_the_list_current() {
    let (mut h, id) = waiting_review();
    assert_list_is_current(&mut h, "a reanalysis waits for review");
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);
}

/// A track missing from the list, because the library could not be read earlier, or from
/// the database is put right when its job ends.
#[test]
fn a_job_ending_puts_right_a_row_missing_from_the_list_or_the_database() {
    let mut h = TestHarness::new();
    import_tracks(&mut h, 3);
    h.ctrl.track_items.clear();
    finish_next_analysis(&mut h, 57.0);
    assert_eq!(h.ctrl.track_items.len(), 3);

    let gone = running_track(&h);
    h.ctrl.db.delete_track_data(&gone).unwrap();
    h.ctrl.cancel_job(&gone);
    assert_eq!(h.ctrl.track_items.len(), 2);
    assert_list_is_current(&mut h, "a deleted track's job was cancelled");
}

/// What a singer can do that changes one track, in an order that works. Deleting is last.
type TrackAction = (&'static str, fn(&mut AppController, &str));
const ONE_TRACK_ACTIONS: [TrackAction; 5] = [
    ("accepting a reanalysis", |c, _| {
        c.accept_reanalysis_replace();
    }),
    ("saving a melody", |c, _| {
        c.melody_editor.as_mut().unwrap().set_excluded(1, true);
        c.save_current_melody_revision();
    }),
    ("relinking", |c, id| {
        c.relink_track(id, std::path::Path::new("moved.wav"));
    }),
    ("rating", |c, id| c.set_track_comfort_rating(id, Some(4))),
    ("deleting", |c, id| c.delete_track_data(id)),
];

/// An open track with a reanalysis waiting for review, and another analysed track.
fn two_tracks_with_a_review() -> (TestHarness, String) {
    let (mut h, id) = waiting_review();
    h.ctrl.save_manual_range();
    import_tracks(&mut h, 1);
    finish_next_analysis(&mut h, 60.0);
    assert_eq!(h.ctrl.track_items.len(), 2);
    (h, id)
}

/// LIB-02, LIB-04, ANA-04: a change to one track must not cost more in a larger library.
#[test]
fn changing_one_track_reads_no_other_melody() {
    let (mut h, id) = two_tracks_with_a_review();
    let other = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let damaged = other
        .execute(
            "UPDATE melody_revisions SET notes_json = 'damaged' WHERE track_id <> ?1",
            [&id],
        )
        .unwrap();
    assert_eq!(damaged, 1);

    let mut read_others = Vec::new();
    for (name, act) in ONE_TRACK_ACTIONS {
        h.ctrl.last_error = None;
        act(&mut h.ctrl, &id);
        if let Some(error) = h.ctrl.last_error.take() {
            read_others.push(format!("{name}: {error}"));
        }
    }
    assert!(read_others.is_empty(), "{read_others:#?}");
}

#[test]
fn the_list_follows_every_change_to_one_track() {
    let (mut h, id) = two_tracks_with_a_review();
    for (name, act) in ONE_TRACK_ACTIONS {
        let before = format!("{:?}", h.ctrl.track_items);
        act(&mut h.ctrl, &id);
        assert_eq!(h.ctrl.last_error, None, "{name}");
        assert_ne!(format!("{:?}", h.ctrl.track_items), before, "{name}");
        assert_list_is_current(&mut h, name);
    }
    assert_eq!(h.ctrl.track_items.len(), 1);
}

// ---- Plan 20: analyses made by an earlier version of the app ----

/// Ends the running analysis as an earlier version of the app would have, in `mode`.
fn finish_next_analysis_as_before(h: &mut TestHarness, mode: AnalysisInputMode) -> String {
    let job = h.worker.take_analysis_requests().remove(0);
    let note = NoteEvent::new(1, 0.1, 0.4, 44_100, 57.0, ConfidenceClass::Reliable, 0.95);
    let separator = match mode {
        AnalysisInputMode::FullMix => "an-earlier-separator",
        AnalysisInputMode::IsolatedVocal => "none-isolated",
    };
    h.worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: job.job_id,
        track_id: job.track_id.clone(),
        result: Box::new(AnalysisResult {
            input_mode: mode,
            algorithm_version: "melody-v0".into(),
            separator_version: separator.into(),
            ..synthetic_analysis_for(vec![note], 44_100, 0.5)
        }),
        stem_cache_path: None,
    });
    h.ctrl.poll_background_events();
    job.track_id
}

/// Imports this many tracks, analysed from isolated vocals by an earlier version.
fn import_outdated(h: &mut TestHarness, count: u8) -> Vec<String> {
    import_tracks(h, count);
    (0..count)
        .map(|_| finish_next_analysis_as_before(h, AnalysisInputMode::IsolatedVocal))
        .collect()
}

/// Closes the app and opens it again on the same library.
fn reopen(h: TestHarness) -> TestHarness {
    let TestHarness {
        _tmp: tmp, ctrl, ..
    } = h;
    drop(ctrl);
    let (audio_port, audio) = FakeAudioPort::new_pair();
    let (worker_port, worker) = FakeWorkerPort::new_pair();
    let ctrl = AppController::new_with_ports(
        LibraryDb::open(&tmp.path().join("test.sqlite")).unwrap(),
        StemCache::open(tmp.path().join("stems"), 64 * 1024 * 1024).unwrap(),
        Box::new(audio_port),
        Box::new(worker_port),
        Box::new(DeterministicClock::new()),
    );
    TestHarness {
        _tmp: tmp,
        ctrl,
        audio,
        worker,
    }
}

/// Nothing is analysed again until the singer asks, which can take long in a large library.
/// An analysis holds the whole pitch contour, so the list must not read any.
#[test]
fn opening_a_library_marks_earlier_analyses_and_starts_none() {
    let mut h = TestHarness::new();
    import_tracks(&mut h, 3);
    let mix = finish_next_analysis_as_before(&mut h, AnalysisInputMode::FullMix);
    let vocal = finish_next_analysis_as_before(&mut h, AnalysisInputMode::IsolatedVocal);
    let current = finish_next_analysis(&mut h, 60.0);
    assert_list_is_current(&mut h, "analyses finished");
    let other = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    other
        .execute("UPDATE analyses SET result_json = 'damaged'", [])
        .unwrap();

    let mut h = reopen(h);
    assert_eq!(h.ctrl.last_error, None);
    assert_eq!(row(&h, &mix).outdated, Some(AnalysisInputMode::FullMix));
    assert_eq!(
        row(&h, &vocal).outdated,
        Some(AnalysisInputMode::IsolatedVocal)
    );
    assert_eq!(row(&h, &current).outdated, None);
    assert_eq!(h.ctrl.outdated_count(), 2);
    h.ctrl.poll_background_events();
    h.ctrl.pump_analysis_queue();
    assert!(h.ctrl.analysis_queue.jobs().is_empty());
    assert!(h.worker.take_analysis_requests().is_empty());
}

#[test]
fn earlier_analyses_are_redone_in_their_own_mode_once_asked() {
    let mut h = TestHarness::new();
    import_tracks(&mut h, 3);
    let mix = finish_next_analysis_as_before(&mut h, AnalysisInputMode::FullMix);
    let vocal = finish_next_analysis_as_before(&mut h, AnalysisInputMode::IsolatedVocal);
    finish_next_analysis(&mut h, 60.0);

    h.ctrl.reanalyse_outdated();
    assert_eq!(h.ctrl.outdated_count(), 0, "both are already queued");
    assert_eq!(
        h.ctrl.status_banner.as_deref(),
        Some("Queued 2 tracks to be analysed again.")
    );
    assert_eq!(h.ctrl.db.load_pending_queue_jobs().unwrap().len(), 2);
    assert_list_is_current(&mut h, "earlier analyses were queued");
    let mode = |id: &str| {
        let mut jobs = h.ctrl.analysis_queue.jobs().iter();
        jobs.find(|j| j.track_id == id).unwrap().mode
    };
    assert_eq!(mode(&mix), AnalysisInputMode::FullMix);
    assert_eq!(mode(&vocal), AnalysisInputMode::IsolatedVocal);

    // A newly imported track does not wait for them.
    let new = h.make_wav("new.wav", 300.0, 0.5);
    h.ctrl
        .commit_import_batch(scan_and_probe_paths(&[new], &AtomicBool::new(false)));
    h.ctrl.pump_analysis_queue();
    let imported = finish_next_analysis(&mut h, 60.0);
    assert!(imported != mix && imported != vocal);

    // Cancelling one leaves it to be offered again; the other becomes current.
    let cancelled = running_track(&h);
    h.worker.take_analysis_requests();
    h.ctrl.cancel_job(&cancelled);
    assert_eq!(h.ctrl.outdated_count(), 1);
    h.ctrl.pump_analysis_queue();
    let redone = finish_next_analysis(&mut h, 60.0);
    assert_eq!(row(&h, &redone).outdated, None);
    assert_eq!(h.ctrl.outdated_count(), 1);
    assert_list_is_current(&mut h, "an earlier analysis was redone");
}

#[test]
fn tracks_that_cannot_be_analysed_again_now_are_left_out() {
    let mut h = TestHarness::new();
    let ids = import_outdated(&mut h, 3);
    decode_and_open(&mut h, ids[0].clone());
    h.ctrl.melody_editor.as_mut().unwrap().set_excluded(1, true);
    std::fs::remove_file(&row(&h, &ids[1]).track.source_path).unwrap();
    h.ctrl.run_rescan();
    assert_eq!(h.ctrl.outdated_count(), 1);

    h.ctrl.reanalyse_outdated();
    let jobs = h.ctrl.analysis_queue.jobs().iter();
    let queued: Vec<_> = jobs
        .filter(|j| j.state == AnalysisJobState::Pending)
        .map(|j| j.track_id.clone())
        .collect();
    assert_eq!(queued, [ids[2].clone()]);
    // An unsaved melody would be replaced by the new analysis.
    assert!(h.ctrl.melody_unsaved());
    h.ctrl.save_current_melody_revision();
    assert_eq!(h.ctrl.outdated_count(), 1);
}

#[test]
fn queueing_earlier_analyses_is_all_or_nothing() {
    let mut h = TestHarness::new();
    import_outdated(&mut h, 2);
    let other = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    other
        .execute_batch(
            "CREATE TRIGGER refuse_second BEFORE INSERT ON analysis_queue
             WHEN (SELECT COUNT(*) FROM analysis_queue) > 0
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    h.ctrl.reanalyse_outdated();
    assert!(h.ctrl.last_error.as_deref().unwrap().contains("disk full"));
    assert_eq!(h.ctrl.outdated_count(), 2);
    assert_eq!(h.ctrl.analysis_queue.pending_count(), 0);
    assert!(h.ctrl.db.load_pending_queue_jobs().unwrap().is_empty());
    assert_list_is_current(&mut h, "queueing failed");
}

/// Two corrected tracks whose new analyses both wait for review: the one asked about
/// first, and the other.
fn two_reviews() -> (TestHarness, String, String) {
    let mut h = TestHarness::new();
    for id in import_outdated(&mut h, 2) {
        decode_and_open(&mut h, id);
        h.ctrl.melody_editor.as_mut().unwrap().set_excluded(1, true);
        h.ctrl.save_current_melody_revision();
    }
    h.ctrl.reanalyse_outdated();
    h.ctrl.pump_analysis_queue();
    let first = finish_next_analysis(&mut h, 60.0);
    let second = finish_next_analysis(&mut h, 60.0);
    assert_ne!(first, second);
    (h, first, second)
}

fn asked_about(h: &TestHarness) -> Option<&str> {
    h.ctrl.reanalysis_review.as_ref().map(|(id, _)| id.as_str())
}

/// ANA-04: each corrected track is asked about, by name, and none is replaced unasked.
#[test]
fn corrected_tracks_are_reviewed_one_after_another() {
    let (mut h, first, second) = two_reviews();
    assert_eq!(asked_about(&h), Some(first.as_str()), "not replaced");
    assert_eq!(h.ctrl.outdated_count(), 0, "both wait for an answer");
    let title = row(&h, &first).track.title.clone();
    assert_eq!(
        h.ctrl.review_prompt(),
        Some(format!(
            "\"{title}\" has 1 user-edited target(s). Choose how to apply the new automatic analysis:"
        ))
    );

    // Declining keeps the earlier analysis, so the track is still marked.
    h.ctrl.cancel_reanalysis_review();
    assert_eq!(asked_about(&h), Some(second.as_str()));
    assert_eq!(h.ctrl.outdated_count(), 1);
    assert_list_is_current(&mut h, "a review was declined");

    h.ctrl.accept_reanalysis_replace();
    assert_eq!(asked_about(&h), None);
    assert_eq!(h.ctrl.review_prompt(), None);
    assert_eq!(row(&h, &second).outdated, None);
    assert_eq!(
        row(&h, &first).outdated,
        Some(AnalysisInputMode::IsolatedVocal)
    );
    assert_list_is_current(&mut h, "a review was accepted");
}

/// With its corrections undone there is nothing to ask, so the new analysis is used
/// rather than waiting for a question that never comes.
#[test]
fn a_waiting_analysis_is_used_once_the_corrections_were_undone() {
    let undo_second = || {
        let (mut h, _, second) = two_reviews();
        decode_and_open(&mut h, second.clone());
        h.ctrl.melody_editor.as_mut().unwrap().reset_to_automatic();
        h.ctrl.save_current_melody_revision();
        assert!(!h.ctrl.loaded_revision.as_ref().unwrap().user_modified);
        (h, second)
    };
    let (mut h, second) = undo_second();
    h.ctrl.accept_reanalysis_replace();
    assert_eq!(asked_about(&h), None);
    assert_eq!(h.ctrl.active_notes()[0].midi_center, 60.0, "on screen");
    assert_eq!(row(&h, &second).outdated, None);
    assert_eq!(stored_revision(&h, &second).notes[0].midi_center, 60.0);
    assert_list_is_current(&mut h, "a review was accepted");

    let (h, second) = undo_second();
    let mut h = reopen(h);
    assert_ne!(asked_about(&h), Some(second.as_str()));
    assert_eq!(row(&h, &second).outdated, None);
    assert_eq!(stored_revision(&h, &second).notes[0].midi_center, 60.0);
    assert_list_is_current(&mut h, "the app was opened again");
}

/// HIS-01: what was sung to the replaced melody must not be scored against the new one.
#[test]
fn a_melody_replaced_mid_pass_discards_what_was_sung() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let sing = |h: &mut TestHarness| {
        h.ctrl.play();
        push_playing_telemetry(h, 2, 1.0);
        push_sung_frames(h, 2, 1.0, 0.2, 1.0);
        h.ctrl.poll_background_events();
        assert!(!h.ctrl.pass_samples.is_empty());
    };
    sing(&mut h);
    finish_reanalysis(&mut h);
    assert!(h.ctrl.pass_samples.is_empty(), "a finished analysis");

    let (mut h, _) = waiting_review();
    sing(&mut h);
    h.ctrl.accept_reanalysis_replace();
    assert!(h.ctrl.pass_samples.is_empty(), "an accepted review");
}

// ---- Plan 21: unsaved melody edits when an analysis finishes ----

/// The open track with a note added at 2 s, not saved.
fn unsaved_note() -> (TestHarness, String) {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    insert_note(&mut h);
    let id = loaded_id(&h);
    (h, id)
}

const ADDED: (f64, f64, f64) = (64.0, 2.0, 2.5);
const REANALYSED: (f64, f64, f64) = (55.0, 0.5, 1.5);

fn insert_note(h: &mut TestHarness) {
    let ed = h.ctrl.melody_editor.as_mut().unwrap();
    ed.insert_note(ADDED.1, ADDED.2, 44_100, ADDED.0).unwrap();
}

fn stored_revision(h: &TestHarness, id: &str) -> MelodyRevision {
    h.ctrl.db.get_latest_melody_revision(id).unwrap().unwrap()
}

/// "Keep My Edits" means the ones on screen, whether or not earlier ones were saved.
#[test]
fn merging_keeps_unsaved_edits() {
    for saved_before in [false, true] {
        let mut h = TestHarness::new();
        open_practice_track(&mut h);
        if saved_before {
            let ed = h.ctrl.melody_editor.as_mut().unwrap();
            ed.insert_note(2.7, 2.9, 44_100, 65.0).unwrap();
            h.ctrl.save_current_melody_revision();
        }
        insert_note(&mut h);
        finish_reanalysis(&mut h);
        h.ctrl.accept_reanalysis_merge();
        let mut expected = vec![REANALYSED, ADDED];
        if saved_before {
            expected.push((65.0, 2.7, 2.9));
        }
        assert_eq!(targets(&h), expected, "saved before: {saved_before}");
        assert!(!h.ctrl.melody_unsaved());
        let id = loaded_id(&h);
        assert_eq!(stored_revision(&h, &id).notes, h.ctrl.active_notes());
        assert_eq!(asked_about(&h), None);
        assert_list_is_current(&mut h, "unsaved edits were merged");
    }
}

/// The question may stay open for a while, so the merge takes the melody as it is then.
#[test]
fn merging_keeps_edits_made_while_the_review_waits() {
    let (mut h, _) = unsaved_note();
    finish_reanalysis(&mut h);
    let ed = h.ctrl.melody_editor.as_mut().unwrap();
    ed.insert_note(2.7, 2.9, 44_100, 65.0).unwrap();
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [REANALYSED, ADDED, (65.0, 2.7, 2.9)]);
}

/// Edits that cannot be stored must not be lost by the merge that was to keep them.
#[test]
fn a_merge_that_cannot_store_the_edits_changes_nothing() {
    let (mut h, id) = unsaved_note();
    finish_reanalysis(&mut h);
    let before = targets(&h);
    // Refuses the edits, but would let the merged melody through after them.
    let other = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    other
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON melody_revisions
             WHEN (SELECT COUNT(*) FROM analyses) = 1
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    h.ctrl.accept_reanalysis_merge();
    assert!(h.ctrl.last_error.as_deref().unwrap().contains("disk full"));
    assert_eq!(targets(&h), before);
    assert_eq!(asked_about(&h), Some(id.as_str()), "can be tried again");
}

/// The same question stays to be tried again, even with another one waiting.
#[test]
fn an_answer_that_cannot_be_stored_keeps_the_review() {
    let (mut h, first, second) = two_reviews();
    // Make the other the latest, which would otherwise be asked about next.
    let db = &h.ctrl.db;
    let waiting = db.get_pending_reanalysis(&second).unwrap().unwrap().result;
    db.save_pending_reanalysis(&second, &waiting, None, "9999-01-01T00:00:00Z")
        .unwrap();
    let other = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    other
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON analyses
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    h.ctrl.accept_reanalysis_merge();
    assert!(h.ctrl.last_error.as_deref().unwrap().contains("disk full"));
    assert_eq!(asked_about(&h), Some(first.as_str()));
}

#[test]
fn replacing_drops_unsaved_edits_once_chosen() {
    let (mut h, id) = unsaved_note();
    let before = stored_revision(&h, &id);
    finish_reanalysis(&mut h);
    h.ctrl.accept_reanalysis_replace();
    assert_eq!(targets(&h), [REANALYSED]);
    assert!(!h.ctrl.melody_unsaved());
    let after = stored_revision(&h, &id);
    assert!(!after.user_modified);
    // The dropped edits were not saved on the way.
    assert_eq!(after.parent_revision_id, Some(before.id));
}

/// A deleted note leaves nothing behind to count, but is a correction all the same. It
/// stays deleted however often the track is analysed again (Plan 26).
#[test]
fn a_deleted_note_is_asked_about_and_stays_deleted() {
    for save in [false, true] {
        let mut h = TestHarness::new();
        open_practice_track(&mut h);
        assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
        if save {
            h.ctrl.save_current_melody_revision();
        }
        finish_reanalysis(&mut h);
        let title = h.ctrl.loaded_track.as_ref().unwrap().title.clone();
        let id = loaded_id(&h);
        for _ in 0..2 {
            assert_eq!(targets(&h), [], "saved: {save}");
            assert_eq!(
                h.ctrl.review_prompt(),
                Some(format!(
                    "\"{title}\" has deleted notes. Merging leaves out 1 new note where you removed some. Choose how to apply the new automatic analysis:"
                ))
            );
            h.ctrl.accept_reanalysis_merge();
            assert_eq!(targets(&h), [], "saved: {save}");
            assert!(stored_revision(&h, &id).user_modified);
            finish_reanalysis(&mut h);
        }
        h.ctrl.accept_reanalysis_replace();
        assert_eq!(targets(&h), [REANALYSED], "still there to be chosen");
    }
}

/// An analysis may miss the note that was deleted. The next one that finds it must still
/// ask, and leave it out of a merge (Plan 42).
#[test]
fn a_deleted_note_stays_deleted_after_analyses_that_miss_it() {
    for (misses, save_again) in [(1, false), (1, true), (3, false)] {
        let case = format!("misses: {misses}, saved again: {save_again}");
        let mut h = TestHarness::new();
        open_practice_track(&mut h);
        assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
        let id = loaded_id(&h);
        for _ in 0..misses {
            finish_reanalysis_with(&mut h, &[]);
            let prompt = h.ctrl.review_prompt().expect(&case);
            assert!(prompt.contains("has deleted notes. Choose"), "{prompt}");
            h.ctrl.accept_reanalysis_merge();
            assert!(stored_revision(&h, &id).user_modified, "{case}");
        }
        if save_again {
            // Nothing has changed, and saving that does not bring the note back.
            h.ctrl.save_current_melody_revision();
        }
        let mut h = reopen(h);
        decode_and_open(&mut h, id.clone());

        finish_reanalysis(&mut h);
        let prompt = h.ctrl.review_prompt().expect(&case);
        assert!(prompt.contains("leaves out 1 new note where"), "{prompt}");
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [], "{case}");

        // Until the singer takes the whole analysis.
        finish_reanalysis(&mut h);
        h.ctrl.accept_reanalysis_replace();
        assert_eq!(targets(&h), [REANALYSED], "{case}");
        finish_reanalysis_with(&mut h, &[(0.6, 1.6)]);
        assert_eq!(asked_about(&h), None, "{case}");
        assert_eq!(targets(&h), [(55.0, 0.6, 1.6)], "{case}");
    }
}

/// Melodies merged before Plan 42 are helped too, if they have other corrections. Those
/// may also still be unsaved.
#[test]
fn a_missed_deletion_is_remembered_beside_other_corrections() {
    for corrected_before in [true, false] {
        let mut h = TestHarness::new();
        open_practice_track_with_note(&mut h, 0.2, 1.0);
        assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
        if corrected_before {
            insert_note(&mut h);
        }
        finish_reanalysis_with(&mut h, &[]);
        h.ctrl.accept_reanalysis_merge();
        if !corrected_before {
            insert_note(&mut h);
        }
        assert_eq!(targets(&h), [ADDED]);
        assert_eq!(h.ctrl.melody_unsaved(), !corrected_before);

        finish_reanalysis_with(&mut h, &[(0.2, 1.0), (1.2, 1.5)]);
        let prompt = h.ctrl.review_prompt().unwrap();
        assert!(
            prompt.contains("has 1 user-edited target(s). Merging leaves out 1 new note where"),
            "{prompt}"
        );
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [(55.0, 1.2, 1.5), ADDED]);
    }
}

/// Only what is still removed counts: not a note that was put back, nor what was removed
/// before the singer took a whole new analysis.
#[test]
fn a_note_put_back_or_replaced_is_not_left_out_later() {
    for replace in [false, true] {
        let mut h = TestHarness::new();
        open_practice_track_with_note(&mut h, 0.2, 1.0);
        insert_note(&mut h);
        assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
        h.ctrl.save_current_melody_revision();
        if replace {
            finish_reanalysis_with(&mut h, &[]);
            h.ctrl.accept_reanalysis_replace();
            insert_note(&mut h);
        } else {
            assert!(h.ctrl.melody_editor.as_mut().unwrap().undo());
        }
        h.ctrl.save_current_melody_revision();
        finish_reanalysis_with(&mut h, &[]);
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [ADDED], "replaced: {replace}");

        finish_reanalysis_with(&mut h, &[(0.2, 1.0)]);
        let prompt = h.ctrl.review_prompt().unwrap();
        assert!(!prompt.contains("leaves out"), "{prompt}");
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [(55.0, 0.2, 1.0), ADDED]);
    }
}

/// The singer's own note ends a removal only while it is there, whether or not the melody
/// without it is saved yet.
#[test]
fn deleting_a_note_added_over_a_deleted_one_keeps_both_away() {
    for save in [false, true] {
        let mut h = TestHarness::new();
        open_practice_track_with_note(&mut h, 0.2, 1.0);
        assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
        finish_reanalysis_with(&mut h, &[]);
        h.ctrl.accept_reanalysis_merge();
        insert_note(&mut h);
        let ed = h.ctrl.melody_editor.as_mut().unwrap();
        let own = ed.insert_note(0.2, 1.0, 44_100, 60.0).unwrap();
        h.ctrl.save_current_melody_revision();
        assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(own));
        if save {
            h.ctrl.save_current_melody_revision();
        }
        finish_reanalysis_with(&mut h, &[(0.2, 1.0)]);
        let prompt = h.ctrl.review_prompt().unwrap();
        assert!(prompt.contains("leaves out 1 new note where"), "{prompt}");
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [ADDED], "saved: {save}");
    }
}

/// Leaving out new notes is no reason to lose the others, or to claim that some were.
#[test]
fn a_merge_adds_new_notes_beside_a_deleted_one() {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, 0.2, 1.0);
    assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
    insert_note(&mut h);
    h.ctrl.save_current_melody_revision();
    finish_reanalysis_with(&mut h, &[(1.2, 1.5)]);
    let prompt = h.ctrl.review_prompt().unwrap();
    assert!(prompt.contains("has 1 user-edited target(s). Choose"));

    finish_reanalysis_with(&mut h, &[(0.2, 0.5), (0.6, 1.0), (1.2, 1.5)]);
    let prompt = h.ctrl.review_prompt().unwrap();
    assert!(prompt.contains(
        "has 1 user-edited target(s). Merging leaves out 2 new notes where you removed some."
    ));
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [(55.0, 1.2, 1.5), ADDED]);
}

/// Answering about one track must not settle another whose edits are on screen.
#[test]
fn unsaved_edits_wait_their_turn_behind_another_review() {
    let mut h = TestHarness::new();
    let ids = import_outdated(&mut h, 2);
    h.ctrl.reanalyse_outdated();
    h.ctrl.pump_analysis_queue();
    let first = running_track(&h);
    let second = ids.into_iter().find(|id| *id != first).unwrap();
    decode_and_open(&mut h, first.clone());
    h.ctrl.melody_editor.as_mut().unwrap().set_excluded(1, true);
    h.ctrl.save_current_melody_revision();
    decode_and_open(&mut h, second.clone());
    h.ctrl.melody_editor.as_mut().unwrap().set_excluded(1, true);
    let before = targets(&h);
    assert_eq!(finish_next_analysis(&mut h, 60.0), first);
    assert_eq!(finish_next_analysis(&mut h, 60.0), second);
    assert_eq!(asked_about(&h), Some(first.as_str()));

    h.ctrl.cancel_reanalysis_review();
    assert_eq!(asked_about(&h), Some(second.as_str()));
    assert_eq!(targets(&h), before);
    assert!(h.ctrl.melody_unsaved());
}

/// Only the edited track has something to lose, so the others go ahead.
#[test]
fn unsaved_edits_do_not_hold_up_another_track() {
    let mut h = TestHarness::new();
    let ids = import_outdated(&mut h, 2);
    decode_and_open(&mut h, ids[0].clone());
    h.ctrl.melody_editor.as_mut().unwrap().set_excluded(1, true);
    h.ctrl.reanalyse_outdated();
    h.ctrl.pump_analysis_queue();
    assert_eq!(finish_next_analysis(&mut h, 60.0), ids[1]);
    assert_eq!(asked_about(&h), None);
    assert_eq!(stored_revision(&h, &ids[1]).notes[0].midi_center, 60.0);
    assert!(h.ctrl.melody_unsaved());
}

/// Unsaved edits end with the app or when another track is opened. The new analysis has
/// then nothing to wait for, and is used rather than thrown away.
#[test]
fn a_waiting_analysis_is_used_once_the_edits_are_gone() {
    let (mut h, id) = unsaved_note();
    finish_reanalysis(&mut h);
    let mut h = reopen(h);
    assert_eq!(asked_about(&h), None);
    assert!(h.ctrl.db.get_pending_reanalysis(&id).unwrap().is_none());
    assert_eq!(stored_revision(&h, &id).notes[0].midi_center, 55.0);
    assert_list_is_current(&mut h, "the app was opened again");

    let (mut h, id) = unsaved_note();
    finish_reanalysis(&mut h);
    decode_and_open(&mut h, id.clone());
    h.ctrl.discard_edits_and_continue();
    assert_eq!(asked_about(&h), None);
    assert_eq!(targets(&h), [REANALYSED]);
    assert_eq!(stored_revision(&h, &id).notes, h.ctrl.active_notes());
    assert_list_is_current(&mut h, "the track was opened again");
}

/// Saved corrections are still there when another track is opened, so the question stays.
#[test]
fn opening_a_track_keeps_a_review_of_saved_corrections() {
    let (mut h, id) = waiting_review();
    decode_and_open(&mut h, id.clone());
    assert_eq!(asked_about(&h), Some(id.as_str()));
}

/// The question is about the first analysis; a second one that needs no answer ends it.
#[test]
fn a_newer_analysis_that_needs_no_answer_ends_the_review() {
    let (mut h, id) = unsaved_note();
    finish_reanalysis(&mut h);
    assert!(h.ctrl.melody_editor.as_mut().unwrap().undo());
    finish_reanalysis(&mut h);
    assert_eq!(asked_about(&h), None);
    assert_eq!(targets(&h), [REANALYSED]);
    assert!(h.ctrl.db.get_pending_reanalysis(&id).unwrap().is_none());
}

/// Resetting on screen without saving leaves the saved corrections to be asked about.
#[test]
fn an_unsaved_reset_still_asks_about_the_saved_corrections() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    insert_note(&mut h);
    h.ctrl.save_current_melody_revision();
    h.ctrl.melody_editor.as_mut().unwrap().reset_to_automatic();
    finish_reanalysis(&mut h);
    assert!(asked_about(&h).is_some());
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [REANALYSED, ADDED]);
}

// ---- Plan 22: an edit changes the note it was meant for ----

#[test]
fn editing_a_note_after_a_merge_leaves_the_others_alone() {
    let (mut h, _) = unsaved_note();
    finish_reanalysis_with(&mut h, &[(0.5, 1.0), (1.2, 1.5)]);
    h.ctrl.accept_reanalysis_merge();
    let (first, second) = ((55.0, 0.5, 1.0), (55.0, 1.2, 1.5));
    assert_eq!(targets(&h), [first, second, ADDED]);

    let added = h.ctrl.active_notes()[2].id;
    let ed = h.ctrl.melody_editor.as_mut().unwrap();
    assert!(ed.move_note_pitch(added, 66.0));
    assert_eq!(targets(&h), [first, second, (66.0, ADDED.1, ADDED.2)]);
}

/// Without the notes that were kept, the merged melody is the new analysis and nothing
/// else, so there is nothing left to ask about. No analysis had found the kept note here,
/// or deleting it would be remembered (Plan 45).
#[test]
fn deleting_the_kept_notes_leaves_the_analysis_uncorrected() {
    let (mut h, id) = unsaved_note();
    let times = [(0.5, 1.0), (1.2, 1.5)];
    finish_reanalysis_with(&mut h, &times);
    h.ctrl.accept_reanalysis_merge();
    let kept = h.ctrl.active_notes()[2].id;
    assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(kept));
    h.ctrl.save_current_melody_revision();
    assert!(!stored_revision(&h, &id).user_modified);
    finish_reanalysis_with(&mut h, &times);
    assert_eq!(asked_about(&h), None);
}

/// The selected note is known by its ID, which means another note in another melody.
#[test]
fn replacing_the_melody_clears_the_selected_note() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let id = loaded_id(&h);
    let select = |h: &mut TestHarness| h.ctrl.piano_roll.selected_note_id = Some(1);

    select(&mut h);
    finish_reanalysis(&mut h);
    assert_eq!(h.ctrl.piano_roll.selected_note_id, None, "a new analysis");

    insert_note(&mut h);
    finish_reanalysis(&mut h);
    select(&mut h);
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(h.ctrl.piano_roll.selected_note_id, None, "a merge");

    select(&mut h);
    decode_and_open(&mut h, id);
    assert_eq!(h.ctrl.piano_roll.selected_note_id, None, "a track opened");
}

// ---- Plan 23: unsaved melody edits are asked about before another melody replaces them ----

/// The open track with a note not saved, and the ID of another analysed track.
fn unsaved_note_and_another_track() -> (TestHarness, String, String) {
    let (mut h, id) = unsaved_note();
    import_tracks(&mut h, 1);
    let other = finish_next_analysis(&mut h, 60.0);
    (h, id, other)
}

/// Reads the files of the tracks being opened, as the worker would.
fn finish_loading(h: &mut TestHarness) {
    for req in h.worker.take_decode_requests() {
        h.worker.push_event(WorkerEvent::DecodeCompleted {
            request_id: req.request_id,
            track_id: req.track_id,
            decoded: Box::new(decode_audio_file(&req.source_path).unwrap()),
            seek_sec: req.seek_sec,
        });
    }
    h.ctrl.poll_background_events();
}

fn title(h: &TestHarness, id: &str) -> String {
    row(h, id).track.title.clone()
}

/// Refuses to store melodies from now on.
fn refuse_revisions(h: &TestHarness) {
    rusqlite::Connection::open(h._tmp.path().join("test.sqlite"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON melody_revisions
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
}

#[test]
fn opening_a_track_asks_before_dropping_unsaved_edits() {
    type Answer = fn(&mut AppController);
    let answers: [(&str, Answer, bool, bool); 3] = [
        ("save", AppController::save_edits_and_continue, true, true),
        (
            "discard",
            AppController::discard_edits_and_continue,
            false,
            true,
        ),
        ("keep", AppController::keep_editing, false, false),
    ];
    for (what, answer, saves, opens) in answers {
        let (mut h, id, other) = unsaved_note_and_another_track();
        let (before, stored) = (targets(&h), stored_revision(&h, &id));
        h.ctrl.set_active_tab(ActiveTab::Library);
        h.audio.take_commands();
        h.ctrl
            .open_track_for_practice_with_shift(&other, Some(2.0), Some(3));
        finish_loading(&mut h);

        assert_eq!(
            h.ctrl.unsaved_prompt(),
            Some(format!(
                "\"{}\" has melody edits that are not saved. Save them before opening \"{}\"?",
                title(&h, &id),
                title(&h, &other)
            ))
        );
        assert_eq!(loaded_id(&h), id);
        assert_eq!(targets(&h), before);
        assert_eq!(h.ctrl.active_tab, ActiveTab::Library);
        assert_eq!(h.ctrl.loading_track_id, None);
        assert_ne!(h.ctrl.session_state, SessionState::LoadingTrack);
        assert_eq!(h.ctrl.status_banner, None, "no longer loading");
        assert!(h.audio.take_commands().is_empty(), "nothing changed yet");

        answer(&mut h.ctrl);
        assert_eq!(h.ctrl.unsaved_prompt(), None, "{what}");
        h.ctrl.poll_background_events();
        let sent = h.audio.take_commands();
        if opens {
            assert_eq!(loaded_id(&h), other, "{what}");
            assert_eq!(targets(&h), [(60.0, 0.1, 0.4)]);
            assert_eq!(h.ctrl.active_tab, ActiveTab::Practice);
            assert_eq!(h.ctrl.telemetry.semitone_shift, 3);
            assert!(
                sent.iter()
                    .any(|c| matches!(c, AudioCommand::SeekSeconds(s) if *s == 0.5)),
                "{what}"
            );
        } else {
            assert_eq!(loaded_id(&h), id, "{what}");
            assert_eq!(targets(&h), before);
            assert!(h.ctrl.melody_unsaved());
            assert!(sent.is_empty(), "{what}");
        }
        let now = stored_revision(&h, &id);
        if saves {
            assert_eq!(now.parent_revision_id, Some(stored.id));
            assert!(now.notes.iter().any(|n| n.start_sec == ADDED.1));
        } else {
            assert_eq!(now, stored, "{what}");
        }
    }
}

/// The editor still works while a track loads.
#[test]
fn edits_made_while_a_track_loads_are_asked_about() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let id = loaded_id(&h);
    h.ctrl.open_track_for_practice(&id, None);
    insert_note(&mut h);
    let before = targets(&h);
    finish_loading(&mut h);
    let prompt = h.ctrl.unsaved_prompt().expect("asked");
    assert!(prompt.ends_with("before opening it again?"), "{prompt}");
    assert_eq!(targets(&h), before);
    h.ctrl.save_edits_and_continue();
    assert_eq!(targets(&h), before, "read back as saved");
    assert!(!h.ctrl.melody_unsaved());
}

#[test]
fn a_track_that_cannot_be_read_leaves_the_edits_alone() {
    let (mut h, id, other) = unsaved_note_and_another_track();
    let before = targets(&h);
    h.ctrl.open_track_for_practice(&other, None);
    let req = h.worker.take_decode_requests().remove(0);
    h.worker.push_event(WorkerEvent::DecodeFailed {
        request_id: req.request_id,
        track_id: other,
        error: "unreadable".into(),
    });
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    assert_eq!(loaded_id(&h), id);
    assert_eq!(targets(&h), before);
}

/// Going back to the automatic melody is an edit too, until it is saved.
#[test]
fn an_unsaved_reset_is_asked_about_before_opening_a_track() {
    let (mut h, id) = unsaved_note();
    h.ctrl.save_current_melody_revision();
    h.ctrl.melody_editor.as_mut().unwrap().reset_to_automatic();
    decode_and_open(&mut h, id);
    assert!(h.ctrl.unsaved_prompt().is_some());
}

#[test]
fn edits_that_cannot_be_saved_keep_the_question() {
    let (mut h, id, other) = unsaved_note_and_another_track();
    let before = targets(&h);
    h.ctrl.open_track_for_practice(&other, None);
    finish_loading(&mut h);
    refuse_revisions(&h);
    h.ctrl.save_edits_and_continue();
    assert!(h.ctrl.last_error.as_deref().unwrap().contains("disk full"));
    assert!(h.ctrl.unsaved_prompt().is_some(), "can be answered again");
    assert_eq!(loaded_id(&h), id);
    assert_eq!(targets(&h), before);
    h.ctrl.discard_edits_and_continue();
    assert_eq!(loaded_id(&h), other);
}

/// Saving leaves out notes past the end, which only the editor would otherwise say.
#[test]
fn the_question_says_which_notes_saving_leaves_out() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let id = loaded_id(&h);
    let ed = h.ctrl.melody_editor.as_mut().unwrap();
    ed.insert_note(5.0, 5.5, 44_100, 64.0).unwrap();
    decode_and_open(&mut h, id);
    let prompt = h.ctrl.unsaved_prompt().expect("asked");
    let warning = h.ctrl.melody_past_end_readout().unwrap();
    assert!(prompt.ends_with(&warning), "{prompt}");
}

#[test]
fn reopening_an_attempt_asks_before_dropping_unsaved_edits() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.set_playback_speed(0.7);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 0.7);
    push_sung_frames(&h, 2, 0.7, 0.2, 2.6);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    let attempt = h.ctrl.track_attempts[0].id.clone();
    let id = loaded_id(&h);
    let sung = targets(&h);
    insert_note(&mut h);
    let edited = targets(&h);
    h.ctrl.set_playback_speed(1.0);
    h.audio.take_commands();

    h.ctrl.reopen_attempt(&attempt);
    let prompt = h.ctrl.unsaved_prompt().expect("asked");
    assert!(
        prompt.ends_with("before reopening the attempt?"),
        "{prompt}"
    );
    assert_eq!(targets(&h), edited);
    assert!(h.audio.take_commands().is_empty(), "nothing changed yet");

    h.ctrl.keep_editing();
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    assert_eq!(targets(&h), edited);

    h.ctrl.reopen_attempt(&attempt);
    h.ctrl.save_edits_and_continue();
    assert_eq!(targets(&h), sung);
    assert_eq!(sent_speeds(&h.audio.take_commands()), vec![0.7]);
    assert_eq!(stored_revision(&h, &id).notes.len(), edited.len());

    insert_note(&mut h);
    h.ctrl.reopen_attempt(&attempt);
    h.ctrl.discard_edits_and_continue();
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    assert_eq!(targets(&h), sung);
}

/// The editor can still be used behind the window, so the edits may go without an answer.
#[test]
fn what_was_asked_for_goes_ahead_once_no_edit_is_unsaved() {
    type Settle = fn(&mut AppController);
    let ways: [(&str, Settle); 3] = [
        ("saved", AppController::save_current_melody_revision),
        ("undone", |c| {
            assert!(c.melody_editor.as_mut().unwrap().undo());
        }),
        ("deleted", |c| {
            let open = c.loaded_track.as_ref().unwrap().id.clone();
            c.delete_track_data(&open);
        }),
    ];
    for (what, settle) in ways {
        let (mut h, _, other) = unsaved_note_and_another_track();
        h.ctrl.open_track_for_practice(&other, None);
        finish_loading(&mut h);
        settle(&mut h.ctrl);
        h.ctrl.poll_background_events();
        assert_eq!(h.ctrl.unsaved_prompt(), None, "{what}");
        assert_eq!(loaded_id(&h), other, "{what}");
    }
}

#[test]
fn opening_another_track_replaces_the_question() {
    let (mut h, id, other) = unsaved_note_and_another_track();
    h.ctrl.open_track_for_practice(&other, None);
    finish_loading(&mut h);
    h.ctrl.open_track_for_practice(&id, None);
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    finish_loading(&mut h);
    let prompt = h.ctrl.unsaved_prompt().expect("asked");
    assert!(prompt.ends_with("before opening it again?"), "{prompt}");
    h.ctrl.discard_edits_and_continue();
    h.ctrl.poll_background_events();
    assert_eq!(loaded_id(&h), id);
}

#[test]
fn deleting_the_track_to_open_withdraws_the_question() {
    let (mut h, id, other) = unsaved_note_and_another_track();
    let before = targets(&h);
    h.ctrl.open_track_for_practice(&other, None);
    finish_loading(&mut h);
    h.ctrl.delete_track_data(&other);
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    h.ctrl.poll_background_events();
    assert_eq!(loaded_id(&h), id);
    assert_eq!(targets(&h), before);

    let (mut h, _, other) = unsaved_note_and_another_track();
    h.ctrl.open_track_for_practice(&other, None);
    finish_loading(&mut h);
    h.ctrl.delete_all_local_data();
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    assert!(h.ctrl.loaded_track.is_none());
}

/// One question at a time: what happens to the edits also settles what the review is about.
#[test]
fn the_review_waits_behind_the_question_about_unsaved_edits() {
    let (mut h, id, other) = unsaved_note_and_another_track();
    h.ctrl.open_track_for_practice(&other, None);
    finish_loading(&mut h);
    finish_reanalysis(&mut h);
    assert_eq!(asked_about(&h), Some(id.as_str()));
    assert!(h.ctrl.unsaved_prompt().is_some());
    assert_eq!(h.ctrl.review_prompt(), None);
    h.ctrl.save_edits_and_continue();
    assert_eq!(loaded_id(&h), other);
    assert!(h.ctrl.review_prompt().is_some(), "the saved edits count");
}

/// Reopening an attempt must not be undone by using the waiting analysis at once, so the
/// review stays, although the edits it counted are gone.
#[test]
fn a_review_outlives_edits_discarded_to_reopen_an_attempt() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    push_sung_frames(&h, 2, 1.0, 0.2, 2.6);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    let attempt = h.ctrl.track_attempts[0].id.clone();
    let sung = targets(&h);
    insert_note(&mut h);
    finish_reanalysis(&mut h);
    let id = loaded_id(&h);

    h.ctrl.reopen_attempt(&attempt);
    h.ctrl.discard_edits_and_continue();
    assert_eq!(targets(&h), sung);
    assert_eq!(asked_about(&h), Some(id.as_str()));
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [REANALYSED], "nothing was left to keep");
}

// ---- Plan 24: closing the app asks about unsaved melody edits ----

#[test]
fn closing_asks_before_dropping_unsaved_edits() {
    type Answer = fn(&mut AppController);
    let answers: [(&str, Answer, bool, bool); 3] = [
        ("save", AppController::save_edits_and_continue, true, true),
        (
            "discard",
            AppController::discard_edits_and_continue,
            false,
            true,
        ),
        ("keep", AppController::keep_editing, false, false),
    ];
    for (what, answer, saves, closes) in answers {
        let (mut h, id) = unsaved_note();
        let (before, stored) = (targets(&h), stored_revision(&h, &id));
        assert!(!h.ctrl.request_close(), "{what}");
        assert!(!h.ctrl.request_close(), "asking twice changes nothing");
        assert_eq!(
            h.ctrl.unsaved_prompt(),
            Some(format!(
                "\"{}\" has melody edits that are not saved. Save them before closing the app?",
                title(&h, &id)
            ))
        );
        assert!(!h.ctrl.close_confirmed);

        answer(&mut h.ctrl);
        h.ctrl.poll_background_events();
        assert_eq!(h.ctrl.unsaved_prompt(), None, "{what}");
        assert_eq!(h.ctrl.close_confirmed, closes, "{what}");
        assert_eq!(targets(&h), before);
        let now = stored_revision(&h, &id);
        if saves {
            assert_eq!(now.parent_revision_id, Some(stored.id));
        } else {
            assert_eq!(now, stored, "{what}");
        }
        // The frontend asks again when it closes the window itself.
        assert_eq!(h.ctrl.request_close(), closes, "{what}");
    }
}

#[test]
fn closing_goes_ahead_when_there_is_nothing_to_ask() {
    let mut h = TestHarness::new();
    assert!(h.ctrl.request_close(), "no track");
    open_practice_track(&mut h);
    assert!(h.ctrl.request_close(), "nothing unsaved");
    assert_eq!(h.ctrl.unsaved_prompt(), None);

    // The question names the open track. Without one it cannot be shown, and an app that
    // refused anyway could never be closed.
    insert_note(&mut h);
    h.ctrl.loaded_track = None;
    assert!(h.ctrl.request_close(), "no question to answer");
}

#[test]
fn edits_that_cannot_be_saved_keep_the_app_open() {
    let (mut h, _) = unsaved_note();
    refuse_revisions(&h);
    assert!(!h.ctrl.request_close());
    h.ctrl.save_edits_and_continue();
    assert!(h.ctrl.last_error.as_deref().unwrap().contains("disk full"));
    assert!(h.ctrl.unsaved_prompt().is_some(), "can be answered again");
    assert!(!h.ctrl.close_confirmed);
}

/// Unlike opening a track, closing does not go ahead by itself: an app that vanishes after
/// `Save Revision` would look like a crash.
#[test]
fn edits_settled_behind_the_question_do_not_close_the_app() {
    let (mut h, _) = unsaved_note();
    assert!(!h.ctrl.request_close());
    h.ctrl.save_current_melody_revision();
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    assert!(!h.ctrl.close_confirmed);
    assert!(h.ctrl.request_close(), "the next request closes it");
}

/// Closing was asked for last, so a track that finishes loading does not take its place.
#[test]
fn a_track_that_finishes_loading_leaves_the_question_about_closing() {
    let (mut h, id, other) = unsaved_note_and_another_track();
    let before = targets(&h);
    h.ctrl.open_track_for_practice(&other, None);
    assert!(!h.ctrl.request_close());
    finish_loading(&mut h);
    let prompt = h.ctrl.unsaved_prompt().expect("asked");
    assert!(prompt.ends_with("before closing the app?"), "{prompt}");
    assert_eq!(h.ctrl.loading_track_id, None);
    h.ctrl.keep_editing();
    h.ctrl.poll_background_events();
    assert_eq!(loaded_id(&h), id);
    assert_eq!(targets(&h), before);

    // Opened after the question instead, a track does take its place.
    assert!(!h.ctrl.request_close());
    h.ctrl.open_track_for_practice(&other, None);
    finish_loading(&mut h);
    let prompt = h.ctrl.unsaved_prompt().expect("asked");
    assert!(!prompt.contains("closing the app"), "{prompt}");
    h.ctrl.discard_edits_and_continue();
    assert_eq!(loaded_id(&h), other);
    assert!(!h.ctrl.close_confirmed);
}

/// macOS asks before the window is involved, so the answer is needed without a request to
/// close. A wrong "yes" would hold up logging out, or quitting after the edits are settled
/// (Plan 25).
#[test]
fn quitting_waits_only_while_there_is_something_to_ask() {
    let mut h = TestHarness::new();
    assert!(!h.ctrl.asks_before_closing(), "no track");
    open_practice_track(&mut h);
    assert!(!h.ctrl.asks_before_closing(), "nothing unsaved");
    insert_note(&mut h);
    assert!(h.ctrl.asks_before_closing());
    assert!(!h.ctrl.request_close());
    assert!(h.ctrl.asks_before_closing(), "not answered yet");
    h.ctrl.keep_editing();
    assert!(h.ctrl.asks_before_closing(), "still unsaved");
    assert!(!h.ctrl.request_close());
    h.ctrl.discard_edits_and_continue();
    assert!(!h.ctrl.asks_before_closing(), "answered");

    let (mut h, _) = unsaved_note();
    h.ctrl.loaded_track = None;
    assert!(!h.ctrl.asks_before_closing(), "no question to answer");
}

// ---- Plans 29 and 30: deleting a track asks first ----

fn delete_question(title: &str, unsaved: bool) -> Option<String> {
    let edits = if unsaved {
        " Melody edits that are not saved go too."
    } else {
        ""
    };
    Some(format!(
        "Delete the data for \"{title}\"? This deletes its analysis and melody, and every \
         profile's attempts, recorded takes and presets for it.{edits} This cannot be undone. \
         The music file is kept."
    ))
}

#[test]
fn deleting_the_open_track_asks_before_dropping_unsaved_edits() {
    type Answer = fn(&mut AppController);
    let answers: [(&str, Answer, bool); 2] = [
        ("delete", AppController::discard_edits_and_continue, true),
        ("keep", AppController::keep_editing, false),
    ];
    for (what, answer, deletes) in answers {
        let (mut h, id) = unsaved_note();
        let (before, stored) = (targets(&h), stored_revision(&h, &id));
        h.ctrl.request_delete_track(&id);
        assert_eq!(
            h.ctrl.delete_prompt(),
            delete_question(&title(&h, &id), true)
        );
        assert_eq!(h.ctrl.unsaved_prompt(), None, "saving would not keep them");
        h.ctrl.poll_background_events();
        assert_eq!(h.ctrl.track_items.len(), 1, "nothing deleted yet");
        assert_eq!(targets(&h), before);

        answer(&mut h.ctrl);
        h.ctrl.poll_background_events();
        assert_eq!(h.ctrl.delete_prompt(), None, "{what}");
        assert_eq!(h.ctrl.track_items.is_empty(), deletes, "{what}");
        assert_eq!(h.ctrl.loaded_track.is_none(), deletes, "{what}");
        if !deletes {
            assert_eq!(targets(&h), before);
            assert!(h.ctrl.melody_unsaved());
            assert_eq!(stored_revision(&h, &id), stored);
        }
    }
}

/// Asks about deleting `id`, which has nothing unsaved, and gives both answers.
fn assert_asks_before_deleting(h: &mut TestHarness, id: &str) {
    let (question, count) = (
        delete_question(&title(h, id), false),
        h.ctrl.track_items.len(),
    );
    h.ctrl.request_delete_track(id);
    for _ in 0..3 {
        h.ctrl.poll_background_events();
        assert_eq!(h.ctrl.delete_prompt(), question);
        assert_eq!(h.ctrl.track_items.len(), count, "not answered yet");
    }
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    h.ctrl.keep_editing();
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.delete_prompt(), None);
    assert_eq!(h.ctrl.track_items.len(), count);

    h.ctrl.request_delete_track(id);
    h.ctrl.discard_edits_and_continue();
    assert_eq!(h.ctrl.delete_prompt(), None);
    assert!(h.ctrl.track_items.iter().all(|i| i.track.id != id));
    assert_eq!(h.ctrl.track_items.len(), count - 1);
}

#[test]
fn a_track_without_unsaved_edits_is_asked_about_too() {
    let mut h = TestHarness::new();
    import_tracks(&mut h, 2);
    let id = h.ctrl.track_items[1].track.id.clone();
    assert_asks_before_deleting(&mut h, &id);

    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let id = loaded_id(&h);
    assert_asks_before_deleting(&mut h, &id);
    assert!(h.ctrl.loaded_track.is_none());

    // The unsaved edits are another track's, and stay.
    let (mut h, id, other) = unsaved_note_and_another_track();
    let before = targets(&h);
    assert_asks_before_deleting(&mut h, &other);
    assert_eq!(loaded_id(&h), id);
    assert_eq!(targets(&h), before);
    assert!(h.ctrl.melody_unsaved());
}

/// The editor can still be used behind the window in egui.
#[test]
fn edits_settled_behind_the_question_do_not_delete_the_track() {
    type Settle = fn(&mut AppController);
    let ways: [(&str, Settle); 2] = [
        ("saved", AppController::save_current_melody_revision),
        ("undone", |c| {
            assert!(c.melody_editor.as_mut().unwrap().undo());
        }),
    ];
    for (what, settle) in ways {
        let (mut h, id) = unsaved_note();
        let question = |h: &TestHarness, unsaved| delete_question(&title(h, &id), unsaved);
        h.ctrl.request_delete_track(&id);
        assert_eq!(h.ctrl.delete_prompt(), question(&h, true), "{what}");
        settle(&mut h.ctrl);
        h.ctrl.poll_background_events();
        assert_eq!(h.ctrl.delete_prompt(), question(&h, false), "{what}");
        assert_eq!(h.ctrl.track_items.len(), 1, "{what}");
        assert_eq!(loaded_id(&h), id, "{what}");
    }
}

/// Opening it drops nothing, and the question names the track it is about.
#[test]
fn a_track_that_was_loading_opens_behind_the_question_about_deleting() {
    let mut h = TestHarness::new();
    import_tracks(&mut h, 2);
    let ids: Vec<_> = h
        .ctrl
        .track_items
        .iter()
        .map(|i| i.track.id.clone())
        .collect();
    h.ctrl.open_track_for_practice(&ids[0], None);
    h.ctrl.request_delete_track(&ids[1]);
    finish_loading(&mut h);
    assert_eq!(loaded_id(&h), ids[0]);
    let question = delete_question(&title(&h, &ids[1]), false);
    assert_eq!(h.ctrl.delete_prompt(), question);
}

#[test]
fn deleting_everything_withdraws_the_question_about_deleting() {
    let (mut h, id) = unsaved_note();
    h.ctrl.request_delete_track(&id);
    h.ctrl.delete_all_local_data();
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.delete_prompt(), None);
}

#[test]
fn deleting_a_track_withdraws_its_review_and_shows_the_next() {
    type Delete = fn(&mut AppController, &str);
    let ways: [(&str, Delete); 2] = [
        ("track", |c, id| {
            c.request_delete_track(id);
            c.discard_edits_and_continue();
        }),
        ("everything", |c, _| c.delete_all_local_data()),
    ];
    for (what, delete) in ways {
        let (mut h, id) = unsaved_note();
        finish_reanalysis(&mut h);
        assert_eq!(asked_about(&h), Some(id.as_str()));
        delete(&mut h.ctrl, &id);
        assert_eq!(h.ctrl.review_prompt(), None, "{what}");
        assert_eq!(h.ctrl.last_error, None, "{what}");
    }

    let (mut h, first, second) = two_reviews();
    h.ctrl.request_delete_track(&second);
    h.ctrl.discard_edits_and_continue();
    assert_eq!(asked_about(&h), Some(first.as_str()), "another track's");

    // The newest is the next one shown, but does not push out the one on screen.
    let (mut h, first, second) = two_reviews();
    let wav = h.make_wav("third.wav", 300.0, 0.5);
    let batch = scan_and_probe_paths(&[wav], &AtomicBool::new(false));
    h.ctrl.commit_import_batch(batch);
    let mut items = h.ctrl.track_items.iter();
    let third = items.find(|i| i.track.id != first && i.track.id != second);
    let third = third.unwrap().track.id.clone();
    h.ctrl.request_delete_track(&third);
    h.ctrl.discard_edits_and_continue();
    assert_eq!(h.ctrl.track_items.len(), 2);
    assert_eq!(asked_about(&h), Some(first.as_str()), "still on screen");

    let (mut h, first, second) = two_reviews();
    h.ctrl.request_delete_track(&first);
    assert_eq!(h.ctrl.review_prompt(), None, "one question at a time");
    h.ctrl.discard_edits_and_continue();
    assert_eq!(asked_about(&h), Some(second.as_str()));
    assert!(h.ctrl.review_prompt().is_some());
}

#[test]
fn a_track_that_cannot_be_deleted_keeps_its_edits() {
    let (mut h, id) = unsaved_note();
    let before = targets(&h);
    h.ctrl.request_delete_track(&id);
    h.ctrl.db.set_query_only(true).unwrap();
    h.ctrl.discard_edits_and_continue();
    assert!(h.ctrl.last_error.is_some());
    assert_eq!(h.ctrl.track_items.len(), 1);
    assert_eq!(targets(&h), before);
    assert!(h.ctrl.melody_unsaved());
}

/// What was asked for last is what the question is about.
#[test]
fn the_question_about_deleting_gives_way_to_later_requests_only() {
    let (mut h, id, other) = unsaved_note_and_another_track();
    // The track was opened before the deletion was asked for.
    h.ctrl.open_track_for_practice(&other, None);
    h.ctrl.request_delete_track(&id);
    finish_loading(&mut h);
    assert!(h.ctrl.delete_prompt().is_some(), "still asked");
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    assert_eq!(h.ctrl.loading_track_id, None);

    h.ctrl.open_track_for_practice(&other, None);
    finish_loading(&mut h);
    assert_eq!(h.ctrl.delete_prompt(), None);
    assert!(h.ctrl.unsaved_prompt().is_some(), "about opening");

    h.ctrl.request_delete_track(&id);
    h.ctrl.reopen_attempt("any");
    assert_eq!(h.ctrl.delete_prompt(), None);
    let prompt = h.ctrl.unsaved_prompt().unwrap();
    assert!(prompt.ends_with("reopening the attempt?"), "{prompt}");

    h.ctrl.request_delete_track(&id);
    assert!(!h.ctrl.request_close());
    assert_eq!(h.ctrl.delete_prompt(), None);
    let prompt = h.ctrl.unsaved_prompt().unwrap();
    assert!(prompt.ends_with("before closing the app?"), "{prompt}");
    h.ctrl.keep_editing();
    assert_eq!(h.ctrl.track_items.len(), 2);
    assert_eq!(loaded_id(&h), id);
}

#[test]
fn the_review_waits_behind_the_question_about_deleting() {
    let (mut h, id) = unsaved_note();
    h.ctrl.request_delete_track(&id);
    finish_reanalysis(&mut h);
    assert_eq!(asked_about(&h), Some(id.as_str()));
    assert!(h.ctrl.delete_prompt().is_some());
    assert_eq!(h.ctrl.review_prompt(), None);
    h.ctrl.keep_editing();
    assert!(h.ctrl.review_prompt().is_some());
}

// ---- Plan 31: deleting a profile asks first ----

/// Two singers, "First" being active, with a track open and one attempt and take each.
fn two_singers() -> (TestHarness, String, String) {
    let mut h = take_harness();
    let old = h.ctrl.active_profile_id.clone();
    let mut ids = Vec::new();
    for (name, generation_id) in [("First", 2), ("Second", 3)] {
        h.ctrl.add_profile(name);
        ids.push(h.ctrl.active_profile_id.clone());
        record_a_take(&mut h, generation_id);
        h.ctrl.loop_preset_name = format!("{name}'s loop");
        h.ctrl.save_current_preset();
    }
    h.ctrl.switch_profile(old);
    h.ctrl.request_delete_profile();
    h.ctrl.discard_edits_and_continue();
    assert_eq!(h.ctrl.active_profile_id, ids[0]);
    assert_eq!((h.ctrl.profiles.len(), take_files(&h)), (2, 2));
    let second = ids.remove(1);
    (h, ids.remove(0), second)
}

fn profile_question(name: &str) -> Option<String> {
    Some(format!(
        "Delete the profile \"{name}\"? This deletes its vocal ranges, and its attempts, \
         recorded takes and presets for every track. This cannot be undone. Tracks and their \
         melodies are kept."
    ))
}

#[test]
fn deleting_a_profile_asks_first() {
    let (mut h, first, second) = two_singers();
    let shown = |h: &TestHarness| -> Vec<_> {
        let attempts = h.ctrl.track_attempts.iter().map(|a| a.profile_id.clone());
        let presets = h.ctrl.saved_presets.iter().map(|p| p.profile_id.clone());
        attempts.chain(presets).collect()
    };
    assert_eq!(shown(&h), [first.clone(), first.clone()]);
    h.ctrl.request_delete_profile();
    for _ in 0..3 {
        h.ctrl.poll_background_events();
        assert_eq!(h.ctrl.delete_profile_prompt(), profile_question("First"));
        assert_eq!(h.ctrl.profiles.len(), 2, "not answered yet");
    }
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    assert_eq!(h.ctrl.delete_prompt(), None);
    h.ctrl.keep_editing();
    h.ctrl.poll_background_events();
    assert_eq!(h.ctrl.delete_profile_prompt(), None);
    assert_eq!((h.ctrl.profiles.len(), take_files(&h)), (2, 2));
    assert_eq!(h.ctrl.active_profile_id, first);

    h.ctrl.request_delete_profile();
    h.ctrl.discard_edits_and_continue();
    assert_eq!(h.ctrl.delete_profile_prompt(), None);
    assert_eq!((h.ctrl.profiles.len(), take_files(&h)), (1, 1));
    assert_eq!(h.ctrl.active_profile_id, second);
    assert_eq!(h.ctrl.track_items.len(), 1, "tracks are kept");
    assert!(h.ctrl.loaded_track.is_some());
    assert_eq!(shown(&h), [second.clone(), second], "the other singer's");
}

/// The profile can still be changed behind the window in egui.
#[test]
fn the_profile_asked_about_is_the_one_deleted() {
    type Change = fn(&mut AppController, String);
    let changes: [(&str, Change, usize); 2] = [
        ("switch", |c, other| c.switch_profile(other), 1),
        ("add", |c, _| c.add_profile("Third"), 2),
    ];
    for (what, change, left) in changes {
        let (mut h, first, second) = two_singers();
        h.ctrl.request_delete_profile();
        change(&mut h.ctrl, second);
        let active = h.ctrl.active_profile_id.clone();
        assert_ne!(active, first);
        assert_eq!(h.ctrl.delete_profile_prompt(), profile_question("First"));
        sing_with_audio(&mut h, 4, &[0.5; 40]);
        h.ctrl.discard_edits_and_continue();
        assert_eq!(h.ctrl.profiles.len(), left, "{what}");
        assert!(h.ctrl.profiles.iter().all(|p| p.id != first), "{what}");
        assert_eq!(h.ctrl.active_profile_id, active, "{what}");
        h.ctrl.pause();
        let saved = h.worker.take_save_requests().len();
        assert_eq!(saved, 1, "{what}: the pass being sung goes on");
    }
}

#[test]
fn asking_about_a_profile_does_not_end_the_pass() {
    let (mut h, first, _) = two_singers();
    sing_with_audio(&mut h, 4, &[0.5; 40]);
    h.ctrl.request_delete_profile();
    h.ctrl.keep_editing();
    h.ctrl.pause();
    assert_eq!(h.worker.take_save_requests().len(), 1);
    assert_eq!(h.ctrl.track_attempts.len(), 2);
    assert_eq!(h.ctrl.track_attempts[0].profile_id, first);
}

#[test]
fn a_profile_that_cannot_be_deleted_stays() {
    let (mut h, first, _) = two_singers();
    h.ctrl.request_delete_profile();
    h.ctrl.db.set_query_only(true).unwrap();
    h.ctrl.discard_edits_and_continue();
    assert!(h.ctrl.last_error.is_some());
    assert_eq!((h.ctrl.profiles.len(), take_files(&h)), (2, 2));
    assert_eq!(h.ctrl.active_profile_id, first);
}

#[test]
fn the_question_about_a_profile_gives_way_to_later_requests_only() {
    let (mut h, id, other) = unsaved_note_and_another_track();
    let before = targets(&h);
    h.ctrl.add_profile("Second");
    // The track was opened before the deletion was asked for.
    h.ctrl.open_track_for_practice(&other, None);
    h.ctrl.request_delete_profile();
    finish_loading(&mut h);
    assert_eq!(h.ctrl.delete_profile_prompt(), profile_question("Second"));
    assert_eq!(h.ctrl.unsaved_prompt(), None);
    assert_eq!(loaded_id(&h), id);

    finish_reanalysis(&mut h);
    assert_eq!(h.ctrl.review_prompt(), None, "one question at a time");
    h.ctrl.discard_edits_and_continue();
    assert!(h.ctrl.review_prompt().is_some());
    assert_eq!(targets(&h), before, "melodies are not the singer's");
    assert!(h.ctrl.melody_unsaved());

    h.ctrl.add_profile("Third");
    h.ctrl.request_delete_profile();
    h.ctrl.request_delete_track(&id);
    assert_eq!(h.ctrl.delete_profile_prompt(), None);
    assert!(h.ctrl.delete_prompt().is_some());
    h.ctrl.request_delete_profile();
    assert_eq!(h.ctrl.delete_prompt(), None);
    assert_eq!(h.ctrl.delete_profile_prompt(), profile_question("Third"));
}

// ---- Plan 32: a new singer starts with nothing of the last one's ----

#[test]
fn a_new_singer_is_not_shown_the_last_ones_attempts_or_presets() {
    let (mut h, first, _) = two_singers();
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert_eq!(h.ctrl.saved_presets.len(), 1);

    h.ctrl.new_profile_name = "Third".into();
    h.ctrl.add_profile("Third");
    assert_eq!(h.ctrl.active_profile().unwrap().name, "Third");
    assert_eq!(h.ctrl.new_profile_name, "");
    let attempts = h.ctrl.track_attempts.len();
    let presets = h.ctrl.saved_presets.len();
    assert_eq!((attempts, presets), (0, 0), "attempts and presets shown");
    assert!(h.ctrl.loaded_track.is_some(), "the track stays open");

    // They are still there for the singer they belong to.
    h.ctrl.switch_profile(first.clone());
    assert_eq!(h.ctrl.track_attempts.len(), 1);
    assert_eq!(h.ctrl.track_attempts[0].profile_id, first);
    assert_eq!(h.ctrl.saved_presets.len(), 1);
    assert_eq!(h.ctrl.saved_presets[0].profile_id, first);
}

#[test]
fn changing_singer_clears_the_last_ones_score() {
    type Change = fn(&mut AppController, String);
    let changes: [(&str, Change); 3] = [
        ("switch", |c, other| c.switch_profile(other)),
        ("add", |c, _| c.add_profile("Third")),
        ("delete", |c, _| {
            c.request_delete_profile();
            c.discard_edits_and_continue();
        }),
    ];
    let mut still_shown = Vec::new();
    for (what, change) in changes {
        let (mut h, first, second) = two_singers();
        record_a_take(&mut h, 4);
        assert!(h.ctrl.last_score_summary.is_some());
        // Neither of these changes the singer.
        h.ctrl.switch_profile(first);
        h.ctrl.add_profile("  ");
        assert!(h.ctrl.last_score_summary.is_some(), "{what}");

        change(&mut h.ctrl, second);
        if h.ctrl.last_score_summary.is_some() {
            still_shown.push(what);
        }
    }
    assert!(still_shown.is_empty(), "score still shown: {still_shown:?}");
}

// ---- Plan 33: a waiting `Reopen` is the singer's who asked ----

/// The profile can still be changed behind the window in egui.
#[test]
fn changing_singer_withdraws_the_attempt_to_reopen() {
    type Step = fn(&mut AppController);
    let changes: [(&str, Step); 2] = [
        ("switch", |c| {
            let other = c.profiles.iter().find(|p| p.name == "Second").unwrap();
            c.switch_profile(other.id.clone());
        }),
        ("add", |c| c.add_profile("Third")),
    ];
    let answers: [(&str, Step, bool); 3] = [
        ("discard", AppController::discard_edits_and_continue, true),
        ("save", AppController::save_edits_and_continue, false),
        (
            "undo",
            |c| assert!(c.melody_editor.as_mut().unwrap().undo()),
            false,
        ),
    ];
    let mut wrong = Vec::new();
    for (change_name, change) in changes {
        for (answer_name, answer, unsaved) in answers {
            let what = format!("{change_name}, {answer_name}");
            let (mut h, first, _) = two_singers();
            // Reopening the attempt would bring this speed back.
            let attempt = h.ctrl.track_attempts[0].clone();
            assert!((attempt.settings_snapshot.playback_speed - 1.0).abs() < 1e-12);
            h.ctrl.set_playback_speed(0.7);
            insert_note(&mut h);
            let edited = targets(&h);
            h.ctrl.reopen_attempt(&attempt.id);
            // Neither of these changes the singer.
            h.ctrl.switch_profile(first);
            h.ctrl.add_profile("  ");
            assert!(h.ctrl.unsaved_prompt().is_some(), "{what}");

            change(&mut h.ctrl);
            if h.ctrl.unsaved_prompt().is_some() {
                wrong.push(format!("{what}: still asks"));
            }
            assert_eq!(targets(&h), edited, "{what}: the edits are kept");
            assert!(h.ctrl.melody_unsaved(), "{what}");

            h.audio.take_commands();
            answer(&mut h.ctrl);
            h.ctrl.poll_background_events();
            if h.ctrl.last_score_summary.is_some() || !h.audio.take_commands().is_empty() {
                wrong.push(format!("{what}: reopened"));
            }
            if h.ctrl.melody_unsaved() != unsaved {
                wrong.push(format!("{what}: edits"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Everything else that waits for an answer is not the singer's.
#[test]
fn changing_singer_keeps_the_other_questions() {
    type Ask = fn(&mut TestHarness, &str);
    let asks: [(&str, Ask); 2] = [
        ("open", |h, other| {
            h.ctrl.open_track_for_practice(other, None);
            finish_loading(h);
        }),
        ("close", |h, _| assert!(!h.ctrl.request_close())),
    ];
    for (what, ask) in asks {
        let (mut h, _, other) = unsaved_note_and_another_track();
        ask(&mut h, &other);
        let asked = h.ctrl.unsaved_prompt();
        assert!(asked.is_some(), "{what}");
        h.ctrl.add_profile("Second");
        assert_eq!(h.ctrl.unsaved_prompt(), asked, "{what}");
    }

    let (mut h, id) = unsaved_note();
    h.ctrl.request_delete_track(&id);
    let asked = h.ctrl.delete_prompt();
    h.ctrl.add_profile("Second");
    assert_eq!(h.ctrl.delete_prompt(), asked);
    assert!(asked.is_some());
}

// ---- Plan 34: deleting the open track stops it ----

/// The playback commands sent since the last look, by name.
fn playback(h: &TestHarness) -> Vec<&'static str> {
    let name = |c: &AudioCommand| match c {
        AudioCommand::Play => Some("play"),
        AudioCommand::Pause => Some("pause"),
        AudioCommand::RestartPhrase => Some("restart"),
        _ => None,
    };
    h.audio.take_commands().iter().filter_map(name).collect()
}

fn delete_when_asked(h: &mut TestHarness, id: &str) {
    h.ctrl.request_delete_track(id);
    h.ctrl.discard_edits_and_continue();
}

type DeleteOpen = fn(&mut TestHarness, &str);
const WAYS_TO_DELETE_THE_OPEN_TRACK: [(&str, DeleteOpen); 2] = [
    ("track", delete_when_asked),
    ("everything", |h, _| h.ctrl.delete_all_local_data()),
];

#[test]
fn deleting_the_open_track_stops_it() {
    for (what, delete) in WAYS_TO_DELETE_THE_OPEN_TRACK {
        // The engine may not have reported yet that it is playing.
        for reported in [true, false] {
            let mut h = take_harness();
            let id = loaded_id(&h);
            playback(&h);
            if reported {
                sing_with_audio(&mut h, 2, &[0.5; 40]);
            } else {
                h.ctrl.play();
            }
            assert_eq!(h.ctrl.telemetry.playing, reported);
            delete(&mut h, &id);
            assert_eq!(playback(&h), ["play", "pause"], "{what}, {reported}");
            assert_eq!(h.ctrl.last_error, None, "{what}");

            // What was sung goes with the track.
            h.ctrl.poll_background_events();
            assert!(h.worker.take_save_requests().is_empty(), "{what}");
            assert!(h.ctrl.db.attempt_ids().unwrap().is_empty(), "{what}");
        }
    }
}

/// The engine still holds the song, and the keyboard shortcuts work without a track.
#[test]
fn a_deleted_track_cannot_be_started_again() {
    for (what, delete) in WAYS_TO_DELETE_THE_OPEN_TRACK {
        let mut h = TestHarness::new();
        open_practice_track(&mut h);
        let id = loaded_id(&h);
        delete(&mut h, &id);
        playback(&h);
        assert!(!h.ctrl.telemetry.playing);
        h.ctrl.toggle_play_pause();
        assert_eq!(playback(&h), [""; 0], "{what}: play");
        h.ctrl.restart_phrase();
        assert_eq!(playback(&h), [""; 0], "{what}: restart");
    }
}

#[test]
fn the_open_track_plays_on_unless_it_is_deleted() {
    type Step = fn(&mut TestHarness, &str, &str);
    let steps: [(&str, Step); 4] = [
        ("asking", |h, open, _| h.ctrl.request_delete_track(open)),
        ("keeping", |h, open, _| {
            h.ctrl.request_delete_track(open);
            h.ctrl.keep_editing();
        }),
        ("another track", |h, _, other| {
            delete_when_asked(h, other);
            assert_eq!(h.ctrl.track_items.len(), 1);
        }),
        ("failing", |h, open, _| {
            h.ctrl.db.set_query_only(true).unwrap();
            delete_when_asked(h, open);
            assert!(h.ctrl.last_error.is_some());
            h.ctrl.delete_all_local_data();
        }),
    ];
    for (what, step) in steps {
        let (mut h, open, other) = unsaved_note_and_another_track();
        h.ctrl.play();
        push_playing_telemetry(&h, 2, 1.0);
        h.ctrl.poll_background_events();
        playback(&h);
        step(&mut h, &open, &other);
        assert_eq!(playback(&h), [""; 0], "{what}");
        assert_eq!(loaded_id(&h), open, "{what}");
    }
}

// ---- Plan 35: a history that cannot be read is not replaced by another one ----

/// A column without which attempts or presets cannot be read, and what is said then.
const HIDDEN: [(&str, &str, &str); 2] = [
    ("attempts", "summary_json", "attempt history"),
    ("practice_presets", "loop_enabled", "saved presets"),
];

/// Renames a column on the disk, so that nothing can be read from `table`, or back again.
fn rename_column(h: &TestHarness, table: &str, from: &str, to: &str) {
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let sql = format!("ALTER TABLE {table} RENAME COLUMN {from} TO {to}");
    disk.execute(&sql, []).unwrap();
}

/// Sets a column of the one row a singer has in `table`.
fn replace_value(h: &TestHarness, table: &str, column: &str, singer: &str, new: &str) {
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let write = format!("UPDATE {table} SET {column} = ?1 WHERE profile_id = ?2");
    assert_eq!(disk.execute(&write, [new, singer]).unwrap(), 1);
}

/// Whose attempts and presets are shown, and for which track.
type Owners = Vec<(String, String)>;
fn history_owners(h: &TestHarness) -> (Owners, Owners) {
    let attempts = h.ctrl.track_attempts.iter();
    let presets = h.ctrl.saved_presets.iter();
    (
        attempts
            .map(|a| (a.profile_id.clone(), a.track_id.clone()))
            .collect(),
        presets
            .map(|p| (p.profile_id.clone(), p.track_id.clone()))
            .collect(),
    )
}

/// One attempt and one preset, without what is kept in the table that cannot be read.
fn all_but(table: &str, singer: &str, track: &str) -> (Owners, Owners) {
    let one = vec![(singer.to_owned(), track.to_owned())];
    match table {
        "attempts" => (Vec::new(), one),
        "practice_presets" => (one, Vec::new()),
        _ => (one.clone(), one),
    }
}

fn error(h: &TestHarness) -> String {
    h.ctrl.last_error.clone().unwrap_or_default()
}

#[test]
fn a_singer_whose_history_cannot_be_read_is_not_shown_the_last_ones() {
    type Change = fn(&mut AppController, String);
    let changes: [(&str, Change); 2] = [
        ("switch", |c, other| c.switch_profile(other)),
        ("delete", |c, _| {
            c.request_delete_profile();
            c.discard_edits_and_continue();
        }),
    ];
    let mut wrong = Vec::new();
    for (table, column, says) in HIDDEN {
        for (change_name, change) in changes {
            let what = format!("{table}, {change_name}");
            let (mut h, _, second) = two_singers();
            let track = loaded_id(&h);
            rename_column(&h, table, column, "hidden");
            assert_eq!(h.ctrl.last_error, None);
            change(&mut h.ctrl, second.clone());
            assert_eq!(h.ctrl.active_profile_id, second);
            if history_owners(&h) != all_but(table, &second, &track) {
                wrong.push(format!("{what}: another singer's history"));
            }
            if !error(&h).contains(says) {
                wrong.push(format!("{what}: says {:?}", error(&h)));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Choosing the active singer again reads the history again, and loses nothing.
#[test]
fn a_singers_own_history_stays_when_it_cannot_be_read_again() {
    for (table, column, says) in HIDDEN {
        let (mut h, first, second) = two_singers();
        let track = loaded_id(&h);
        let both = all_but("nothing", &first, &track);
        rename_column(&h, table, column, "hidden");
        h.ctrl.switch_profile(first.clone());
        assert_eq!(history_owners(&h), both, "{table}");
        assert!(error(&h).contains(says), "{table}: {}", error(&h));

        // Once it can be read, choosing the singer brings it back.
        h.ctrl.switch_profile(second);
        h.ctrl.switch_profile(first.clone());
        assert_eq!(history_owners(&h), all_but(table, &first, &track));
        rename_column(&h, table, "hidden", column);
        h.ctrl.clear_error();
        h.ctrl.switch_profile(first);
        assert_eq!(history_owners(&h), both, "{table}");
        assert_eq!(h.ctrl.last_error, None, "{table}");
    }
}

#[test]
fn a_track_whose_history_cannot_be_read_is_not_shown_the_last_ones() {
    let mut wrong = Vec::new();
    for (table, column, says) in HIDDEN {
        // The singer may also have changed since, with no track open.
        for change_singer in [false, true] {
            let what = format!("{table}, {change_singer}");
            let (mut h, first, second) = two_singers();
            let opened = loaded_id(&h);
            import_tracks(&mut h, 1);
            let next = finish_next_analysis(&mut h, 60.0);
            replace_value(&h, "practice_presets", "semitone_shift", &first, "3");
            h.ctrl.switch_profile(first.clone());
            assert_eq!(h.ctrl.saved_presets[0].semitone_shift, 3);

            // The next track has one attempt and preset, but one of the lists cannot be read.
            rename_column(&h, table, column, "hidden");
            for (table, _, _) in HIDDEN {
                replace_value(&h, table, "track_id", &second, &next);
            }
            let singer = if change_singer {
                delete_when_asked(&mut h, &opened);
                h.ctrl.switch_profile(second.clone());
                second
            } else {
                let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
                for (table, _, _) in HIDDEN {
                    let sql = format!("UPDATE {table} SET profile_id = ?1 WHERE profile_id = ?2");
                    assert_eq!(disk.execute(&sql, [&first, &second]).unwrap(), 1);
                }
                first
            };
            h.ctrl.clear_error();

            decode_and_open(&mut h, next.clone());
            if history_owners(&h) != all_but(table, &singer, &next) {
                wrong.push(format!("{what}: another history"));
            }
            if h.ctrl.telemetry.semitone_shift != 0 {
                wrong.push(format!("{what}: another preset's key"));
            }
            if !error(&h).contains(says) {
                wrong.push(format!("{what}: says {:?}", error(&h)));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn deleting_everything_forgets_the_history_shown() {
    let (mut h, first, _) = two_singers();
    let track = loaded_id(&h);
    assert_eq!(history_owners(&h), all_but("nothing", &first, &track));
    h.ctrl.delete_all_local_data();
    assert_eq!(history_owners(&h), (Vec::new(), Vec::new()));
}

// ---- Plan 36: deleting an attempt or its take asks first ----

/// How the question names an attempt: as its row in the list does.
fn attempt_name(h: &TestHarness, id: &str, number: usize) -> String {
    let attempt = h.ctrl.db.get_attempt(id).unwrap().unwrap();
    let score = attempt.summary.overall_score.unwrap();
    format!("attempt #{number} (Overall {score:.0}/100)")
}

fn attempt_question(name: &str, has_take: bool) -> Option<String> {
    let deleted = if has_take {
        "its score and its recorded take"
    } else {
        "its score"
    };
    Some(format!(
        "Delete {name}? This deletes {deleted}. This cannot be undone."
    ))
}

fn take_question(name: &str) -> Option<String> {
    Some(format!(
        "Delete the recorded take of {name}? Its score is kept. This cannot be undone."
    ))
}

type Request = fn(&mut AppController, &str);
type Prompt = fn(&AppController) -> Option<String>;
const SMALL_DELETIONS: [(&str, Request, Prompt); 2] = [
    (
        "attempt",
        AppController::request_delete_attempt,
        AppController::delete_attempt_prompt,
    ),
    (
        "take",
        AppController::request_delete_take,
        AppController::delete_take_prompt,
    ),
];

/// Which attempts are stored, newest first, and whether each has a take.
fn stored_attempts(h: &TestHarness) -> Vec<(String, bool)> {
    let singer = &h.ctrl.active_profile_id;
    let (attempts, _) = h.ctrl.db.list_attempts(singer, &loaded_id(h)).unwrap();
    let takes = take_store(h);
    attempts
        .into_iter()
        .map(|a| (a.id.clone(), takes.path(&a.id).is_some()))
        .collect()
}

#[test]
fn deleting_an_attempt_or_its_take_asks_first() {
    for (what, request, prompt) in SMALL_DELETIONS {
        let mut h = take_harness();
        let older = record_a_take(&mut h, 2);
        let newer = record_a_take(&mut h, 3);
        let both = [(newer.clone(), true), (older.clone(), true)];
        let name = attempt_name(&h, &older, 1);
        let (question, left) = if what == "take" {
            (
                take_question(&name),
                vec![both[0].clone(), (older.clone(), false)],
            )
        } else {
            (attempt_question(&name, true), vec![both[0].clone()])
        };

        request(&mut h.ctrl, &older);
        for _ in 0..3 {
            h.ctrl.poll_background_events();
            assert_eq!(prompt(&h.ctrl), question, "{what}");
            assert_eq!(stored_attempts(&h), both, "{what}: not answered yet");
        }
        let prompts = [
            h.ctrl.delete_attempt_prompt(),
            h.ctrl.delete_take_prompt(),
            h.ctrl.delete_prompt(),
            h.ctrl.delete_profile_prompt(),
            h.ctrl.unsaved_prompt(),
        ];
        assert_eq!(prompts.iter().flatten().count(), 1, "{what}: {prompts:?}");
        h.ctrl.keep_editing();
        h.ctrl.poll_background_events();
        assert_eq!(prompt(&h.ctrl), None, "{what}");
        assert_eq!(stored_attempts(&h), both, "{what}: kept");

        request(&mut h.ctrl, &older);
        h.ctrl.discard_edits_and_continue();
        assert_eq!(prompt(&h.ctrl), None, "{what}");
        assert_eq!(stored_attempts(&h), left, "{what}: deleted");
        assert_eq!(h.ctrl.track_attempts.len(), left.len(), "{what}");
        assert_eq!(h.ctrl.last_error, None, "{what}");
    }
}

#[test]
fn the_question_about_an_attempt_mentions_a_take_only_if_there_is_one() {
    let mut h = take_harness();
    sing_with_audio(&mut h, 2, &[0.5; 40]);
    h.ctrl.pause();
    let id = h.ctrl.track_attempts[0].id.clone();
    let name = attempt_name(&h, &id, 1);
    h.ctrl.request_delete_attempt(&id);
    let question = h.ctrl.delete_attempt_prompt();
    assert_eq!(question, attempt_question(&name, true), "being written");
    write_takes(&mut h);
    let question = h.ctrl.delete_attempt_prompt();
    assert_eq!(question, attempt_question(&name, true), "written");
    h.ctrl.delete_take(&id);
    let question = h.ctrl.delete_attempt_prompt();
    assert_eq!(question, attempt_question(&name, false));
}

/// The rest of the app can still be used behind the window in egui.
#[test]
fn the_attempt_asked_about_is_the_one_deleted() {
    type Change = fn(&mut TestHarness);
    let changes: [(&str, Change); 4] = [
        ("key", |h| h.ctrl.set_semitone_shift(2)),
        ("another pass", |h| {
            record_a_take(h, 4);
        }),
        ("edits saved", |h| {
            assert!(h.ctrl.melody_unsaved());
            h.ctrl.save_current_melody_revision();
        }),
        ("edits undone", |h| {
            assert!(h.ctrl.melody_editor.as_mut().unwrap().undo());
        }),
    ];
    for (what, request, prompt) in SMALL_DELETIONS {
        for (change_name, change) in changes {
            let what = format!("{what}, {change_name}");
            let mut h = take_harness();
            let older = record_a_take(&mut h, 2);
            record_a_take(&mut h, 3);
            if change_name.starts_with("edits") {
                insert_note(&mut h);
            }
            request(&mut h.ctrl, &older);
            let question = prompt(&h.ctrl);
            assert!(question.is_some(), "{what}");
            change(&mut h);
            h.ctrl.poll_background_events();
            assert_eq!(prompt(&h.ctrl), question, "{what}");

            let mut expected = stored_attempts(&h);
            assert_eq!(expected.pop(), Some((older.clone(), true)), "{what}");
            if what.starts_with("take") {
                expected.push((older, false));
            }
            h.ctrl.discard_edits_and_continue();
            assert_eq!(stored_attempts(&h), expected, "{what}");
        }
    }
}

/// The attempt is no longer listed, so the question would be about something out of sight.
#[test]
fn a_change_of_singer_or_track_withdraws_the_question_about_an_attempt() {
    type Change = fn(&mut TestHarness, &str, &str);
    let changes: [(&str, Change); 4] = [
        ("switch", |h, second, _| {
            h.ctrl.switch_profile(second.into())
        }),
        ("add", |h, _, _| h.ctrl.add_profile("Third")),
        ("track", |h, _, other| decode_and_open(h, other.into())),
        ("everything", |h, _, _| h.ctrl.delete_all_local_data()),
    ];
    for (what, request, prompt) in SMALL_DELETIONS {
        for (change_name, change) in changes {
            let what = format!("{what}, {change_name}");
            let (mut h, _, second) = two_singers();
            import_tracks(&mut h, 1);
            let other = finish_next_analysis(&mut h, 60.0);
            let id = h.ctrl.track_attempts[0].id.clone();
            request(&mut h.ctrl, &id);
            assert!(prompt(&h.ctrl).is_some(), "{what}");
            change(&mut h, &second, &other);
            assert_eq!(prompt(&h.ctrl), None, "{what}");
            // Nothing is left waiting that an answer could still set off.
            h.ctrl.discard_edits_and_continue();
            if change_name != "everything" {
                assert!(h.ctrl.db.get_attempt(&id).unwrap().is_some(), "{what}");
                assert_eq!(take_files(&h), 2, "{what}");
            }
        }
    }
}

/// Choosing the active singer again changes nothing, so the question stays.
#[test]
fn choosing_the_same_singer_keeps_the_question_about_an_attempt() {
    for (what, request, prompt) in SMALL_DELETIONS {
        let (mut h, first, _) = two_singers();
        let id = h.ctrl.track_attempts[0].id.clone();
        request(&mut h.ctrl, &id);
        h.ctrl.switch_profile(first);
        assert!(prompt(&h.ctrl).is_some(), "{what}");
    }
}

#[test]
fn the_question_about_an_attempt_gives_way_to_later_requests_only() {
    for (what, request, prompt) in SMALL_DELETIONS {
        let mut h = take_harness();
        let id = record_a_take(&mut h, 2);
        insert_note(&mut h);
        import_tracks(&mut h, 1);
        let other = finish_next_analysis(&mut h, 60.0);
        // The track was opened before the deletion was asked for.
        h.ctrl.open_track_for_practice(&other, None);
        request(&mut h.ctrl, &id);
        finish_loading(&mut h);
        assert!(prompt(&h.ctrl).is_some(), "{what}: still asked");
        assert_eq!(h.ctrl.unsaved_prompt(), None, "{what}");

        h.ctrl.open_track_for_practice(&other, None);
        finish_loading(&mut h);
        assert_eq!(prompt(&h.ctrl), None, "{what}");
        assert!(h.ctrl.unsaved_prompt().is_some(), "{what}: about opening");
        h.ctrl.keep_editing();
        assert_eq!(stored_attempts(&h), [(id, true)], "{what}");
    }
}

#[test]
fn an_attempt_that_cannot_be_deleted_stays() {
    let mut h = take_harness();
    let id = record_a_take(&mut h, 2);
    h.ctrl.request_delete_attempt(&id);
    h.ctrl.db.set_query_only(true).unwrap();
    h.ctrl.discard_edits_and_continue();
    assert!(error(&h).contains("Failed to delete saved attempt"));
    assert_eq!(h.ctrl.delete_attempt_prompt(), None);
    assert_eq!(stored_attempts(&h), [(id, true)]);
    assert_eq!(h.ctrl.track_attempts.len(), 1);
}

#[test]
fn an_attempt_that_is_not_listed_is_not_asked_about() {
    for (what, request, prompt) in SMALL_DELETIONS {
        let mut h = take_harness();
        let id = record_a_take(&mut h, 2);
        h.ctrl.set_semitone_shift(2);
        for unlisted in ["none", &id] {
            request(&mut h.ctrl, unlisted);
            assert_eq!(prompt(&h.ctrl), None, "{what}");
        }
    }
}

// ---- Plan 37: one damaged attempt or preset does not hide the others ----

/// Spoils one attempt or preset on the disk, and returns what puts it right.
fn damage(h: &TestHarness, table: &str, column: &str, id: &str) -> impl Fn() + use<> {
    let path = h._tmp.path().join("test.sqlite");
    let disk = rusqlite::Connection::open(&path).unwrap();
    let read = format!("SELECT {column} FROM {table} WHERE id = ?1");
    let old: rusqlite::types::Value = disk.query_row(&read, [id], |r| r.get(0)).unwrap();
    let write = format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2");
    assert_eq!(disk.execute(&write, ["damaged", id]).unwrap(), 1);
    let id = id.to_owned();
    move || {
        let disk = rusqlite::Connection::open(&path).unwrap();
        let changed = disk.execute(&write, rusqlite::params![old, id]).unwrap();
        assert_eq!(changed, 1);
    }
}

/// Three attempts with takes and three presets, the attempts' IDs being newest first.
fn three_of_each() -> (TestHarness, Vec<String>) {
    let mut h = take_harness();
    for generation_id in 2..5 {
        record_a_take(&mut h, generation_id);
        h.ctrl.loop_preset_name = format!("Loop {generation_id}");
        h.ctrl.save_current_preset();
    }
    let ids = attempt_ids(&h);
    assert_eq!((ids.len(), h.ctrl.saved_presets.len()), (3, 3));
    (h, ids)
}

fn attempt_ids(h: &TestHarness) -> Vec<String> {
    h.ctrl.track_attempts.iter().map(|a| a.id.clone()).collect()
}

fn preset_ids(h: &TestHarness) -> Vec<String> {
    h.ctrl.saved_presets.iter().map(|p| p.id.clone()).collect()
}

fn unreadable(h: &TestHarness) -> [Option<String>; 2] {
    [
        h.ctrl.unreadable_attempts_readout(),
        h.ctrl.unreadable_presets_readout(),
    ]
}

fn could_not_read(what: &str) -> Option<String> {
    Some(format!("Could not read {what} for this track."))
}

#[test]
fn a_damaged_attempt_or_preset_hides_only_itself() {
    let damages = [
        ("attempts", "summary_json"),
        ("attempts", "settings_snapshot_json"),
        ("attempts", "semitone_shift"),
        ("practice_presets", "loop_enabled"),
    ];
    type Read = fn(&mut TestHarness);
    let reads: [(&str, Read); 3] = [
        ("choosing the singer", |h| {
            h.ctrl.switch_profile(h.ctrl.active_profile_id.clone());
        }),
        ("changing singer and back", |h| {
            let singer = h.ctrl.active_profile_id.clone();
            h.ctrl.add_profile("Other");
            assert_eq!(unreadable(h), [None, None], "not the new singer's");
            h.ctrl.switch_profile(singer);
        }),
        ("opening the track", |h| {
            let id = loaded_id(h);
            decode_and_open(h, id);
        }),
    ];
    for (table, column) in damages {
        for (how, read) in reads {
            let what = format!("{table}.{column}, {how}");
            let (mut h, mut attempts) = three_of_each();
            let mut presets = preset_ids(&h);
            let (all_attempts, all_presets) = (attempts.clone(), presets.clone());
            let mut says = [None, None];
            let bad = if table == "attempts" {
                says[0] = could_not_read("1 saved attempt");
                attempts.remove(1)
            } else {
                says[1] = could_not_read("1 saved preset");
                presets.remove(1)
            };
            let repair = damage(&h, table, column, &bad);
            read(&mut h);
            assert_eq!(attempt_ids(&h), attempts, "{what}");
            assert_eq!(preset_ids(&h), presets, "{what}");
            assert_eq!(unreadable(&h), says, "{what}");
            assert_eq!(h.ctrl.last_error, None, "{what}");
            assert_eq!(take_files(&h), 3, "{what}: nothing is deleted");

            repair();
            read(&mut h);
            assert_eq!(attempt_ids(&h), all_attempts, "{what}: repaired");
            assert_eq!(preset_ids(&h), all_presets, "{what}: repaired");
            assert_eq!(unreadable(&h), [None, None], "{what}: repaired");
        }
    }
}

/// What the singer does next is saved and listed as usual, and is not called a failure.
#[test]
fn practice_goes_on_with_damaged_attempts_and_presets() {
    let (mut h, ids) = three_of_each();
    let presets = preset_ids(&h);
    for id in &ids[1..] {
        let _ = damage(&h, "attempts", "summary_json", id);
    }
    for id in &presets[1..] {
        let _ = damage(&h, "practice_presets", "loop_enabled", id);
    }
    let both = [
        could_not_read("2 saved attempts"),
        could_not_read("2 saved presets"),
    ];

    let new = record_a_take(&mut h, 5);
    assert_eq!(attempt_ids(&h), [new.clone(), ids[0].clone()]);
    assert_eq!(unreadable(&h)[0], both[0]);

    h.ctrl.loop_preset_name = "New loop".into();
    h.ctrl.save_current_preset();
    let names = h.ctrl.saved_presets.iter().map(|p| p.name.as_str());
    assert!(names.clone().any(|n| n == "New loop"));
    assert_eq!(names.count(), 2);
    let banner = Some("Saved preset 'New loop'.");
    assert_eq!(h.ctrl.status_banner.as_deref(), banner);
    assert_eq!(unreadable(&h), both);

    h.ctrl.request_delete_attempt(&new);
    h.ctrl.discard_edits_and_continue();
    assert_eq!(attempt_ids(&h), ids[..1]);
    assert_eq!(unreadable(&h), both);
    assert_eq!(h.ctrl.last_error, None);
    assert_eq!(take_files(&h), 3, "the damaged attempts keep their takes");
}

#[test]
fn the_count_of_damaged_attempts_is_not_carried_over() {
    for (table, column, says) in HIDDEN {
        let (mut h, first, second) = two_singers();
        for table in ["attempts", "practice_presets"] {
            replace_value(&h, table, "semitone_shift", &first, "damaged");
        }
        h.ctrl.switch_profile(first);
        let one = [
            could_not_read("1 saved attempt"),
            could_not_read("1 saved preset"),
        ];
        assert_eq!(unreadable(&h), one);
        rename_column(&h, table, column, "hidden");
        h.ctrl.switch_profile(second);
        assert!(error(&h).contains(says), "{table}: {}", error(&h));
        assert_eq!(unreadable(&h), [None, None], "{table}");
    }

    let (mut h, first, _) = two_singers();
    replace_value(&h, "attempts", "summary_json", &first, "damaged");
    h.ctrl.switch_profile(first);
    assert!(unreadable(&h)[0].is_some());
    h.ctrl.delete_all_local_data();
    assert_eq!(unreadable(&h), [None, None]);
}

// ---- Plan 38: a change of singer stops what the last one left running ----

type ChangeSinger = fn(&mut AppController, String);
/// Each makes another singer active. The second argument is an existing one's ID.
const SINGER_CHANGES: [(&str, ChangeSinger); 3] = [
    ("switch", |c, other| c.switch_profile(other)),
    ("add", |c, _| c.add_profile("Third")),
    ("delete", |c, _| {
        c.request_delete_profile();
        c.discard_edits_and_continue();
    }),
];

/// None of these makes another singer active.
fn keep_singer(h: &mut TestHarness, other: &str) {
    let active = h.ctrl.active_profile_id.clone();
    h.ctrl.switch_profile(active.clone());
    h.ctrl.switch_profile("nobody".into());
    h.ctrl.add_profile("  ");
    h.ctrl.request_delete_profile();
    h.ctrl.keep_editing();
    assert_eq!(h.ctrl.active_profile_id, active);
    assert!(h.ctrl.profiles.iter().any(|p| p.id == other));
}

#[test]
fn changing_singer_stops_a_recording() {
    let mut wrong = Vec::new();
    for (what, change) in SINGER_CHANGES {
        for read_first in [true, false] {
            let (mut h, _, second) = two_singers();
            let id = h.ctrl.track_attempts[0].id.clone();
            h.ctrl.play_take(&id);
            if read_first {
                read_files(&mut h);
            }
            assert_eq!(sent_takes(&h).0.len(), usize::from(read_first), "{what}");
            keep_singer(&mut h, &second);
            assert!(!sent_takes(&h).1, "{what}: same singer");

            change(&mut h.ctrl, second);
            if !sent_takes(&h).1 {
                wrong.push(format!("{what}, playing {read_first}: not stopped"));
            }
            read_files(&mut h);
            if !sent_takes(&h).0.is_empty() {
                wrong.push(format!("{what}: started after the change"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn mic_stopped(h: &TestHarness) -> bool {
    let commands = h.audio.take_commands();
    let mut commands = commands.iter();
    commands.any(|c| matches!(c, AudioCommand::StopMicCapture))
}

/// The range found for one singer could be confirmed as the next one's (PRO-01).
#[test]
fn changing_singer_ends_the_range_exercise() {
    let found = rusty_voice_scoring::VocalRange::new(50.0, 55.0).unwrap();
    let mut wrong = Vec::new();
    for (what, change) in SINGER_CHANGES {
        for stopped in [false, true] {
            let (mut h, _, second) = two_singers();
            h.ctrl.set_active_tab(ActiveTab::Profile);
            h.ctrl.start_range_exercise();
            set_mic(&mut h, false);
            h.ctrl.range_exercise.as_mut().unwrap().suggested_range = Some(found);
            if stopped {
                h.ctrl.stop_range_exercise();
            }
            h.audio.take_commands();
            keep_singer(&mut h, &second);
            let kept = h.ctrl.range_exercise.as_ref().unwrap();
            assert_eq!(kept.active, !stopped, "{what}: same singer");
            assert_eq!(kept.suggested_range, Some(found), "{what}: same singer");
            assert!(!mic_stopped(&h), "{what}: same singer");

            change(&mut h.ctrl, second);
            if h.ctrl.range_exercise.is_some() {
                wrong.push(format!("{what}, stopped {stopped}: goes on"));
            }
            if !stopped && !mic_stopped(&h) {
                wrong.push(format!("{what}: microphone on"));
            }
            h.ctrl.confirm_suggested_range();
            let mut ranges = h.ctrl.profiles.iter().map(|p| p.comfortable_range);
            if ranges.any(|r| r.is_some()) {
                wrong.push(format!("{what}, stopped {stopped}: another's range"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn changing_singer_ends_the_warmup() {
    let mut wrong = Vec::new();
    for (what, change) in SINGER_CHANGES {
        let (mut h, _, second) = two_singers();
        h.ctrl.set_active_tab(ActiveTab::Profile);
        h.ctrl.save_manual_range();
        h.ctrl.start_warmup();
        set_mic(&mut h, false);
        h.audio.take_commands();
        keep_singer(&mut h, &second);
        assert!(
            h.ctrl.warmup.as_ref().unwrap().active,
            "{what}: same singer"
        );
        assert!(!mic_stopped(&h), "{what}: same singer");

        change(&mut h.ctrl, second);
        // Not only stopped, which would leave the last singer's result on screen.
        if h.ctrl.warmup.is_some() {
            wrong.push(format!("{what}: goes on"));
        }
        if !mic_stopped(&h) {
            wrong.push(format!("{what}: microphone on"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The song plays on, and so does the microphone that listens to it.
#[test]
fn changing_singer_keeps_the_microphone_on_for_practice() {
    let (mut h, _, second) = two_singers();
    h.ctrl.set_active_tab(ActiveTab::Practice);
    set_mic(&mut h, false);
    h.audio.take_commands();
    h.ctrl.switch_profile(second);
    assert!(!mic_stopped(&h));
}

#[test]
fn changing_singer_clears_the_pitch_line() {
    let mut still_shown = Vec::new();
    for (what, change) in SINGER_CHANGES {
        let (mut h, _, second) = two_singers();
        sing_with_audio(&mut h, 4, &[0.5; 40]);
        let drawn = h.ctrl.live_trace.len();
        assert!(drawn > 0);
        keep_singer(&mut h, &second);
        assert_eq!(h.ctrl.live_trace.len(), drawn, "{what}: same singer");
        change(&mut h.ctrl, second);
        if !h.ctrl.live_trace.is_empty() {
            still_shown.push(what);
        }
        push_sung_frames(&h, 4, 3.5, 0.0, 0.5);
        h.ctrl.poll_background_events();
        assert!(!h.ctrl.live_trace.is_empty(), "{what}: the next singer's");
    }
    assert!(still_shown.is_empty(), "still shown: {still_shown:?}");
}

fn range_boxes(h: &TestHarness) -> [&str; 2] {
    [&h.ctrl.manual_low_text, &h.ctrl.manual_high_text]
}

#[test]
fn a_singer_without_a_range_is_not_offered_the_last_ones() {
    let fresh = TestHarness::new();
    let mut wrong = Vec::new();
    for (what, change) in SINGER_CHANGES {
        for save in [true, false] {
            let (mut h, first, second) = two_singers();
            h.ctrl.manual_low_text = "E3".into();
            h.ctrl.manual_high_text = "B4".into();
            if save {
                h.ctrl.save_manual_range();
            }
            keep_singer(&mut h, &second);
            assert_eq!(range_boxes(&h), ["E3", "B4"], "{what}: same singer");

            change(&mut h.ctrl, second);
            if range_boxes(&h) != range_boxes(&fresh) {
                wrong.push(format!("{what}, saved {save}: {:?}", range_boxes(&h)));
            }
            if save && what != "delete" {
                h.ctrl.switch_profile(first);
                assert_eq!(range_boxes(&h), ["E3", "B4"], "{what}: back again");
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ---- Plan 39: deleting everything leaves one new, empty singer ----

/// ID, name and comfortable range of every singer.
type Singers = Vec<(String, String, Option<rusty_voice_scoring::VocalRange>)>;

fn singers(profiles: &[rusty_voice_scoring::SingerProfile]) -> Singers {
    let singers = profiles.iter();
    singers
        .map(|p| (p.id.clone(), p.name.clone(), p.comfortable_range))
        .collect()
}

#[test]
fn deleting_everything_leaves_one_new_singer() {
    let (mut h, first, second) = two_singers();
    h.ctrl.save_manual_range();
    h.ctrl.delete_all_local_data();
    assert_eq!(h.ctrl.last_error, None);

    let shown = singers(&h.ctrl.profiles);
    assert_eq!(shown.len(), 1, "{shown:?}");
    let (id, name, range) = &shown[0];
    assert!(![&first, &second].contains(&id), "a deleted singer's ID");
    assert_eq!((name.as_str(), *range), ("Default Singer", None));
    assert_eq!(h.ctrl.profiles[0].observed_range, None);
    assert_eq!(&h.ctrl.active_profile_id, id);
    assert_eq!(singers(&h.ctrl.db.list_profiles().unwrap()), shown);
}

/// Each was refused with `FOREIGN KEY constraint failed`, as its singer had been deleted.
#[test]
fn attempts_and_presets_can_be_saved_after_deleting_everything() {
    let (mut h, _, _) = two_singers();
    h.ctrl.delete_all_local_data();
    open_practice_track(&mut h);
    h.ctrl.save_current_preset();
    let preset_error = error(&h);
    h.ctrl.last_error = None;
    sing_with_audio(&mut h, 9, &[]);
    h.ctrl.pause();
    assert_eq!([preset_error, error(&h)], ["", ""]);
    let one = all_but("nothing", &h.ctrl.active_profile_id, &loaded_id(&h));
    assert_eq!(history_owners(&h), one);
}

#[test]
fn deleting_everything_ends_what_the_singer_was_doing() {
    let found = rusty_voice_scoring::VocalRange::new(50.0, 55.0).unwrap();
    let mut wrong = Vec::new();
    for warmup in [false, true] {
        let (mut h, _, _) = two_singers();
        sing_with_audio(&mut h, 4, &[0.5; 40]);
        h.ctrl.pause();
        assert!(!h.ctrl.live_trace.is_empty() && h.ctrl.last_score_summary.is_some());
        h.ctrl.set_active_tab(ActiveTab::Profile);
        h.ctrl.manual_low_text = "E3".into();
        h.ctrl.manual_high_text = "B4".into();
        h.ctrl.save_manual_range();
        if warmup {
            h.ctrl.start_warmup();
        } else {
            h.ctrl.start_range_exercise();
            h.ctrl.range_exercise.as_mut().unwrap().suggested_range = Some(found);
        }
        set_mic(&mut h, false);
        h.audio.take_commands();

        h.ctrl.delete_all_local_data();
        let what = if warmup { "warm-up" } else { "exercise" };
        if h.ctrl.warmup.is_some() || h.ctrl.range_exercise.is_some() {
            wrong.push(format!("{what}: goes on"));
        }
        if !mic_stopped(&h) {
            wrong.push(format!("{what}: microphone on"));
        }
        if !h.ctrl.live_trace.is_empty() || h.ctrl.last_score_summary.is_some() {
            wrong.push(format!("{what}: pitch line or score shown"));
        }
        if range_boxes(&h) != ["A2", "C4"] {
            wrong.push(format!("{what}: {:?}", range_boxes(&h)));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_failed_deletion_keeps_the_singers() {
    let (mut h, first, _) = two_singers();
    h.ctrl.save_manual_range();
    h.ctrl.start_range_exercise();
    let before = singers(&h.ctrl.profiles);
    h.ctrl.db.set_query_only(true).unwrap();
    h.ctrl.delete_all_local_data();
    assert!(error(&h).contains("Failed to delete local database records"));
    assert_eq!(singers(&h.ctrl.profiles), before);
    assert_eq!(h.ctrl.active_profile_id, first);
    assert!(h.ctrl.range_exercise.is_some());
}

// ---- Plan 40: deleted songs leave the analysis queue ----

type Jobs = Vec<(String, AnalysisJobState)>;

fn jobs(h: &TestHarness) -> Jobs {
    let jobs = h.ctrl.analysis_queue.jobs().iter();
    jobs.map(|j| (j.track_id.clone(), j.state.clone()))
        .collect()
}

/// Five tracks whose jobs are done, failed, cancelled, running and pending, in this order.
fn a_job_in_every_state() -> (TestHarness, [String; 5]) {
    let mut h = TestHarness::new();
    import_tracks(&mut h, 5);
    let done = finish_next_analysis(&mut h, 57.0);
    let failed = fail_next_analysis(&mut h);
    let cancelled = running_track(&h);
    h.ctrl.cancel_job(&cancelled);
    h.worker.take_analysis_requests();
    h.ctrl.pump_analysis_queue();
    let running = running_track(&h);
    let all = jobs(&h);
    let mut pending = all.iter().filter(|(_, s)| *s == AnalysisJobState::Pending);
    let (pending, None) = (pending.next().unwrap().0.clone(), pending.next()) else {
        panic!("{all:?}");
    };
    (h, [done, failed, cancelled, running, pending])
}

#[test]
fn a_deleted_track_leaves_the_queue_whatever_its_job_was() {
    let mut wrong = Vec::new();
    for n in 0..5 {
        let (mut h, ids) = a_job_in_every_state();
        let mut others = jobs(&h);
        let at = others.iter().position(|(id, _)| *id == ids[n]).unwrap();
        let (_, state) = others.remove(at);
        delete_when_asked(&mut h, &ids[n]);
        if jobs(&h) != others {
            wrong.push(format!("{state:?}: {:?}", jobs(&h)));
        }
        // Its `Retry` could only fail.
        h.ctrl.retry_job(&ids[n]);
        if h.ctrl.last_error.is_some() {
            wrong.push(format!("{state:?}, retried: {}", error(&h)));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn deleting_everything_empties_the_queue() {
    let (mut h, _) = a_job_in_every_state();
    h.ctrl.set_queue_paused(true);
    h.ctrl.delete_all_local_data();
    assert_eq!(jobs(&h), []);
    assert!(h.ctrl.analysis_queue.is_paused(), "as the singer left it");

    h.ctrl.set_queue_paused(false);
    h.worker.take_analysis_requests();
    import_tracks(&mut h, 1);
    assert_eq!(h.worker.take_analysis_requests().len(), 1);
}

/// The worker may report on an analysis after its track was deleted.
#[test]
fn late_news_of_an_analysis_does_not_bring_back_a_deleted_track() {
    type Late = fn(u64, String) -> WorkerEvent;
    let news: [(&str, Late); 4] = [
        ("progress", |job_id, track_id| {
            WorkerEvent::AnalysisProgress {
                job_id,
                track_id,
                progress: 0.5,
            }
        }),
        ("completed", |job_id, track_id| {
            WorkerEvent::AnalysisCompleted {
                job_id,
                track_id,
                result: Box::new(synthetic_analysis_for(Vec::new(), 44_100, 0.5)),
                stem_cache_path: None,
            }
        }),
        ("failed", |job_id, track_id| WorkerEvent::AnalysisFailed {
            job_id,
            track_id,
            error: "no melody".into(),
        }),
        ("cancelled", |job_id, track_id| {
            WorkerEvent::AnalysisCancelled { job_id, track_id }
        }),
    ];
    for (what, late) in news {
        for (way, delete) in WAYS_TO_DELETE_THE_OPEN_TRACK {
            let mut h = TestHarness::new();
            import_tracks(&mut h, 2);
            let job = h.worker.take_analysis_requests().remove(0);
            delete(&mut h, &job.track_id);
            h.worker.push_event(late(job.job_id, job.track_id.clone()));
            h.ctrl.poll_background_events();
            let left = jobs(&h);
            assert!(
                left.iter().all(|(id, _)| *id != job.track_id),
                "{what}, {way}: {left:?}"
            );
            assert_eq!(h.ctrl.last_error, None, "{what}, {way}");
            // The other track's turn comes.
            let next = h.worker.take_analysis_requests().len();
            assert_eq!(next, usize::from(way == "track"), "{what}, {way}");
        }
    }
}

/// The track is still there, so its analysis can still be asked for.
#[test]
fn a_failed_deletion_keeps_the_job() {
    for (way, delete) in WAYS_TO_DELETE_THE_OPEN_TRACK {
        let (mut h, ids) = a_job_in_every_state();
        h.ctrl.db.set_query_only(true).unwrap();
        delete(&mut h, &ids[3]);
        assert!(error(&h).contains("Failed to delete"), "{way}");
        assert_eq!(jobs(&h).len(), 5, "{way}");
        h.ctrl.db.set_query_only(false).unwrap();
        h.ctrl.last_error = None;
        if way == "track" {
            // Its analysis was stopped, and must not hold up the next one.
            h.ctrl.pump_analysis_queue();
            assert_eq!(running_track(&h), ids[4]);
        }
        h.ctrl.retry_job(&ids[3]);
        assert!(jobs(&h).contains(&(ids[3].clone(), AnalysisJobState::Pending)));
        assert_eq!(h.ctrl.last_error, None, "{way}");
    }
}

// ---- Plan 41: damaged attempts and presets can be deleted ----

/// Asks about deleting the damaged attempts, or the damaged presets.
fn ask_to_delete_unreadable(h: &mut TestHarness, table: &str) {
    if table == "attempts" {
        h.ctrl.request_delete_unreadable_attempts();
    } else {
        h.ctrl.request_delete_unreadable_presets();
    }
}

fn unreadable_questions(h: &TestHarness) -> [Option<String>; 2] {
    [
        h.ctrl.delete_unreadable_attempts_prompt(),
        h.ctrl.delete_unreadable_presets_prompt(),
    ]
}

fn unreadable_question(table: &str, count: usize) -> [Option<String>; 2] {
    let s = if count == 1 { "" } else { "s" };
    if table == "attempts" {
        let question = format!(
            "Delete {count} saved attempt{s} that could not be read for this track, with any \
             recorded takes? This cannot be undone. Attempts that can be read are kept."
        );
        [Some(question), None]
    } else {
        let question = format!(
            "Delete {count} saved preset{s} that could not be read for this track? This \
             cannot be undone. Presets that can be read are kept."
        );
        [None, Some(question)]
    }
}

/// Three attempts with takes and three presets. The two older of each cannot be read.
/// Returns the IDs of those that can.
fn two_of_each_damaged() -> (TestHarness, [String; 2]) {
    let (mut h, attempts) = three_of_each();
    let presets = preset_ids(&h);
    for id in &attempts[1..] {
        let _ = damage(&h, "attempts", "summary_json", id);
    }
    for id in &presets[1..] {
        let _ = damage(&h, "practice_presets", "loop_enabled", id);
    }
    h.ctrl.switch_profile(h.ctrl.active_profile_id.clone());
    assert!(unreadable(&h).iter().all(Option::is_some));
    (h, [attempts[0].clone(), presets[0].clone()])
}

const TABLES: [&str; 2] = ["attempts", "practice_presets"];

#[test]
fn damaged_attempts_and_presets_are_deleted_once_confirmed() {
    for (n, table) in TABLES.into_iter().enumerate() {
        let (mut h, [attempt, preset]) = two_of_each_damaged();
        let mut says = unreadable(&h);
        ask_to_delete_unreadable(&mut h, table);
        for _ in 0..3 {
            h.ctrl.poll_background_events();
        }
        assert_eq!(unreadable_questions(&h), unreadable_question(table, 2));
        assert_eq!(h.ctrl.unsaved_prompt(), None);
        h.ctrl.keep_editing();
        assert_eq!(unreadable_questions(&h), [None, None]);
        assert_eq!(unreadable(&h), says, "{table}: kept");
        assert_eq!(take_files(&h), 3, "{table}: kept");

        ask_to_delete_unreadable(&mut h, table);
        h.ctrl.discard_edits_and_continue();
        says[n] = None;
        assert_eq!(unreadable(&h), says, "{table}");
        assert_eq!(attempt_ids(&h), [attempt.as_str()], "{table}");
        assert_eq!(preset_ids(&h), [preset], "{table}");
        let takes = if table == "attempts" { 1 } else { 3 };
        assert_eq!(take_files(&h), takes, "{table}");
        assert!(h.ctrl.has_take(&attempt), "{table}");
        assert_eq!(h.ctrl.last_error, None, "{table}");

        // Nothing is left to ask about.
        ask_to_delete_unreadable(&mut h, table);
        assert_eq!(unreadable_questions(&h), [None, None], "{table}");
    }
}

#[test]
fn what_is_readable_again_when_the_answer_comes_is_kept() {
    for table in TABLES {
        let (mut h, attempts) = three_of_each();
        let presets = preset_ids(&h);
        let (column, id) = match table {
            "attempts" => ("summary_json", &attempts[1]),
            _ => ("loop_enabled", &presets[1]),
        };
        let repair = damage(&h, table, column, id);
        h.ctrl.switch_profile(h.ctrl.active_profile_id.clone());
        ask_to_delete_unreadable(&mut h, table);
        assert_eq!(unreadable_questions(&h), unreadable_question(table, 1));
        repair();
        h.ctrl.discard_edits_and_continue();
        assert_eq!(attempt_ids(&h), attempts, "{table}");
        assert_eq!(preset_ids(&h), presets, "{table}");
        assert_eq!(unreadable(&h), [None, None], "{table}");
        assert_eq!(take_files(&h), 3, "{table}");
    }
}

/// The question is about one singer and one track.
#[test]
fn a_change_of_singer_or_track_withdraws_the_question_about_damaged_rows() {
    type Leave = fn(&mut TestHarness);
    let ways: [(&str, Leave); 3] = [
        ("singer", |h| h.ctrl.add_profile("Other")),
        ("track", |h| {
            let id = loaded_id(h);
            decode_and_open(h, id);
        }),
        ("everything deleted", |h| h.ctrl.delete_all_local_data()),
    ];
    for table in TABLES {
        for (what, leave) in ways {
            let (mut h, _) = two_of_each_damaged();
            let singer = h.ctrl.active_profile_id.clone();
            let says = unreadable(&h);
            ask_to_delete_unreadable(&mut h, table);
            assert_eq!(unreadable_questions(&h), unreadable_question(table, 2));
            leave(&mut h);
            assert_eq!(unreadable_questions(&h), [None, None], "{table}, {what}");
            h.ctrl.discard_edits_and_continue();
            if what != "everything deleted" {
                h.ctrl.switch_profile(singer);
                assert_eq!(unreadable(&h), says, "{table}, {what}");
            }
        }
    }
}

/// With edits unsaved, opening a track is a question too, and must not push this one out.
#[test]
fn the_question_about_damaged_rows_stays_when_a_track_has_loaded() {
    for table in TABLES {
        let (mut h, _) = two_of_each_damaged();
        let open = loaded_id(&h);
        import_tracks(&mut h, 1);
        let other = finish_next_analysis(&mut h, 60.0);
        insert_note(&mut h);
        h.ctrl.open_track_for_practice(&other, None);
        ask_to_delete_unreadable(&mut h, table);
        assert_eq!(unreadable_questions(&h), unreadable_question(table, 2));
        finish_loading(&mut h);
        assert_eq!(unreadable_questions(&h), unreadable_question(table, 2));
        assert_eq!(loaded_id(&h), open);
    }
}

#[test]
fn damaged_rows_that_cannot_be_deleted_stay_and_an_error_says_so() {
    for (table, says) in [
        ("attempts", "Failed to delete unreadable attempts"),
        ("practice_presets", "Failed to delete unreadable presets"),
    ] {
        let (mut h, _) = two_of_each_damaged();
        let before = unreadable(&h);
        ask_to_delete_unreadable(&mut h, table);
        h.ctrl.db.set_query_only(true).unwrap();
        h.ctrl.discard_edits_and_continue();
        assert!(error(&h).contains(says), "{}", error(&h));
        assert_eq!(unreadable(&h), before, "{table}");
        assert_eq!(take_files(&h), 3, "{table}");
    }
}

// ---- Plan 43: corrections that cannot be read are not replaced unasked ----

/// Damages the melody in this row, saved together with an analysis (Plan 48).
fn damage_first_melody(disk: &rusqlite::Connection, row: i64) {
    let sql = "UPDATE melody_revisions SET notes_json = 'damaged' WHERE rowid = ?1";
    assert_eq!(disk.execute(sql, [row]).unwrap(), 1);
}

/// How the track is when its melody or analysis is damaged: open, opened afterwards, or not
/// open at all.
const WHEN: [&str; 3] = ["open", "opened afterwards", "not open"];

/// A saved melody whose deleted note at 0.2 s gave way to one at 2 s, with either the
/// melody's notes or the analysis it was made from damaged on the disk. The first melody
/// saved with that analysis has the same notes, and is damaged with it (Plan 48).
fn damaged_corrections(table: &str, when: &str) -> (TestHarness, String) {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, 0.2, 1.8);
    insert_note(&mut h);
    assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
    h.ctrl.save_current_melody_revision();
    let id = loaded_id(&h);
    if when != "open" {
        h = reopen(h);
    }
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let damage = match table {
        "melody_revisions" => {
            "UPDATE melody_revisions SET notes_json = 'damaged' WHERE user_modified = 1"
        }
        _ => {
            damage_first_melody(&disk, 1);
            "UPDATE analyses SET result_json = 'damaged'"
        }
    };
    assert_eq!(disk.execute(damage, []).unwrap(), 1);
    if when == "opened afterwards" {
        decode_and_open(&mut h, id.clone());
    }
    (h, id)
}

/// The melody in use, as it is on the disk.
fn latest_notes_json(h: &TestHarness) -> String {
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let sql = "SELECT notes_json FROM melody_revisions ORDER BY rowid DESC LIMIT 1";
    disk.query_row(sql, [], |r| r.get(0)).unwrap()
}

const UNREADABLE_MELODY: &str = "The saved melody of \"speed_a3\" could not be read, so it \
     cannot be merged. Replacing it stops using any corrections in it. Choose how to apply the \
     new automatic analysis:";

/// ANA-04: what cannot be read may hold corrections, so it is asked about like them.
#[test]
fn a_melody_that_cannot_be_read_is_not_replaced_unasked() {
    for when in WHEN {
        let (mut h, id) = damaged_corrections("melody_revisions", when);
        finish_reanalysis_of(&mut h, &id, &[(0.5, 1.5)]);
        assert_eq!(latest_notes_json(&h), "damaged", "{when}");
        assert_eq!(asked_about(&h), Some(id.as_str()), "{when}");
        assert_eq!(h.ctrl.review_prompt().unwrap(), UNREADABLE_MELODY);
        assert!(!h.ctrl.review_can_merge(), "{when}");
        assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);

        // It is asked about again after a restart.
        let mut h = reopen(h);
        assert_eq!(asked_about(&h), Some(id.as_str()), "{when}");
        assert_eq!(h.ctrl.review_prompt().unwrap(), UNREADABLE_MELODY);

        h.ctrl.cancel_reanalysis_review();
        assert_eq!(asked_about(&h), None);
        assert!(h.ctrl.db.get_pending_reanalysis(&id).unwrap().is_none());
        assert_eq!(latest_notes_json(&h), "damaged", "{when}");
    }
}

/// Analysing again is the only way to get a melody back in the app.
#[test]
fn a_melody_that_cannot_be_read_can_be_replaced() {
    for when in WHEN {
        let (mut h, id) = damaged_corrections("melody_revisions", when);
        finish_reanalysis_of(&mut h, &id, &[(0.5, 1.5)]);
        assert_eq!(asked_about(&h), Some(id.as_str()), "{when}");
        h.ctrl.last_error = None;
        h.ctrl.accept_reanalysis_replace();
        assert_eq!(h.ctrl.last_error, None, "{when}");
        assert_eq!(asked_about(&h), None, "{when}");
        if when == "not open" {
            decode_and_open(&mut h, id.clone());
        }
        assert_eq!(targets(&h), [REANALYSED], "{when}");
        assert_eq!(stored_revision(&h, &id).notes, h.ctrl.active_notes());
        assert_list_is_current(&mut h, when);
    }
}

/// The corrections themselves can be read, so they can be merged. Which notes were deleted
/// cannot be told, and the question says so.
#[test]
fn corrections_of_an_analysis_that_cannot_be_read_are_asked_about() {
    for when in WHEN {
        let analysed_again = || {
            let (mut h, id) = damaged_corrections("analyses", when);
            finish_reanalysis_of(&mut h, &id, &[(0.5, 1.5)]);
            assert_eq!(asked_about(&h), Some(id.as_str()), "{when}");
            assert_eq!(
                h.ctrl.review_prompt().unwrap(),
                "\"speed_a3\" has 1 user-edited target(s). An earlier version of it could \
                 not be read, so merging may bring back notes you deleted. Choose how to apply \
                 the new automatic analysis:"
            );
            assert!(h.ctrl.review_can_merge());
            // Not still "Analysing".
            assert_eq!(track_status(&h, &id), TrackAnalysisStatus::NeedsReview);
            h.ctrl.last_error = None;
            (h, id)
        };

        let (mut h, id) = analysed_again();
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(h.ctrl.last_error, None, "{when}");
        assert_eq!(asked_about(&h), None, "{when}");
        if when == "not open" {
            decode_and_open(&mut h, id.clone());
        }
        assert_eq!(targets(&h), [REANALYSED, ADDED], "{when}");
        assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Ready);

        let (mut h, id) = analysed_again();
        h.ctrl.cancel_reanalysis_review();
        assert_eq!(h.ctrl.last_error, None, "{when}");
        assert_eq!(asked_about(&h), None, "{when}");
        assert_eq!(track_status(&h, &id), TrackAnalysisStatus::NeedsReview);
        assert_eq!(stored_revision(&h, &id).notes[0].midi_center, ADDED.0);

        // It is asked about again after a restart.
        let (h, id) = analysed_again();
        let mut h = reopen(h);
        assert_eq!(asked_about(&h), Some(id.as_str()), "{when}");
        h.ctrl.accept_reanalysis_replace();
        assert_eq!(h.ctrl.last_error, None, "{when}");
        assert_eq!(asked_about(&h), None, "{when}");
        decode_and_open(&mut h, id);
        assert_eq!(targets(&h), [REANALYSED], "{when}");
    }
}

/// The open melody is still whole when the saved one is damaged, and saving it again puts
/// that right.
#[test]
fn saving_the_open_melody_makes_it_readable_again() {
    let (mut h, id) = damaged_corrections("melody_revisions", "open");
    finish_reanalysis(&mut h);
    h.ctrl.cancel_reanalysis_review();
    h.ctrl.save_current_melody_revision();
    assert_eq!(targets(&h), [ADDED]);
    assert_eq!(stored_revision(&h, &id).notes, h.ctrl.active_notes());
}

/// Deleting is a correction too, but leaves nothing to count.
#[test]
fn deletions_from_an_analysis_that_cannot_be_read_are_asked_about() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
    h.ctrl.save_current_melody_revision();
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    disk.execute("UPDATE analyses SET result_json = 'damaged'", [])
        .unwrap();
    damage_first_melody(&disk, 1);
    finish_reanalysis(&mut h);
    assert_eq!(
        h.ctrl.review_prompt().unwrap(),
        "\"speed_a3\" may have deleted notes. An earlier version of it could not be read, so \
         merging may bring back notes you deleted. Choose how to apply the new automatic \
         analysis:"
    );
}

/// Without the analysis the melody can still be corrected, saved and merged.
#[test]
fn a_melody_whose_analysis_cannot_be_read_can_still_be_saved() {
    for merge in [false, true] {
        let (mut h, id) = damaged_corrections("analyses", "opened afterwards");
        let ed = h.ctrl.melody_editor.as_mut().unwrap();
        ed.insert_note(2.7, 2.9, 44_100, 65.0).unwrap();
        let mut expected = vec![ADDED, (65.0, 2.7, 2.9)];
        if merge {
            finish_reanalysis(&mut h);
            h.ctrl.accept_reanalysis_merge();
            assert_eq!(asked_about(&h), None);
            expected.insert(0, REANALYSED);
        } else {
            h.ctrl.save_current_melody_revision();
        }
        assert!(!h.ctrl.melody_unsaved(), "merge: {merge}");
        assert_eq!(targets(&h), expected, "merge: {merge}");
        assert_eq!(stored_revision(&h, &id).notes, h.ctrl.active_notes());
    }
}

/// Stopping an analysis puts the track's status back, which must not depend on it.
#[test]
fn a_track_whose_analysis_cannot_be_read_is_not_left_analysing() {
    let (mut h, id) = damaged_corrections("analyses", "open");
    start_reanalysis(&mut h);
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::Analysing);
    h.ctrl.cancel_job(&id);
    assert_eq!(track_status(&h, &id), TrackAnalysisStatus::NeedsReview);
}

/// There is nothing to lose, whether or not the analysis can be read.
#[test]
fn an_uncorrected_melody_is_replaced_unasked_without_its_analysis() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    disk.execute("UPDATE analyses SET result_json = 'damaged'", [])
        .unwrap();
    finish_reanalysis(&mut h);
    assert_eq!(asked_about(&h), None);
    assert_eq!(targets(&h), [REANALYSED]);
}

/// A longer note that a merge added covers what was deleted, so once the other corrections
/// are undone there is nothing left to ask about.
#[test]
fn a_covered_deletion_is_not_asked_about() {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, 0.2, 0.4);
    insert_note(&mut h);
    assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
    h.ctrl.save_current_melody_revision();
    finish_reanalysis_with(&mut h, &[(0.1, 1.5)]);
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [(55.0, 0.1, 1.5), ADDED]);
    delete_nth_note(&mut h, 1);
    h.ctrl.save_current_melody_revision();

    finish_reanalysis(&mut h);
    assert_eq!(asked_about(&h), None);
    assert_eq!(targets(&h), [REANALYSED]);
}

/// An open track whose deleted note at 0.5 s was then missed by a second analysis, with
/// either the first analysis, along with the first melody saved with it, or the melody that
/// lacks the note damaged on the disk. The second analysis and its melody are whole.
fn damaged_history(table: &str, corrected: bool) -> (TestHarness, String) {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(1));
    if corrected {
        insert_note(&mut h);
    }
    h.ctrl.save_current_melody_revision();
    finish_reanalysis_with(&mut h, &[]);
    h.ctrl.accept_reanalysis_merge();
    if !corrected {
        // Then nothing but the removal is left to ask about.
        h.ctrl.melody_editor.as_mut().unwrap().reset_to_automatic();
        h.ctrl.save_current_melody_revision();
    }
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let damage = match table {
        "melody_revisions" => "UPDATE melody_revisions SET notes_json = 'damaged' WHERE rowid = 2",
        _ => {
            damage_first_melody(&disk, 1);
            "UPDATE analyses SET result_json = 'damaged' WHERE rowid = 1"
        }
    };
    assert_eq!(disk.execute(damage, []).unwrap(), 1);
    let id = loaded_id(&h);
    assert_eq!(stored_revision(&h, &id).user_modified, corrected);
    (h, id)
}

/// ANA-04: a deleted note may be all there was to ask about, so not being able to tell is
/// asked about too (Plan 44).
#[test]
fn deletions_before_what_cannot_be_read_are_asked_about() {
    for table in ["analyses", "melody_revisions"] {
        let (mut h, id) = damaged_history(table, false);
        finish_reanalysis(&mut h);
        let question = "\"speed_a3\" may have deleted notes. An earlier version of it could not \
             be read, so merging may bring back notes you deleted. Choose how to apply the new \
             automatic analysis:";
        assert_eq!(h.ctrl.review_prompt().as_deref(), Some(question), "{table}");
        assert_eq!(targets(&h), [], "{table}");
        assert!(h.ctrl.review_can_merge());

        // Nothing changes until the singer chooses, not even by a restart.
        h.ctrl.cancel_reanalysis_review();
        assert_eq!(stored_revision(&h, &id).notes, [], "{table}");
        finish_reanalysis(&mut h);
        let mut h = reopen(h);
        assert_eq!(h.ctrl.review_prompt().as_deref(), Some(question), "{table}");
        decode_and_open(&mut h, id.clone());
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [REANALYSED], "{table}");

        // The singer was told, and has the whole analysis now.
        finish_reanalysis_with(&mut h, &[(0.6, 1.6)]);
        assert_eq!(asked_about(&h), None, "{table}");
        assert_eq!(targets(&h), [(55.0, 0.6, 1.6)], "{table}");
    }
}

/// The merge brings the deleted note back, so the question must say that it may.
#[test]
fn a_merge_warns_of_deletions_before_what_cannot_be_read() {
    for table in ["analyses", "melody_revisions"] {
        let (mut h, _) = damaged_history(table, true);
        finish_reanalysis(&mut h);
        assert_eq!(
            h.ctrl.review_prompt().unwrap(),
            "\"speed_a3\" has 1 user-edited target(s). An earlier version of it could not be \
             read, so merging may bring back notes you deleted. Choose how to apply the new \
             automatic analysis:",
            "{table}"
        );
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [REANALYSED, ADDED], "{table}");

        // What else was deleted there is still not known.
        finish_reanalysis(&mut h);
        let prompt = h.ctrl.review_prompt().unwrap();
        assert!(prompt.contains("could not be read"), "{prompt}");
    }
}

/// `Replace All` forgets what was removed before it, so damage there no longer matters.
#[test]
fn damage_before_a_whole_analysis_is_not_asked_about() {
    for table in ["analyses", "melody_revisions"] {
        let (mut h, id) = damaged_history(table, true);
        finish_reanalysis(&mut h);
        h.ctrl.accept_reanalysis_replace();
        finish_reanalysis_with(&mut h, &[(0.6, 1.6)]);
        assert_eq!(asked_about(&h), None, "{table}");
        assert_eq!(targets(&h), [(55.0, 0.6, 1.6)], "{table}");

        // Nor does it add a warning to a question about later corrections.
        insert_note(&mut h);
        finish_reanalysis(&mut h);
        assert_eq!(asked_about(&h), Some(id.as_str()), "{table}");
        let prompt = h.ctrl.review_prompt().unwrap();
        assert!(!prompt.contains("could not be read"), "{prompt}");
    }
}

// ---- Plan 45: a note kept by a merge and deleted afterwards stays deleted ----

const KEPT: (f64, f64, f64) = (60.0, 0.2, 1.0);

/// An open track whose analysed note was moved to [`KEPT`], and kept by a merge with an
/// analysis that found nothing.
fn kept_note(with_another: bool) -> TestHarness {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, KEPT.1, KEPT.2);
    let ed = h.ctrl.melody_editor.as_mut().unwrap();
    assert!(ed.move_note_pitch(1, KEPT.0));
    if with_another {
        insert_note(&mut h);
    }
    finish_reanalysis_with(&mut h, &[]);
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h)[0], KEPT);
    h
}

fn delete_nth_note(h: &mut TestHarness, n: usize) {
    let id = h.ctrl.active_notes()[n].id;
    assert!(h.ctrl.melody_editor.as_mut().unwrap().delete_note(id));
}

/// ANA-04: the analysis in use never had the note, so only the melodies before show that
/// one was found there.
#[test]
fn a_kept_note_deleted_later_stays_deleted() {
    for with_another in [true, false] {
        for (save, missed_again) in [(true, false), (false, false), (true, true)] {
            let case = format!("other: {with_another}, saved: {save}, missed: {missed_again}");
            let mut h = kept_note(with_another);
            delete_nth_note(&mut h, 0);
            if save {
                h.ctrl.save_current_melody_revision();
                let id = loaded_id(&h);
                h = reopen(h);
                decode_and_open(&mut h, id);
            }
            let left = if with_another { vec![ADDED] } else { vec![] };
            if missed_again {
                finish_reanalysis_with(&mut h, &[]);
                h.ctrl.accept_reanalysis_merge();
            }
            assert_eq!(targets(&h), left, "{case}");

            finish_reanalysis_with(&mut h, &[(0.2, 1.0), (1.2, 1.5)]);
            let prompt = h.ctrl.review_prompt().unwrap_or_default();
            assert!(
                prompt.contains("Merging leaves out 1 new note where"),
                "{case}: {prompt}"
            );
            h.ctrl.accept_reanalysis_merge();
            let mut expected = vec![(55.0, 1.2, 1.5)];
            expected.extend(left);
            assert_eq!(targets(&h), expected, "{case}");

            // Until the singer takes a whole analysis.
            finish_reanalysis(&mut h);
            h.ctrl.accept_reanalysis_replace();
            finish_reanalysis_with(&mut h, &[(0.2, 1.0)]);
            assert_eq!(asked_about(&h), None, "{case}");
        }
    }
}

/// A note that is still there is a correction to keep, not something removed.
#[test]
fn a_kept_note_that_is_still_there_leaves_nothing_out() {
    let mut h = kept_note(false);
    for _ in 0..2 {
        finish_reanalysis_with(&mut h, &[(0.2, 1.0), (1.2, 1.5)]);
        let prompt = h.ctrl.review_prompt().unwrap();
        assert!(!prompt.contains("leaves out"), "{prompt}");
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [KEPT, (55.0, 1.2, 1.5)]);
    }
}

/// The singer's own note where no analysis had found one says nothing about later ones,
/// as before a merge.
#[test]
fn an_added_note_deleted_after_a_merge_is_not_remembered() {
    let mut h = kept_note(true);
    delete_nth_note(&mut h, 1);
    h.ctrl.save_current_melody_revision();
    finish_reanalysis_with(&mut h, &[(ADDED.1, ADDED.2)]);
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [KEPT, (55.0, ADDED.1, ADDED.2)]);
}

/// Saved corrections that are gone on screen, but not saved so, are still asked about.
#[test]
fn corrections_dropped_on_screen_are_not_lost_unasked() {
    // A reset is not taken for deleting each kept note.
    let mut h = kept_note(true);
    h.ctrl.melody_editor.as_mut().unwrap().reset_to_automatic();
    assert_eq!(targets(&h), []);
    finish_reanalysis(&mut h);
    let prompt = h.ctrl.review_prompt().unwrap();
    assert!(prompt.contains("2 user-edited target(s)"), "{prompt}");

    // Nor is there anything on screen to ask about once an added note is deleted.
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    insert_note(&mut h);
    h.ctrl.save_current_melody_revision();
    delete_nth_note(&mut h, 1);
    finish_reanalysis(&mut h);
    let prompt = h.ctrl.review_prompt().unwrap();
    assert!(prompt.contains("1 user-edited target(s)"), "{prompt}");
}

// ---- Plan 46: a saved reset forgets what was removed ----

fn reset(h: &mut TestHarness) {
    h.ctrl.melody_editor.as_mut().unwrap().reset_to_automatic();
}

/// A track whose only note was corrected or deleted, after merging an analysis that found
/// notes at these times.
fn merged(corrected: bool, found: &[(f64, f64)]) -> TestHarness {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, KEPT.1, KEPT.2);
    let ed = h.ctrl.melody_editor.as_mut().unwrap();
    if corrected {
        assert!(ed.move_note_pitch(1, KEPT.0));
    } else {
        assert!(ed.delete_note(1));
    }
    h.ctrl.save_current_melody_revision();
    finish_reanalysis_with(&mut h, found);
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), if corrected { vec![KEPT] } else { vec![] });
    h
}

/// ANA-04: the singer took the whole analysis, so there is nothing to ask about, whether it
/// had missed the note or found it at slightly other times.
#[test]
fn a_saved_reset_after_a_merge_is_not_asked_about() {
    let shifted = &[(0.25, 0.95)][..];
    for (corrected, found) in [(true, &[][..]), (true, shifted), (false, shifted)] {
        let case = format!("corrected: {corrected}, found: {found:?}");
        let mut h = merged(corrected, found);
        reset(&mut h);
        h.ctrl.save_current_melody_revision();
        let id = loaded_id(&h);
        let mut h = reopen(h);
        decode_and_open(&mut h, id);
        for times in [(0.24, 0.96), (0.2, 1.0), (0.26, 0.9)] {
            finish_reanalysis_with(&mut h, &[times]);
            assert_eq!(h.ctrl.review_prompt(), None, "{case}");
            assert_eq!(targets(&h), [(55.0, times.0, times.1)], "{case}");
        }
    }
}

/// Such a reset shows nothing and cannot be undone, so it must not forget the deletion,
/// now or with a later save.
#[test]
fn a_reset_that_changes_nothing_forgets_nothing() {
    for with_another in [false, true] {
        let mut h = merged(false, &[]);
        reset(&mut h);
        let mut expected = vec![];
        if with_another {
            insert_note(&mut h);
            expected.push(ADDED);
        }
        h.ctrl.save_current_melody_revision();
        finish_reanalysis_with(&mut h, &[(0.2, 1.0)]);
        let prompt = h.ctrl.review_prompt().unwrap();
        assert!(prompt.contains("leaves out 1 new note"), "{prompt}");
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), expected);
    }
}

/// What cannot be read no longer matters once the singer took the whole analysis.
#[test]
fn damage_before_a_saved_reset_is_not_asked_about() {
    for table in ["analyses", "melody_revisions"] {
        let (mut h, _) = damaged_history(table, true);
        reset(&mut h);
        h.ctrl.save_current_melody_revision();
        finish_reanalysis(&mut h);
        assert_eq!(asked_about(&h), None, "{table}");
        assert_eq!(targets(&h), [REANALYSED], "{table}");
    }
}

/// Corrections made after the reset are asked about, but nothing from before it.
#[test]
fn only_corrections_after_a_reset_are_asked_about() {
    for save_between in [true, false] {
        for save in [true, false] {
            let case = format!("reset saved: {save_between}, note saved: {save}");
            let mut h = merged(true, &[]);
            reset(&mut h);
            if save_between {
                h.ctrl.save_current_melody_revision();
            }
            insert_note(&mut h);
            if save {
                h.ctrl.save_current_melody_revision();
            }
            finish_reanalysis_with(&mut h, &[(0.2, 1.0)]);
            let prompt = h.ctrl.review_prompt().unwrap();
            assert!(
                prompt.contains("1 user-edited target(s). Choose"),
                "{case}: {prompt}"
            );
            h.ctrl.accept_reanalysis_merge();
            assert_eq!(targets(&h), [(55.0, 0.2, 1.0), ADDED], "{case}");
        }
    }
}

/// Undoing the reset brings back the corrections, and what is known of those before.
#[test]
fn an_undone_reset_forgets_nothing() {
    for save in [true, false] {
        let mut h = merged(true, &[]);
        reset(&mut h);
        assert!(h.ctrl.melody_editor.as_mut().unwrap().undo());
        delete_nth_note(&mut h, 0);
        if save {
            h.ctrl.save_current_melody_revision();
        }
        finish_reanalysis_with(&mut h, &[(0.2, 1.0)]);
        let prompt = h.ctrl.review_prompt().unwrap();
        assert!(prompt.contains("leaves out 1 new note"), "{save}: {prompt}");
        h.ctrl.accept_reanalysis_merge();
        assert_eq!(targets(&h), [], "{save}");
    }
}

/// Deleting the only kept note again with `Redo` is not a reset.
#[test]
fn a_redone_deletion_is_not_taken_for_a_reset() {
    let mut h = merged(true, &[]);
    delete_nth_note(&mut h, 0);
    let ed = h.ctrl.melody_editor.as_mut().unwrap();
    assert!(ed.undo() && ed.redo());
    finish_reanalysis_with(&mut h, &[(0.2, 1.0)]);
    let prompt = h.ctrl.review_prompt().unwrap();
    assert!(prompt.contains("leaves out 1 new note"), "{prompt}");
}

// ---- Plan 47: an analysis that cannot be read is not taken for an empty one ----

const NO_RESET: &str = "This melody cannot be reset, as its analysis could not be read. Analyse \
     the track again to get automatic notes.";

/// Damages every saved analysis, and the melody in this row if any, and opens the track
/// again.
fn damage_analyses_and_open(h: TestHarness, melody: Option<i64>) -> TestHarness {
    let id = loaded_id(&h);
    let mut h = reopen(h);
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let sql = "UPDATE analyses SET result_json = 'damaged'";
    assert!(disk.execute(sql, []).unwrap() > 0);
    if let Some(row) = melody {
        damage_first_melody(&disk, row);
    }
    decode_and_open(&mut h, id);
    h
}

/// ANA-04: there is nothing to go back to, so the corrections stay, here and when they are
/// saved.
#[test]
fn a_melody_whose_analysis_cannot_be_read_is_not_reset() {
    let (mut h, _) = damaged_corrections("analyses", "opened afterwards");
    reset(&mut h);
    assert_eq!(targets(&h), [ADDED]);
    assert!(!h.ctrl.melody_unsaved());
    assert_eq!(h.ctrl.reset_unavailable_reason(), Some(NO_RESET));
    h.ctrl.save_current_melody_revision();
    finish_reanalysis(&mut h);
    let prompt = h.ctrl.review_prompt().unwrap_or_default();
    assert!(prompt.contains("1 user-edited target(s)"), "{prompt}");

    // The new analysis can be gone back to.
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [REANALYSED, ADDED]);
    assert_eq!(h.ctrl.reset_unavailable_reason(), None);
    reset(&mut h);
    assert_eq!(targets(&h), [REANALYSED]);
}

/// With every note deleted, the melody is as empty as an analysis that found nothing.
#[test]
fn a_melody_emptied_without_its_analysis_is_asked_about() {
    for save in [true, false] {
        let (mut h, _) = damaged_corrections("analyses", "opened afterwards");
        delete_nth_note(&mut h, 0);
        if save {
            h.ctrl.save_current_melody_revision();
        }
        finish_reanalysis(&mut h);
        let prompt = h.ctrl.review_prompt().unwrap_or_default();
        assert!(
            prompt.contains("may have deleted notes"),
            "{save}: {prompt}"
        );
        assert_eq!(targets(&h), [], "{save}");
    }
}

/// HIS-01: the melody that an attempt was sung to is not what the analysis found.
#[test]
fn a_reopened_melody_saved_without_its_analysis_is_still_corrected() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    insert_note(&mut h);
    h.ctrl.save_current_melody_revision();
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    push_sung_frames(&h, 2, 1.0, 0.2, 2.6);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    let sung = targets(&h);
    let mut h = damage_analyses_and_open(h, Some(1));
    let attempt = h.ctrl.track_attempts[0].id.clone();
    h.ctrl.reopen_attempt(&attempt);
    assert_eq!(targets(&h), sung);
    h.ctrl.save_current_melody_revision();
    finish_reanalysis(&mut h);
    let prompt = h.ctrl.review_prompt().unwrap_or_default();
    assert!(prompt.contains("1 user-edited target(s)"), "{prompt}");
    assert_eq!(targets(&h), sung);
    assert_eq!(h.ctrl.reset_unavailable_reason(), Some(NO_RESET));
}

/// An uncorrected melody is just what its analysis found, so nothing is missing.
#[test]
fn an_uncorrected_melody_stands_in_for_its_analysis() {
    let opened = || {
        let mut h = TestHarness::new();
        open_practice_track(&mut h);
        damage_analyses_and_open(h, None)
    };
    let mut h = opened();
    let found = targets(&h);
    assert_eq!(h.ctrl.reset_unavailable_reason(), None);
    delete_nth_note(&mut h, 0);
    reset(&mut h);
    assert_eq!(targets(&h), found);

    let mut h = opened();
    h.ctrl.save_current_melody_revision();
    finish_reanalysis(&mut h);
    assert_eq!(asked_about(&h), None);
    assert_eq!(targets(&h), [REANALYSED]);
}

/// Only what could not be read stops a reset, not damage done later or finding nothing.
#[test]
fn a_known_analysis_can_be_gone_back_to() {
    let (mut h, _) = damaged_corrections("analyses", "open");
    assert_eq!(h.ctrl.reset_unavailable_reason(), None);
    reset(&mut h);
    assert_eq!(targets(&h).len(), 1);
    assert_ne!(targets(&h), [ADDED]);

    let mut h = kept_note(false);
    let id = loaded_id(&h);
    h = reopen(h);
    decode_and_open(&mut h, id);
    assert_eq!(h.ctrl.reset_unavailable_reason(), None);
    reset(&mut h);
    assert_eq!(targets(&h), []);
}

/// There is no melody to say it of.
#[test]
fn a_track_without_a_melody_has_nothing_to_reset() {
    let h = TestHarness::new();
    assert_eq!(h.ctrl.reset_unavailable_reason(), None);
}

/// An attempt may have been sung to what an earlier analysis found, which does not tell what
/// the one in use did.
#[test]
fn an_earlier_melody_does_not_stand_in_for_a_later_analysis() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    let sung = targets(&h);
    h.ctrl.play();
    push_playing_telemetry(&h, 2, 1.0);
    push_sung_frames(&h, 2, 1.0, 0.2, 2.6);
    h.ctrl.poll_background_events();
    h.ctrl.pause();
    // The one in use was merged with a correction, so nothing else tells what it found.
    insert_note(&mut h);
    finish_reanalysis_with(&mut h, &[(0.6, 1.6)]);
    h.ctrl.accept_reanalysis_merge();
    let mut h = damage_analyses_and_open(h, None);
    assert_eq!(h.ctrl.reset_unavailable_reason(), Some(NO_RESET));
    let attempt = h.ctrl.track_attempts[0].id.clone();
    h.ctrl.reopen_attempt(&attempt);
    assert_eq!(targets(&h), sung);
    assert_eq!(h.ctrl.reset_unavailable_reason(), Some(NO_RESET));
    h.ctrl.save_current_melody_revision();
    assert!(stored_revision(&h, &loaded_id(&h)).user_modified);
}

// ---- Plan 48: what a damaged analysis found is also in the first melody saved with it ----

const DAMAGE_ANALYSES: &str = "UPDATE analyses SET result_json = 'damaged'";

/// ANA-04: the note deleted from the damaged analysis is known, so it stays deleted.
#[test]
fn deletions_from_a_damaged_analysis_are_still_known() {
    for when in WHEN {
        let mut h = TestHarness::new();
        open_practice_track_with_note(&mut h, 0.2, 1.8);
        insert_note(&mut h);
        delete_nth_note(&mut h, 0);
        h.ctrl.save_current_melody_revision();
        let id = loaded_id(&h);
        let mut h = match when {
            "opened afterwards" => damage_analyses_and_open(h, None),
            "not open" => reopen(h),
            _ => h,
        };
        let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
        disk.execute(DAMAGE_ANALYSES, []).unwrap();

        finish_reanalysis_of(&mut h, &id, &[(0.5, 1.5)]);
        assert_eq!(
            h.ctrl.review_prompt().unwrap(),
            "\"speed_a3\" has 1 user-edited target(s). Merging leaves out 1 new note where you \
             removed some. Choose how to apply the new automatic analysis:",
            "{when}"
        );
        // How good the damaged analysis was is still not known.
        assert_eq!(track_status(&h, &id), TrackAnalysisStatus::NeedsReview);
        h.ctrl.accept_reanalysis_merge();
        if when == "not open" {
            decode_and_open(&mut h, id);
        }
        assert_eq!(targets(&h), [ADDED], "{when}");
    }
}

/// So are deletions from before the analysis in use.
#[test]
fn deletions_before_a_damaged_analysis_are_still_known() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    delete_nth_note(&mut h, 0);
    h.ctrl.save_current_melody_revision();
    finish_reanalysis_with(&mut h, &[]);
    h.ctrl.accept_reanalysis_merge();
    let disk = rusqlite::Connection::open(h._tmp.path().join("test.sqlite")).unwrap();
    let sql = "UPDATE analyses SET result_json = 'damaged' WHERE rowid = 1";
    assert_eq!(disk.execute(sql, []).unwrap(), 1);
    finish_reanalysis(&mut h);
    let prompt = h.ctrl.review_prompt().unwrap();
    assert!(
        prompt.contains("has deleted notes. Merging leaves out 1 new note"),
        "{prompt}"
    );
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), []);
}

/// The notes can be gone back to, for the saved melody and for that of an attempt.
#[test]
fn a_melody_can_be_reset_to_a_damaged_analysis() {
    for reopened in [false, true] {
        let mut h = TestHarness::new();
        open_practice_track(&mut h);
        let found = targets(&h);
        insert_note(&mut h);
        h.ctrl.save_current_melody_revision();
        h.ctrl.play();
        push_playing_telemetry(&h, 2, 1.0);
        push_sung_frames(&h, 2, 1.0, 0.2, 2.6);
        h.ctrl.poll_background_events();
        h.ctrl.pause();
        let mut h = damage_analyses_and_open(h, None);
        let error = h.ctrl.last_error.clone().unwrap();
        assert!(error.contains("Failed to read stored analysis"), "{error}");
        if reopened {
            let attempt = h.ctrl.track_attempts[0].id.clone();
            h.ctrl.reopen_attempt(&attempt);
        }
        assert_eq!(targets(&h).len(), 2, "{reopened}");
        assert_eq!(h.ctrl.reset_unavailable_reason(), None, "{reopened}");
        reset(&mut h);
        assert_eq!(targets(&h), found, "{reopened}");
        h.ctrl.save_current_melody_revision();
        finish_reanalysis(&mut h);
        assert_eq!(h.ctrl.review_prompt(), None, "{reopened}");
    }
}

/// After a merge that kept a correction, the first melody is no help. One that was reset and
/// saved later is, while it is in use.
#[test]
fn a_reset_melody_stands_in_for_a_damaged_analysis() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    insert_note(&mut h);
    finish_reanalysis(&mut h);
    h.ctrl.accept_reanalysis_merge();
    assert_eq!(targets(&h), [REANALYSED, ADDED]);
    reset(&mut h);
    h.ctrl.save_current_melody_revision();
    let mut h = damage_analyses_and_open(h, None);
    assert_eq!(h.ctrl.reset_unavailable_reason(), None);
    delete_nth_note(&mut h, 0);
    reset(&mut h);
    assert_eq!(targets(&h), [REANALYSED]);
}

// ---- Plan 49: a loop ends with the song ----

/// Imports a song of 20 s and opens it.
fn open_song_of_20_sec() -> TestHarness {
    let mut h = TestHarness::new();
    let wav = h.make_wav("song.wav", 220.0, 20.0);
    h.ctrl.handle_import_paths(std::slice::from_ref(&wav));
    let import = h.worker.take_import_requests().remove(0);
    h.worker.push_event(WorkerEvent::ImportCompleted {
        request_id: import.request_id,
        batch: scan_and_probe_paths(&import.paths, &AtomicBool::new(false)),
    });
    h.ctrl.poll_background_events();
    let id = h.ctrl.track_items[0].track.id.clone();
    decode_and_open(&mut h, id);
    h
}

/// The loop last sent to the audio engine, which is also the one shown. If the song was
/// moved too, it was to the start of the loop.
fn loop_sent(h: &TestHarness) -> (f64, f64) {
    let mut sent = None;
    let mut moved_to = None;
    for command in h.audio.take_commands() {
        match command {
            AudioCommand::SetLoopRegion(region) => sent = region,
            AudioCommand::SeekSeconds(sec) => moved_to = Some(sec),
            _ => {}
        }
    }
    assert_eq!(sent, h.ctrl.active_loop);
    let sent = sent.unwrap();
    assert_eq!(sent.sample_rate_hz, 44_100);
    assert_eq!(moved_to.unwrap_or(sent.start_sec()), sent.start_sec());
    (sent.start_sec(), sent.end_sec())
}

#[test]
fn the_loop_button_never_loops_past_the_end_of_the_song() {
    for (playhead, expected) in [
        (0.0, (0.0, 8.0)),
        (11.0, (11.0, 19.0)),
        (15.0, (15.0, 20.0)),
        (19.0, (19.0, 20.0)),
        // Too little is left to practise, or nothing: the last 8 s.
        (19.5, (12.0, 20.0)),
        (20.0, (12.0, 20.0)),
    ] {
        let mut h = open_song_of_20_sec();
        let mut tel = h.base_telemetry();
        tel.position_sec = playhead;
        tel.duration_sec = 20.0;
        h.audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
        h.ctrl.poll_background_events();
        h.ctrl.toggle_loop();
        assert_eq!(loop_sent(&h), expected, "from {playhead} s");
    }
}

#[test]
fn a_song_too_short_for_the_usual_loop_is_looped_as_a_whole() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    set_playhead(&mut h, 3.0);
    h.ctrl.toggle_loop();
    assert_eq!(loop_sent(&h), (0.0, 3.0));
}

#[test]
fn retrying_the_last_note_loops_to_the_end_of_the_song() {
    let mut h = open_song_of_20_sec();
    h.ctrl.retry_passage(18.25, 21.75);
    assert_eq!(loop_sent(&h), (18.25, 20.0));
}

/// Earlier versions could save a loop that runs past the end of the song.
#[test]
fn a_saved_loop_past_the_end_of_the_song_is_put_right() {
    let mut h = open_song_of_20_sec();
    h.ctrl.toggle_loop();
    h.ctrl.save_current_preset();
    let mut preset = h.ctrl.saved_presets[0].clone();
    for (start, end, expected) in [
        (18, 21, (18.0, 20.0)),
        (20, 21, (12.0, 20.0)),
        (18, 20, (18.0, 20.0)),
    ] {
        preset.loop_start_frame = Some(start * 44_100);
        preset.loop_end_frame = Some(end * 44_100);
        h.ctrl.apply_preset(&preset);
        assert_eq!(loop_sent(&h), expected, "{start} to {end} s");
        preset.loop_enabled = !preset.loop_enabled;
        h.ctrl.apply_preset(&preset);
        let enabled = h.ctrl.active_loop.unwrap().enabled;
        assert_eq!(enabled, preset.loop_enabled, "{start} to {end} s");
    }
}

#[test]
fn a_short_loop_that_ends_with_the_song_stays_as_it_was_dragged() {
    let mut h = open_song_of_20_sec();
    let dragged = LoopRegion::from_seconds(19.5, 20.0, 44_100, true);
    h.ctrl.set_loop_region(Some(dragged));
    assert_eq!(loop_sent(&h), (19.5, 20.0));
}

#[test]
fn an_attempt_sung_in_a_loop_past_the_end_of_the_song_reopens_inside_it() {
    let mut h = TestHarness::new();
    open_practice_track(&mut h);
    h.ctrl.play();
    sing_loop_pass(&mut h, 2, 1.0, 2.6);
    let mut attempt = h.ctrl.track_attempts[0].clone();
    attempt.id = "past the end".into();
    attempt.phrase_start_sec = Some(2.5);
    attempt.phrase_end_sec = Some(3.5);
    let disk = LibraryDb::open(&h._tmp.path().join("test.sqlite")).unwrap();
    disk.save_attempt(&attempt).unwrap();
    h.audio.take_commands();
    h.ctrl.reopen_attempt(&attempt.id);
    assert_eq!(loop_sent(&h), (0.0, 3.0));
}

// ---- Plan 51: a song is scored to its end ----

/// The worker says that a song stopped once its last singing has arrived.
#[test]
fn a_song_sung_to_its_end_is_added_to_the_history() {
    let mut h = TestHarness::new();
    open_practice_track_with_note(&mut h, 0.2, 3.0);
    push_playing_telemetry(&h, 5, 1.0);
    h.ctrl.poll_background_events();
    push_sung_frames(&h, 5, 1.0, 0.0, 3.0);
    let mut stopped = h.base_telemetry();
    stopped.playing = false;
    stopped.position_sec = 3.008;
    h.audio.push_event(AudioEvent::Telemetry(Box::new(stopped)));
    h.ctrl.poll_background_events();

    assert_eq!(h.ctrl.track_attempts.len(), 1);
    let summary = &h.ctrl.track_attempts[0].summary;
    assert!(summary.coverage.unwrap() > 0.99, "{summary:?}");
}
