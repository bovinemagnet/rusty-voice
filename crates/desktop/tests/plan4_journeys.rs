//! Plan 4 end-to-end journeys, guided range exercise gating, pure piano-roll
//! geometry, WCAG contrast measurement, keyboard/AccessKit accessibility,
//! comparable history reopen/delete, and packaged-app smoke checks.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use egui::{Event, RawInput, Rect, pos2};
use rusty_voice_analysis::{AnalysisInputMode, AnalysisQualityState, AnalysisResult};
use rusty_voice_audio::{AudioCommand, AudioEvent, LivePitchPoint, MicStatus};
use rusty_voice_desktop::piano_roll::{
    PianoRollViewState, TracePoint, decimate_and_split_trace, high_contrast_palette_pairs,
    update_vertical_scale_for_rest, visible_and_remaining_note_segment, visible_time_window,
    wcag_contrast_ratio,
};
use rusty_voice_desktop::{
    ActiveTab, AppController, DeterministicClock, FakeAudioHandle, FakeAudioPort, FakeWorkerHandle,
    FakeWorkerPort, RustyVoiceApp, WorkerEvent,
};
use rusty_voice_fixtures::{synth_vocal_tone, write_wav_pcm16};
use rusty_voice_library::{
    CURRENT_SCHEMA_VERSION, LibraryDb, StemCache, compute_file_sha256, decode_audio_file,
    scan_and_probe_paths,
};
use rusty_voice_pitch::PitchEstimate;
use rusty_voice_scoring::{
    ConfidenceClass, NoteEvent, VocalRange, compute_range_summary, midi_to_hz,
};
use rusty_voice_transport::{LoopRegion, PracticeMode};
use tempfile::TempDir;

fn make_app(tmp: &TempDir) -> (AppController, FakeAudioHandle, FakeWorkerHandle) {
    let db = LibraryDb::open(&tmp.path().join("plan4.sqlite")).unwrap();
    let cache = StemCache::open(tmp.path().join("stems"), 64 * 1024 * 1024).unwrap();
    let (ap, ah) = FakeAudioPort::new_pair();
    let (wp, wh) = FakeWorkerPort::new_pair();
    let ctrl = AppController::new_with_ports(
        db,
        cache,
        Box::new(ap),
        Box::new(wp),
        Box::new(DeterministicClock::new()),
    );
    (ctrl, ah, wh)
}

fn make_wav(tmp: &TempDir, name: &str, dur_sec: f64) -> PathBuf {
    let sr = 44_100_u32;
    let mono = synth_vocal_tone(220.0, dur_sec, sr, 0.4, 0.0);
    let mut stereo = Vec::with_capacity(mono.len() * 2);
    for &s in &mono {
        stereo.push(s);
        stereo.push(s);
    }
    let path = tmp.path().join(name);
    write_wav_pcm16(&path, sr, 2, &stereo).unwrap();
    path
}

