//! Plan 3 worker scheduling, cancellation, non-blocking import/decode,
//! deletion isolation, cache-budget sync, and restartable reanalysis review tests.

use std::sync::atomic::AtomicBool;

use rusty_voice_analysis::{AnalysisInputMode, AnalysisQualityState, AnalysisResult};
use rusty_voice_audio::{AudioEvent, AudioTelemetry, MicStatus};
use rusty_voice_desktop::{
    ActiveTab, AppController, DeterministicClock, FakeAudioHandle, FakeAudioPort, FakeWorkerHandle,
    FakeWorkerPort, WorkerEvent,
};
use rusty_voice_fixtures::{synth_vocal_tone, write_wav_pcm16};
use rusty_voice_library::{
    LibraryDb, StemCache, TrackAnalysisStatus, decode_audio_file, scan_and_probe_paths,
};
use rusty_voice_scoring::{ConfidenceClass, NoteEvent, PitchFrame, compute_range_summary};
use tempfile::TempDir;

fn make_controller(tmp: &TempDir) -> (AppController, FakeAudioHandle, FakeWorkerHandle) {
    let db = LibraryDb::open(&tmp.path().join("plan3.sqlite")).unwrap();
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

fn write_demo_wav(tmp: &TempDir, name: &str, freq_hz: f64) -> std::path::PathBuf {
    let sr = 44_100_u32;
    let mono = synth_vocal_tone(freq_hz, 2.0, sr, 0.4, 0.0);
    let mut stereo = Vec::with_capacity(mono.len() * 2);
    for &s in &mono {
        stereo.push(s);
        stereo.push(s);
    }
    let path = tmp.path().join(name);
    write_wav_pcm16(&path, sr, 2, &stereo).unwrap();
    path
}

fn make_result(midi: f64, sep_ver: &str) -> AnalysisResult {
    let notes = vec![NoteEvent::new(
        1,
        0.2,
        1.8,
        44_100,
        midi,
        ConfidenceClass::Reliable,
        0.95,
    )];
    let range_summary = compute_range_summary(&notes);
    AnalysisResult {
        sample_rate_hz: 44_100,
        duration_sec: 2.0,
        input_mode: AnalysisInputMode::FullMix,
        algorithm_version: "melody-v1".into(),
        separator_version: sep_ver.into(),
        contour: vec![PitchFrame {
            time_sec: 1.0,
            frame_index: 44_100,
            sample_rate_hz: 44_100,
            freq_hz: Some(rusty_voice_scoring::midi_to_hz(midi)),
            midi: Some(midi),
            voicing: 0.95,
            confidence: 0.95,
            clipped: false,
        }],
        frame_ambiguous: vec![false],
        notes,
        range_summary,
        quality_state: AnalysisQualityState::Usable,
        has_aligned_stems: true,
    }
}

#[test]
fn cancelled_job_and_deleted_track_reject_late_worker_completions() {
    let tmp = TempDir::new().unwrap();
    let (mut ctrl, _audio, worker) = make_controller(&tmp);
    let wav1 = write_demo_wav(&tmp, "song1.wav", 220.0);
    let wav2 = write_demo_wav(&tmp, "song2.wav", 261.63);

    let batch = scan_and_probe_paths(&[wav1, wav2], &AtomicBool::new(false));
    ctrl.commit_import_batch(batch);
    ctrl.poll_background_events();

    // Single-worker concurrency: only 1 job should be dispatched at a time.
    let reqs = worker.take_analysis_requests();
    assert_eq!(reqs.len(), 1);
    let first_req = &reqs[0];

    // Cancel first job; verify cancel_flag is set and late completion is rejected!
    ctrl.cancel_job(&first_req.track_id);
    assert!(
        first_req
            .cancel_flag
            .load(std::sync::atomic::Ordering::Acquire)
    );

    worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: first_req.job_id,
        track_id: first_req.track_id.clone(),
        result: Box::new(make_result(57.0, "sep-v1")),
        stem_cache_path: None,
    });
    ctrl.poll_background_events();

    // Track 1 must stay Unanalysed (late completion ignored!), while Track 2 is now dispatched.
    assert_eq!(
        ctrl.db
            .get_track(&first_req.track_id)
            .unwrap()
            .unwrap()
            .analysis_status,
        TrackAnalysisStatus::Unanalysed
    );
    let second_reqs = worker.take_analysis_requests();
    assert_eq!(second_reqs.len(), 1);
    let second_req = &second_reqs[0];

    // Delete Track 2 while its analysis is running -> late completion MUST NOT resurrect it!
    ctrl.delete_track_data(&second_req.track_id);
    assert!(
        second_req
            .cancel_flag
            .load(std::sync::atomic::Ordering::Acquire)
    );
    worker.push_event(WorkerEvent::AnalysisCompleted {
        job_id: second_req.job_id,
        track_id: second_req.track_id.clone(),
        result: Box::new(make_result(60.0, "sep-v1")),
        stem_cache_path: None,
    });
    ctrl.poll_background_events();
    assert!(ctrl.db.get_track(&second_req.track_id).unwrap().is_none());
}

