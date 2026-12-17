//! Headless application controller and semantic egui interaction tests (Plan 1).
//!
//! Runs deterministically with temporary SQLite storage, fake audio/worker ports,
//! and headless `egui::Context` — requiring no microphone, speakers, OS window,
//! network access, or personal files.

use std::sync::atomic::AtomicBool;

use egui::{Event, Key, Modifiers, RawInput, Rect, pos2};
use rusty_voice_analysis::{AnalysisInputMode, AnalysisQualityState, AnalysisResult, SongAnalyzer};
use rusty_voice_audio::{AudioCommand, AudioEvent, AudioTelemetry, LivePitchPoint, MicStatus};
use rusty_voice_desktop::{
    ActiveTab, AppController, DeterministicClock, FakeAudioHandle, FakeAudioPort, FakeWorkerHandle,
    FakeWorkerPort, RustyVoiceApp, WorkerEvent,
};
use rusty_voice_fixtures::{synth_vocal_tone, write_wav_pcm16};
use rusty_voice_library::{
    LibraryDb, StemCache, TrackAnalysisStatus, decode_audio_file, scan_and_probe_paths,
};
use rusty_voice_pitch::PitchEstimate;
use rusty_voice_scoring::{ConfidenceClass, NoteEvent, compute_range_summary, midi_to_hz};
use rusty_voice_transport::PracticeMode;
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
        algorithm_version: "test-v1".into(),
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