fn analysis_with_notes(notes: Vec<NoteEvent>, dur_sec: f64) -> AnalysisResult {
    let range_summary = compute_range_summary(&notes);
    AnalysisResult {
        sample_rate_hz: 44_100,
        duration_sec: dur_sec,
        input_mode: AnalysisInputMode::IsolatedVocal,
        algorithm_version: "melody-v1".into(),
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
fn first_session_journey_import_range_sing_missed_note_reference_retry_and_saved_loop() {
    let tmp = TempDir::new().unwrap();
    let (mut ctrl, audio, worker) = make_app(&tmp);
    let wav = make_wav(&tmp, "guide_journey.wav", 9.0);
    let hash_before = compute_file_sha256(&wav).unwrap();

    // 1. Skip profiling initially -> track imports & is browsable without fit rankings.
    let batch = scan_and_probe_paths(std::slice::from_ref(&wav), &AtomicBool::new(false));
    ctrl.commit_import_batch(batch);
    ctrl.poll_background_events();
    let req = worker.take_analysis_requests().pop().unwrap();

    // 8s total reliable notes: A3 (57) + D4 (62) -> for range A2..C4 (45..60), -2 shift hits 100%!
    let notes = vec![
        NoteEvent::new(1, 0.5, 4.5, 44_100, 57.0, ConfidenceClass::Reliable, 0.95),
        NoteEvent::new(2, 4.8, 8.8, 44_100, 62.0, ConfidenceClass::Reliable, 0.95),
    ];
    worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: req.job_id,
        track_id: req.track_id.clone(),
        result: Box::new(analysis_with_notes(notes, 9.0)),
        stem_cache_path: None,
    });
    ctrl.poll_background_events();
    assert!(ctrl.track_items[0].fit_summary.is_none());

    // 2. Set comfortable range A2..C4 -> original fit 50%, suggested -2 st fit 100%!
    ctrl.manual_low_text = "A2".into();
    ctrl.manual_high_text = "C4".into();
    ctrl.save_manual_range();
    let fit = ctrl.track_items[0]
        .fit_summary
        .as_ref()
        .expect("fit calculated");
    assert!(fit.withheld_reason.is_none());
    assert!((fit.original.fit_ratio - 0.50).abs() < 1e-6);
    assert_eq!(fit.suggested.as_ref().unwrap().semitone_shift, -2);
    assert!((fit.suggested.as_ref().unwrap().fit_ratio - 1.0).abs() < 1e-6);

    // 3. Open track in suggested key (-2 st) and sing note 1 accurately, miss note 2 flat!
    let tid = req.track_id;
    ctrl.open_track_for_practice_with_shift(&tid, None, Some(-2));
    let dec = worker.take_decode_requests().pop().unwrap();
    worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: dec.request_id,
        track_id: tid.clone(),
        decoded: Box::new(decode_audio_file(&dec.source_path).unwrap()),
        seek_sec: None,
    });
    ctrl.poll_background_events();
    assert_eq!(ctrl.active_tab, ActiveTab::Practice);
    assert_eq!(ctrl.telemetry.semitone_shift, -2);

    let mut tel = ctrl.telemetry.clone();
    tel.playing = true;
    tel.generation_id = 10;
    tel.duration_sec = 9.0;
    tel.mode = PracticeMode::SingAlong;
    tel.mic_status = MicStatus::Active {
        device_name: "USB Mic".into(),
        channel: 0,
        sample_rate_hz: 48_000,
    };
    audio.push_event(AudioEvent::Telemetry(Box::new(tel)));

    // Note 1 shifted -2 = G3 (55.0) sung in tune; Note 2 shifted -2 = C4 (60.0) sung 120 cents flat.
    for i in 0..380 {
        audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 10,
            song_sec: 0.6 + i as f64 * 0.01,
            duration_sec: 0.01,
            song_duration_sec: 0.01,
            estimate: PitchEstimate {
                freq_hz: Some(midi_to_hz(55.0)),
                midi: Some(55.0),
                confidence: 0.95,
                rms: 0.2,
                peak: 0.3,
                clipped: false,
            },
            scorable: true,
        }));
    }
    for i in 0..380 {
        audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 10,
            song_sec: 4.9 + i as f64 * 0.01,
            duration_sec: 0.01,
            song_duration_sec: 0.01,
            estimate: PitchEstimate {
                freq_hz: Some(midi_to_hz(58.8)),
                midi: Some(58.8),
                confidence: 0.95,
                rms: 0.2,
                peak: 0.3,
                clipped: false,
            },
            scorable: true,
        }));
    }
    ctrl.poll_background_events();
    ctrl.pause();

    // 4. Inspect missed note, hear its reference tone, retry passage, save & reopen loop preset!
    let summary = ctrl.last_score_summary.as_ref().expect("summary produced");
    assert_eq!(summary.missed_notes.len(), 1);
    let missed = summary.missed_notes[0].clone();
    let _ = audio.take_commands();
    ctrl.trigger_reference_tone(missed.target_midi, 0.75);
    ctrl.retry_passage(missed.start_sec - 1.0, missed.end_sec + 0.5);
    ctrl.loop_preset_name = "High Chorus".into();
    ctrl.save_current_preset();

    let cmds = audio.take_commands();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, AudioCommand::TriggerReferenceTone { .. }))
    );
    assert!(
        cmds.iter()
            .any(|c| matches!(c, AudioCommand::SetLoopRegion(Some(_))))
    );
    assert!(
        cmds.iter()
            .any(|c| matches!(c, AudioCommand::RestartPhrase))
    );
    assert_eq!(ctrl.saved_presets.len(), 1);

    // Clear loop and reopen saved preset -> restores loop region, key shift, and seeks to start.
    let saved = ctrl.saved_presets[0].clone();
    ctrl.set_loop_region(None);
    ctrl.apply_preset(&saved);
    assert!(ctrl.active_loop.is_some());
    assert_eq!(ctrl.telemetry.semitone_shift, -2);

    // Original audio file stayed strictly read-only.
    assert_eq!(compute_file_sha256(&wav).unwrap(), hash_before);
}