#[test]
fn slow_import_and_track_switch_during_decode_stay_responsive_and_ignore_stale_decode() {
    let tmp = TempDir::new().unwrap();
    let (mut ctrl, audio, worker) = make_controller(&tmp);
    let wav_a = write_demo_wav(&tmp, "track_a.wav", 220.0);
    let wav_b = write_demo_wav(&tmp, "track_b.wav", 293.66);

    // Trigger async import: while in progress, audio telemetry and tab switches still progress!
    ctrl.handle_import_paths(&[wav_a.clone(), wav_b.clone()]);
    assert!(ctrl.import_in_progress);
    let import_req = worker.take_import_requests().pop().unwrap();

    let mut tel = AudioTelemetry {
        playing: false,
        position_sec: 1.25,
        duration_sec: 10.0,
        generation_id: 2,
        count_in_active: false,
        reference_tone_active: false,
        take_playing: false,
        semitone_shift: 0,
        playback_speed: 1.0,
        mode: rusty_voice_transport::PracticeMode::SingAlong,
        guide_vocal_level: 1.0,
        master_volume: 0.85,
        mic_status: MicStatus::Inactive,
        input_rms: 0.0,
        input_peak: 0.0,
        input_clipped: false,
        latest_pitch: None,
        monitoring_enabled: false,
        monitoring_gain: 0.5,
        output_device_name: "Fake".into(),
        output_sample_rate_hz: 48_000,
        output_likely_bluetooth: false,
        underrun_count: 0,
        overrun_count: 0,
        route_signature: None,
        calibrated: false,
        measured_offset_ms: 0.0,
        manual_offset_ms: 0.0,
    };
    tel.output_sample_rate_hz = 44_100;
    audio.push_event(AudioEvent::Telemetry(Box::new(tel)));
    ctrl.poll_background_events();
    assert_eq!(ctrl.telemetry.output_sample_rate_hz, 44_100);

    // Finish import.
    let batch = scan_and_probe_paths(&import_req.paths, &AtomicBool::new(false));
    worker.push_event(WorkerEvent::ImportCompleted {
        request_id: import_req.request_id,
        batch,
    });
    ctrl.poll_background_events();
    assert_eq!(ctrl.track_items.len(), 2);

    let id_a = ctrl.track_items[0].track.id.clone();
    let id_b = ctrl.track_items[1].track.id.clone();

    // Open track A, then before A finishes decoding, switch and open track B!
    ctrl.open_track_for_practice(&id_a, None);
    let dec_a = worker.take_decode_requests().pop().unwrap();
    ctrl.open_track_for_practice(&id_b, None);
    let dec_b = worker.take_decode_requests().pop().unwrap();
    assert!(dec_a.cancel_flag.load(std::sync::atomic::Ordering::Acquire));

    // Stale decode A finishes AFTER B was requested -> MUST be ignored!
    worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: dec_a.request_id,
        track_id: id_a.clone(),
        decoded: Box::new(decode_audio_file(&dec_a.source_path).unwrap()),
        seek_sec: None,
    });
    ctrl.poll_background_events();
    assert!(
        ctrl.loaded_track.is_none(),
        "stale decode completion for track A must not load after track B was selected"
    );

    // Now decode B finishes -> loads track B cleanly!
    worker.push_event(WorkerEvent::DecodeCompleted {
        request_id: dec_b.request_id,
        track_id: id_b.clone(),
        decoded: Box::new(decode_audio_file(&dec_b.source_path).unwrap()),
        seek_sec: None,
    });
    ctrl.poll_background_events();
    assert_eq!(ctrl.active_tab, ActiveTab::Practice);
    assert_eq!(ctrl.loaded_track.as_ref().unwrap().id, id_b);
}