#[test]
fn guided_range_exercise_gates_reference_tones_denied_mic_outliers_and_requires_confirmation() {
    let tmp = TempDir::new().unwrap();
    let (mut ctrl, audio, _worker) = make_app(&tmp);
    ctrl.set_active_tab(ActiveTab::Profile);
    ctrl.range_exercise_start_text = "A3".into();
    ctrl.start_range_exercise();

    // 1. While reference tone is active, feeding exact A3 (220 Hz) MUST NOT accumulate hold time!
    let mut tel = ctrl.telemetry.clone();
    tel.mic_status = MicStatus::Active {
        device_name: "USB".into(),
        channel: 0,
        sample_rate_hz: 48_000,
    };
    tel.reference_tone_active = true;
    audio.push_event(AudioEvent::Telemetry(Box::new(tel.clone())));
    for _ in 0..150 {
        audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 1,
            song_sec: 0.0,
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
            scorable: false,
        }));
    }
    ctrl.poll_background_events();
    assert_eq!(
        ctrl.range_exercise.as_ref().unwrap().current_hold_sec,
        0.0,
        "reference tone playback must never advance or confirm singer range exercise"
    );

    // 2. While microphone is denied, frames cannot advance range exercise.
    tel.reference_tone_active = false;
    tel.mic_status = MicStatus::Denied {
        reason: "denied".into(),
    };
    audio.push_event(AudioEvent::Telemetry(Box::new(tel.clone())));
    for _ in 0..120 {
        audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 1,
            song_sec: 0.0,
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
            scorable: false,
        }));
    }
    ctrl.poll_background_events();
    assert_eq!(ctrl.range_exercise.as_ref().unwrap().current_hold_sec, 0.0);

    // 3. Active mic + no reference tone: single 0.3s outlier does NOT confirm; two 1.0s holds DO suggest!
    tel.mic_status = MicStatus::Active {
        device_name: "USB".into(),
        channel: 0,
        sample_rate_hz: 48_000,
    };
    audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
    for _ in 0..30 {
        audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
            generation_id: 1,
            song_sec: 0.0,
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
            scorable: false,
        }));
    }
    ctrl.poll_background_events();
    assert!(
        ctrl.range_exercise
            .as_ref()
            .unwrap()
            .suggested_range
            .is_none()
    );

    // Two stable 1.0s holds separated by a brief release gap -> suggests A3,
    // but profile comfortable_range MUST remain None until explicit confirmation!
    for attempt in 0..2 {
        if attempt == 1 {
            audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
                generation_id: 1,
                song_sec: 0.0,
                duration_sec: 0.1,
                song_duration_sec: 0.1,
                estimate: PitchEstimate {
                    freq_hz: None,
                    midi: None,
                    confidence: 0.0,
                    rms: 0.0,
                    peak: 0.0,
                    clipped: false,
                },
                scorable: false,
            }));
        }
        for _ in 0..105 {
            audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
                generation_id: 1,
                song_sec: 0.0,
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
                scorable: false,
            }));
        }
    }
    ctrl.poll_background_events();
    assert_eq!(
        ctrl.range_exercise.as_ref().unwrap().suggested_range,
        Some(VocalRange {
            low_midi: 57.0,
            high_midi: 57.0
        })
    );
    assert!(
        ctrl.active_profile().unwrap().comfortable_range.is_none(),
        "comfortable range must not update silently without explicit confirmation"
    );

    // Explicit user confirmation persists the suggested range and stops exercise.
    ctrl.confirm_suggested_range();
    assert_eq!(
        ctrl.active_profile().unwrap().comfortable_range,
        Some(VocalRange {
            low_midi: 57.0,
            high_midi: 57.0
        })
    );
    assert!(!ctrl.range_exercise.as_ref().unwrap().active);
}

#[test]
fn piano_roll_geometry_viewport_remaining_segment_trace_gaps_rest_reframing_and_wcag_contrast() {
    // 1. 10s viewport with playhead at 30% (3s history, 7s upcoming).
    let (s, e) = visible_time_window(10.0, 10.0, false);
    assert!((s - 7.0).abs() < 1e-9);
    assert!((e - 17.0).abs() < 1e-9);

    // 2. Reduced-motion stationary 10s pages.
    let (p0_s, p0_e) = visible_time_window(9.9, 10.0, true);
    assert_eq!((p0_s, p0_e), (0.0, 10.0));
    let (p1_s, p1_e) = visible_time_window(10.1, 10.0, true);
    assert_eq!((p1_s, p1_e), (10.0, 20.0));

    // 3. Remaining sustained segment after seeking into middle of a sustained note.
    let note = NoteEvent::new(1, 2.0, 6.0, 48_000, 60.0, ConfidenceClass::Reliable, 0.95);
    let seg = visible_and_remaining_note_segment(&note, 3.5, 0.5, 10.5).unwrap();
    assert_eq!(seg.visible, (2.0, 6.0));
    assert_eq!(seg.remaining, Some((3.5, 6.0)));

    // 4. Trace splits cleanly at silence & time gaps and decimates dense histories.
    let mut trace = Vec::new();
    for i in 0..50 {
        trace.push(TracePoint {
            song_sec: 1.0 + i as f64 * 0.01,
            freq_hz: Some(220.0),
            midi: Some(57.0),
            clipped: false,
        });
    }
    trace.push(TracePoint {
        song_sec: 1.55,
        freq_hz: None,
        midi: None,
        clipped: false,
    });
    for i in 0..50 {
        trace.push(TracePoint {
            song_sec: 1.80 + i as f64 * 0.01,
            freq_hz: Some(261.63),
            midi: Some(60.0),
            clipped: false,
        });
    }
    let segs = decimate_and_split_trace(&trace, 0.0, 10.0, 0.09, 2_500);
    assert_eq!(
        segs.len(),
        2,
        "trace must break into two segments across silence gap"
    );

    // 5. Stable vertical pitch scale during active phrase; reframes during rest unless locked.
    let mut state = PianoRollViewState::default();
    let initial_low = state.view_low_midi;
    let high_phrase = vec![NoteEvent::new(
        1,
        5.0,
        7.0,
        48_000,
        74.0,
        ConfidenceClass::Reliable,
        0.95,
    )];
    // Inside active note (t=6.0) -> vertical scale MUST remain unchanged!
    update_vertical_scale_for_rest(&mut state, &high_phrase, 6.0, 0);
    assert_eq!(state.view_low_midi, initial_low);

    // During rest before phrase (t=2.0) -> auto-reframes smoothly toward upcoming phrase.
    update_vertical_scale_for_rest(&mut state, &high_phrase, 2.0, 0);
    assert!(state.view_low_midi > initial_low);

    // When vertical_locked is true -> rest reframing is disabled!
    state.vertical_locked = true;
    let locked_low = state.view_low_midi;
    update_vertical_scale_for_rest(&mut state, &high_phrase, 2.0, 0);
    assert_eq!(state.view_low_midi, locked_low);

    // 6. Measured WCAG 2.1 contrast ratios on high-contrast palette (AAA >= 7:1 text, AA >= 4.5:1 UI).
    for (name, fg, bg) in high_contrast_palette_pairs() {
        let ratio = wcag_contrast_ratio(fg, bg);
        let min_required = if name.starts_with("text_") { 7.0 } else { 4.5 };
        assert!(
            ratio >= min_required,
            "high-contrast pair '{name}' contrast ratio {ratio:.2}:1 below required {min_required}:1"
        );
    }
}