#[test]
fn edit_reanalyse_restart_review_preserves_pending_contour_and_syncs_cache_budget() {
    let tmp = TempDir::new().unwrap();
    let wav = write_demo_wav(&tmp, "edited.wav", 220.0);

    let track_id = {
        let (mut ctrl, _audio, worker) = make_controller(&tmp);
        // Cache budget change propagates to worker!
        ctrl.set_cache_budget_mb(128);
        assert_eq!(worker.cache_budgets(), vec![128 * 1024 * 1024]);

        let batch = scan_and_probe_paths(std::slice::from_ref(&wav), &AtomicBool::new(false));
        ctrl.commit_import_batch(batch);
        ctrl.poll_background_events();
        let req1 = worker.take_analysis_requests().pop().unwrap();
        worker.push_event(WorkerEvent::AnalysisCompleted {
            job_id: req1.job_id,
            track_id: req1.track_id.clone(),
            result: Box::new(make_result(57.0, "sep-v1")),
            stem_cache_path: Some("/tmp/old.rvstem".into()),
        });
        ctrl.poll_background_events();
        let tid = req1.track_id;

        // Open, edit note 1 pitch 57 -> 59, save revision.
        ctrl.open_track_for_practice(&tid, None);
        let dec = worker.take_decode_requests().pop().unwrap();
        worker.push_event(WorkerEvent::DecodeCompleted {
            request_id: dec.request_id,
            track_id: tid.clone(),
            decoded: Box::new(decode_audio_file(&dec.source_path).unwrap()),
            seek_sec: None,
        });
        ctrl.poll_background_events();
        ctrl.melody_editor
            .as_mut()
            .unwrap()
            .move_note_pitch(1, 59.0);
        ctrl.save_current_melody_revision();

        // Trigger reanalysis with new separator v2 & new note -> saved durably as pending review!
        let track_rec = ctrl.db.get_track(&tid).unwrap().unwrap();
        ctrl.enqueue_analysis(&track_rec, AnalysisInputMode::FullMix, 50);
        ctrl.poll_background_events();
        let req2 = worker.take_analysis_requests().pop().unwrap();
        let mut res2 = make_result(57.0, "sep-v2");
        res2.notes.push(NoteEvent::new(
            2,
            2.5,
            3.5,
            44_100,
            64.0,
            ConfidenceClass::Reliable,
            0.95,
        ));
        worker.push_event(WorkerEvent::AnalysisCompleted {
            job_id: req2.job_id,
            track_id: tid.clone(),
            result: Box::new(res2),
            stem_cache_path: Some("/tmp/new_v2.rvstem".into()),
        });
        ctrl.poll_background_events();
        assert!(ctrl.reanalysis_review.is_some());
        tid
    };

    // Simulate application restart: construct brand-new controller on same temp SQLite DB!
    let (mut restarted, _audio, _worker) = make_controller(&tmp);
    assert!(
        restarted.reanalysis_review.is_some(),
        "pending reanalysis review must survive application restart"
    );

    // Accept merge -> activates new sep-v2 analysis + preserves user's 59.0 edit + adds 64.0 note!
    restarted.accept_reanalysis_merge();
    assert!(restarted.reanalysis_review.is_none());
    let latest_ana = restarted
        .db
        .get_latest_analysis(&track_id)
        .unwrap()
        .unwrap();
    assert_eq!(latest_ana.result.separator_version, "sep-v2");
    assert_eq!(
        latest_ana.stem_cache_path.as_deref(),
        Some("/tmp/new_v2.rvstem")
    );
    let latest_rev = restarted
        .db
        .get_latest_melody_revision(&track_id)
        .unwrap()
        .unwrap();
    assert_eq!(latest_rev.analysis_id, latest_ana.id);
    assert!(
        latest_rev
            .notes
            .iter()
            .any(|n| (n.midi_center - 59.0).abs() < 1e-6)
    );
    assert!(
        latest_rev
            .notes
            .iter()
            .any(|n| (n.midi_center - 64.0).abs() < 1e-6)
    );
}