#[test]
fn accessible_note_list_persists_reduced_motion_and_reopens_or_deletes_comparable_history() {
    let tmp = TempDir::new().unwrap();
    let wav = make_wav(&tmp, "a11y_hist.wav", 4.0);

    let (tid, att1_id) = {
        let (mut ctrl, audio, worker) = make_app(&tmp);
        ctrl.piano_roll.reduced_motion = true;
        ctrl.piano_roll.high_contrast = true;
        ctrl.piano_roll.label_scale = 1.3;
        ctrl.save_ui_preferences();

        let batch = scan_and_probe_paths(std::slice::from_ref(&wav), &AtomicBool::new(false));
        ctrl.commit_import_batch(batch);
        let tid = ctrl.track_items[0].track.id.clone();

        let notes = vec![
            NoteEvent::new(1, 0.2, 2.0, 44_100, 57.0, ConfidenceClass::Reliable, 0.95),
            NoteEvent::new(2, 2.2, 3.5, 44_100, 60.0, ConfidenceClass::Ambiguous, 0.45),
        ];
        ctrl.db
            .save_analysis(&tid, &analysis_with_notes(notes, 4.0), None)
            .unwrap();

        ctrl.open_track_for_practice(&tid, None);
        let dec = worker.take_decode_requests().pop().unwrap();
        worker.push_event(WorkerEvent::DecodeCompleted {
            request_id: dec.request_id,
            track_id: tid.clone(),
            decoded: Box::new(decode_audio_file(&dec.source_path).unwrap()),
            seek_sec: None,
        });
        ctrl.poll_background_events();

        // Save two attempts on phrase [0.0..2.2] and one on full song (non-comparable!).
        ctrl.set_loop_region(Some(LoopRegion::from_seconds(0.0, 2.2, 44_100, true)));
        let mut tel = ctrl.telemetry.clone();
        tel.playing = true;
        tel.generation_id = 3;
        tel.duration_sec = 4.0;
        tel.mic_status = MicStatus::Active {
            device_name: "Mic".into(),
            channel: 0,
            sample_rate_hz: 48_000,
        };
        audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
        for i in 0..160 {
            audio.push_event(AudioEvent::PitchFrame(LivePitchPoint {
                generation_id: 3,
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
        ctrl.poll_background_events();
        ctrl.pause();
        assert_eq!(ctrl.comparable_attempts().len(), 1);
        let a1 = ctrl.comparable_attempts()[0].id.clone();

        // Render Practice UI via headless egui & verify AccessKit announces uncertain note + Reopen/Delete!
        let mut app = RustyVoiceApp::from_controller(ctrl);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 800.0))),
                events: Vec::<Event>::new(),
                ..Default::default()
            },
            |ui| app.render_ui(ui),
        );
        out.textures_delta.clear();
        let labels: Vec<String> = out
            .platform_output
            .accesskit_update
            .expect("AccessKit tree")
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().map(str::to_string))
            .collect();
        assert!(
            labels
                .iter()
                .any(|l| l.contains("Note #2") && l.contains("(uncertain)")),
            "accessible note list must announce uncertain notes, got {labels:?}"
        );
        assert!(labels.iter().any(|l| l == "Reopen"));
        assert!(labels.iter().any(|l| l == "Delete"));

        // Verify diagnostics export redacts paths.
        app.ctrl.export_redacted_diagnostics();
        let diag = app.ctrl.last_diagnostic_preview.as_ref().unwrap();
        assert!(!diag.contains("a11y_hist.wav"));
        assert!(diag.contains("<redacted:"));

        (tid, a1)
    };

    // Restart controller from same temp DB -> reduced_motion, high_contrast, label_scale survive!
    let (mut restarted, _audio, worker) = make_app(&tmp);
    assert!(restarted.piano_roll.reduced_motion);
    assert!(restarted.piano_roll.high_contrast);
    assert!((restarted.piano_roll.label_scale - 1.3).abs() < 1e-6);

    // Reopen track, reopen saved attempt, and delete it cleanly.
    restarted.open_track_for_practice(&tid, None);
    let dec = worker.take_decode_requests().pop().unwrap();
    worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: dec.request_id,
        track_id: tid,
        decoded: Box::new(decode_audio_file(&dec.source_path).unwrap()),
        seek_sec: None,
    });
    restarted.poll_background_events();
    restarted.reopen_attempt(&att1_id);
    assert!(restarted.active_loop.is_some());
    assert!(restarted.last_score_summary.is_some());

    restarted.delete_attempt(&att1_id);
    assert!(restarted.track_attempts.is_empty());
}