#[test]
fn background_worker_drop_completes_cleanly_even_when_event_channel_is_saturated() {
    use rusty_voice_desktop::worker::BackgroundWorker;
    use rusty_voice_desktop::{DecodeRequest, WorkerPort};
    use std::sync::Arc;
    use std::time::Duration;

    let tmp = TempDir::new().unwrap();
    let wav = write_demo_wav(&tmp, "saturate.wav", 220.0);
    let cache = StemCache::open(tmp.path().join("stems"), 16 * 1024 * 1024).unwrap();

    // Event channel bound = 1; submit 4 decode requests without polling `ev_rx`
    // so the I/O worker fills the channel and blocks on `ev_tx.send(...)`.
    let worker = BackgroundWorker::spawn_with_bounds(cache, 1);
    for id in 1..=4_u64 {
        worker
            .submit_decode(DecodeRequest {
                request_id: id,
                track_id: format!("t-{id}"),
                source_path: wav.clone(),
                seek_sec: None,
                cancel_flag: Arc::new(AtomicBool::new(false)),
            })
            .unwrap();
    }

    // Drop on a helper thread with a strict timeout to prove bounded, deadlock-free shutdown!
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(worker);
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("BackgroundWorker::drop must not deadlock when bounded event channel is full");
}

/// Pausing and quitting at once must not lose the recording of a saved pass (Plan 14).
#[test]
fn a_take_waiting_when_the_app_quits_is_still_written() {
    use rusty_voice_desktop::worker::BackgroundWorker;
    use rusty_voice_desktop::{DecodeRequest, SaveTakeRequest, WorkerPort};
    use rusty_voice_library::TakeStore;
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let wav = write_demo_wav(&tmp, "busy.wav", 220.0);
    let cache = StemCache::open(tmp.path().join("stems"), 16 * 1024 * 1024).unwrap();
    let store = TakeStore::open(tmp.path().join("takes")).unwrap();
    let worker = BackgroundWorker::spawn_with_bounds(cache, 1);
    for id in 1..=3_u64 {
        worker
            .submit_decode(DecodeRequest {
                request_id: id,
                track_id: format!("t-{id}"),
                source_path: wav.clone(),
                seek_sec: None,
                cancel_flag: Arc::new(AtomicBool::new(false)),
            })
            .unwrap();
    }
    worker
        .submit_save_take(SaveTakeRequest {
            store: store.clone(),
            attempt_id: "last".into(),
            sample_rate_hz: 48_000,
            samples: vec![1, 2, 3],
        })
        .unwrap();
    drop(worker);
    assert!(store.path("last").is_some());
}

/// Deleting everything waits for each analysis to end, so no ending may be lost, even
/// when the events are not being read (Plan 14).
#[test]
fn every_cancelled_analysis_is_reported() {
    use rusty_voice_desktop::worker::BackgroundWorker;
    use rusty_voice_desktop::{AnalysisRequest, WorkerPort};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let tmp = TempDir::new().unwrap();
    let cache = StemCache::open(tmp.path().join("stems"), 16 * 1024 * 1024).unwrap();
    let worker = BackgroundWorker::spawn_with_bounds(cache, 1);
    // The last one is not cancelled: its missing file ends it, after all the others.
    for id in 1..=4_u64 {
        let request = AnalysisRequest {
            job_id: id,
            track_id: format!("t-{id}"),
            source_path: tmp.path().join("missing.wav"),
            content_hash: format!("hash-{id}"),
            mode: AnalysisInputMode::FullMix,
            cancel_flag: Arc::new(AtomicBool::new(id < 4)),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while worker.submit_analysis(request.clone()).is_err() {
            assert!(Instant::now() < deadline, "analysis queue stayed full");
            std::thread::yield_now();
        }
    }
    let mut cancelled = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    'reading: loop {
        assert!(Instant::now() < deadline, "the last analysis never ended");
        for event in worker.poll_events() {
            match event {
                WorkerEvent::AnalysisCancelled { job_id, .. } => cancelled.push(job_id),
                WorkerEvent::AnalysisFailed { .. } => break 'reading,
                _ => {}
            }
        }
        std::thread::yield_now();
    }
    assert_eq!(cancelled, [1, 2, 3]);
}

/// Plan 16: closing during a scan keeps the tracks already listed and their analysis, and
/// scanning again does not add them twice.
#[test]
fn closing_during_a_scan_keeps_the_tracks_found_so_far() {
    let tmp = TempDir::new().unwrap();
    let wav = write_demo_wav(&tmp, "found.wav", 220.0);
    let batch = || scan_and_probe_paths(std::slice::from_ref(&wav), &AtomicBool::new(false));
    {
        let (mut ctrl, _audio, worker) = make_controller(&tmp);
        ctrl.import_analysis_mode = AnalysisInputMode::IsolatedVocal;
        ctrl.handle_import_paths(std::slice::from_ref(&wav));
        let request_id = worker.take_import_requests()[0].request_id;
        worker.push_event(WorkerEvent::ImportProgress {
            request_id,
            batch: batch(),
        });
        ctrl.poll_background_events();
        assert!(ctrl.import_in_progress);
    }

    let (mut restarted, _audio, worker) = make_controller(&tmp);
    assert_eq!(restarted.track_items.len(), 1);
    restarted.poll_background_events();
    let analyses = worker.take_analysis_requests();
    assert_eq!(analyses.len(), 1);
    assert_eq!(analyses[0].mode, AnalysisInputMode::IsolatedVocal);
    restarted.commit_import_batch(batch());
    assert_eq!(restarted.track_items.len(), 1);
    assert_eq!(
        restarted.status_banner.as_deref(),
        Some("Imported 0 tracks (1 unchanged, 0 unsupported ignored, 0 failed).")
    );
}

/// A folder that takes far longer to scan (about 30 s) than these tests need.
fn endless_import(tmp: &TempDir, request_id: u64) -> rusty_voice_desktop::ImportRequest {
    let tiny = tmp.path().join("tiny.wav");
    write_wav_pcm16(&tiny, 44_100, 1, &[0.1; 441]).unwrap();
    rusty_voice_desktop::ImportRequest {
        request_id,
        paths: vec![tiny; 300_000],
        cancel_flag: std::sync::Arc::new(AtomicBool::new(false)),
    }
}