#[test]
fn packaged_app_smoke_check_validates_manifest_permissions_migrations_and_offline_startup() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    let manifest_raw =
        std::fs::read_to_string(repo_root.join("packaging/release-manifest.json")).unwrap();
    assert!(manifest_raw.contains("\"offline_capable\": true"));
    assert!(manifest_raw.contains("NSMicrophoneUsageDescription"));

    let plist = std::fs::read_to_string(repo_root.join("packaging/macos/Info.plist")).unwrap();
    assert!(plist.contains("NSMicrophoneUsageDescription"));
    assert!(plist.contains("<string>rusty-voice</string>"));

    let wxs = std::fs::read_to_string(repo_root.join("packaging/windows/rusty-voice.wxs")).unwrap();
    assert!(wxs.contains("rusty-voice.exe"));

    let desktop =
        std::fs::read_to_string(repo_root.join("packaging/linux/rusty-voice.desktop")).unwrap();
    assert!(desktop.contains("Exec=rusty-voice"));

    // Execute the actual compiled `rusty-voice` binary in offline smoke-check mode against a clean temp dir.
    let tmp = TempDir::new().unwrap();
    let bin_path = env!("CARGO_BIN_EXE_rusty-voice");
    let output = std::process::Command::new(bin_path)
        .arg("--smoke-check-offline")
        .arg(tmp.path())
        .output()
        .expect("failed to execute compiled rusty-voice binary");
    assert!(
        output.status.success(),
        "compiled rusty-voice --smoke-check-offline failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let db = LibraryDb::open(&tmp.path().join("library.sqlite")).unwrap();
    assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    assert_eq!(db.list_profiles().unwrap().len(), 1);
}

/// Octave practice (Plan 11): the rest-time vertical reframe follows the
/// practised target, so an octave-lowered phrase comes into view.
#[test]
fn vertical_reframe_brings_an_octave_lowered_phrase_into_view() {
    let a3_phrase = vec![NoteEvent::new(
        1,
        4.0,
        6.0,
        48_000,
        57.0,
        ConfidenceClass::Reliable,
        0.95,
    )];
    let mut state = PianoRollViewState::default();
    for _ in 0..200 {
        update_vertical_scale_for_rest(&mut state, &a3_phrase, 2.0, -12);
    }
    // A2 (45) is the octave-lowered target.
    assert!(
        state.view_low_midi <= 45.0 && state.view_high_midi >= 45.0,
        "view {}..{}",
        state.view_low_midi,
        state.view_high_midi
    );
    assert!(
        state.view_low_midi < 45.0 - 2.0,
        "keeps a margin below the target"
    );
}