/// Reads events until `done` returns true, failing after a generous limit.
fn read_until(
    worker: &rusty_voice_desktop::worker::BackgroundWorker,
    mut done: impl FnMut(WorkerEvent) -> bool,
) {
    use rusty_voice_desktop::WorkerPort;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        assert!(std::time::Instant::now() < deadline, "event never came");
        for event in worker.poll_events() {
            if done(event) {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Plan 16: a scan submitted earlier neither holds back its own results nor a song.
#[test]
fn a_song_loads_and_tracks_arrive_while_a_folder_is_scanned() {
    use rusty_voice_desktop::worker::BackgroundWorker;
    use rusty_voice_desktop::{DecodeRequest, WorkerPort};

    let tmp = TempDir::new().unwrap();
    let cache = StemCache::open(tmp.path().join("stems"), 16 * 1024 * 1024).unwrap();
    let worker = BackgroundWorker::spawn(cache);
    let import = endless_import(&tmp, 1);
    let cancel = std::sync::Arc::clone(&import.cancel_flag);
    worker.submit_import(import).unwrap();
    worker
        .submit_decode(DecodeRequest {
            request_id: 2,
            track_id: "song".into(),
            source_path: write_demo_wav(&tmp, "song.wav", 220.0),
            seek_sec: None,
            cancel_flag: std::sync::Arc::new(AtomicBool::new(false)),
        })
        .unwrap();

    let (mut loaded, mut found) = (false, false);
    read_until(&worker, |event| {
        match event {
            WorkerEvent::DecodeCompleted { .. } => loaded = true,
            WorkerEvent::ImportProgress { request_id, batch } => {
                assert_eq!(request_id, 1);
                assert!(!batch.probed.is_empty());
                found = true;
            }
            _ => panic!("the scan must still be running"),
        }
        loaded && found
    });
    cancel.store(true, std::sync::atomic::Ordering::Release);
    read_until(&worker, |event| {
        matches!(event, WorkerEvent::ImportCancelled { request_id: 1 })
    });
}

/// Quitting must not wait for the rest of the folder.
#[test]
fn quitting_stops_a_scan() {
    use rusty_voice_desktop::WorkerPort;
    use rusty_voice_desktop::worker::BackgroundWorker;

    let tmp = TempDir::new().unwrap();
    let cache = StemCache::open(tmp.path().join("stems"), 16 * 1024 * 1024).unwrap();
    let worker = BackgroundWorker::spawn(cache);
    worker.submit_import(endless_import(&tmp, 1)).unwrap();
    read_until(&worker, |event| {
        matches!(event, WorkerEvent::ImportProgress { .. })
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(worker);
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("quitting waited for the scan");
}

/// With events not being read, no file and no ending may be lost.
#[test]
fn a_full_event_queue_loses_no_files_and_no_cancelled_import() {
    use rusty_voice_desktop::WorkerPort;
    use rusty_voice_desktop::worker::BackgroundWorker;

    const FILES: usize = 4_000;
    let tmp = TempDir::new().unwrap();
    let cache = StemCache::open(tmp.path().join("stems"), 16 * 1024 * 1024).unwrap();
    let worker = BackgroundWorker::spawn_with_bounds(cache, 1);
    for id in 1..=4_u64 {
        let mut import = endless_import(&tmp, id);
        import.paths.truncate(FILES);
        import
            .cancel_flag
            .store(id < 4, std::sync::atomic::Ordering::Release);
        worker.submit_import(import).unwrap();
    }
    // Leaves the queue full while the worker goes on.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (mut cancelled, mut files) = (Vec::new(), 0);
    read_until(&worker, |event| match event {
        WorkerEvent::ImportCancelled { request_id } => {
            cancelled.push(request_id);
            false
        }
        WorkerEvent::ImportProgress { batch, .. } => {
            files += batch.probed.len();
            // Reading this slowly makes later groups meet a full queue.
            std::thread::sleep(std::time::Duration::from_millis(300));
            false
        }
        WorkerEvent::ImportCompleted { batch, .. } => {
            files += batch.probed.len();
            true
        }
        _ => false,
    });
    assert_eq!(cancelled, [1, 2, 3]);
    assert_eq!(files, FILES);
}
