//! Crate-local persistence, cache, and scanner contract tests (Plan 1 & Plan 3).

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use rusty_voice_analysis::{
    AnalysisInputMode, AnalysisMethod, AnalysisQualityState, AnalysisResult, MelodyEditor,
    SeparatedStems,
};
use rusty_voice_library::{
    AttemptRecord, AttemptSettingsSnapshot, CURRENT_SCHEMA_VERSION, CalibrationRecord, LibraryDb,
    PracticePreset, ReanalysisPublishMode, StemCache, TrackAnalysisStatus, TrackRecord,
    UiPreferences, scan_and_probe_paths,
};
use rusty_voice_scoring::{
    ConfidenceClass, Difficulty, NoteEvent, OnsetDetail, OnsetSummary, OnsetVerdict, PitchFrame,
    ScoringConfig, SingerProfile, compute_range_summary, score_phrase,
};
use rusty_voice_transport::{DeviceRouteSignature, PracticeMode};
use tempfile::TempDir;

fn sample_track(id: &str, title: &str) -> TrackRecord {
    TrackRecord {
        id: id.into(),
        source_path: format!("/virtual/{id}.wav"),
        content_hash: format!("hash-{id}-0123456789abcdef"),
        title: title.into(),
        artist: "Tester".into(),
        album: "Album".into(),
        duration_sec: 10.0,
        sample_rate_hz: 48_000,
        format_label: "WAV".into(),
        available: true,
        analysis_status: TrackAnalysisStatus::Unanalysed,
        subjective_comfort_rating: None,
    }
}

fn sample_analysis(sr: u32) -> AnalysisResult {
    let notes = vec![NoteEvent::new(
        1,
        0.5,
        6.5,
        sr,
        57.0,
        ConfidenceClass::Reliable,
        0.95,
    )];
    let range_summary = compute_range_summary(&notes);
    AnalysisResult {
        sample_rate_hz: sr,
        duration_sec: 10.0,
        input_mode: AnalysisInputMode::FullMix,
        algorithm_version: "melody-v1".into(),
        separator_version: "spectral-center-v1".into(),
        contour: Vec::new(),
        frame_ambiguous: Vec::new(),
        notes,
        range_summary,
        quality_state: AnalysisQualityState::Usable,
        has_aligned_stems: true,
    }
}

#[test]
fn reopen_after_read_only_failure_preserves_prior_committed_state() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("lib.sqlite");

    {
        let db = LibraryDb::open(&db_path).unwrap();
        let t1 = sample_track("t1", "First Song");
        db.upsert_track(&t1).unwrap();
        db.save_analysis("t1", &sample_analysis(48_000), None)
            .unwrap();

        // Simulate write failure via query_only mode; attempt to upsert t2 must fail cleanly.
        db.set_query_only(true).unwrap();
        let t2 = sample_track("t2", "Blocked Song");
        assert!(db.upsert_track(&t2).is_err());
        db.set_query_only(false).unwrap();
    }

    // Reopen from disk: t1 and its analysis must be intact, t2 must not exist.
    let reopened = LibraryDb::open(&db_path).unwrap();
    let tracks = reopened.list_tracks().unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].id, "t1");
    assert_eq!(tracks[0].analysis_status, TrackAnalysisStatus::Ready);
    assert!(reopened.get_latest_melody_revision("t1").unwrap().is_some());
}

#[test]
fn track_deletion_isolation_leaves_other_tracks_and_revisions_intact() {
    let db = LibraryDb::open_in_memory().unwrap();
    db.upsert_track(&sample_track("t1", "Song One")).unwrap();
    db.upsert_track(&sample_track("t2", "Song Two")).unwrap();
    db.save_analysis("t1", &sample_analysis(48_000), None)
        .unwrap();
    db.save_analysis("t2", &sample_analysis(48_000), None)
        .unwrap();

    db.delete_track_data("t1").unwrap();

    assert!(db.get_track("t1").unwrap().is_none());
    assert!(db.get_latest_analysis("t1").unwrap().is_none());
    assert!(db.get_latest_melody_revision("t1").unwrap().is_none());

    assert!(db.get_track("t2").unwrap().is_some());
    assert!(db.get_latest_analysis("t2").unwrap().is_some());
    assert!(db.get_latest_melody_revision("t2").unwrap().is_some());
}

#[test]
fn stem_cache_keys_by_separator_version_and_clears_without_touching_db() {
    let tmp = TempDir::new().unwrap();
    let db = LibraryDb::open(&tmp.path().join("rv.sqlite")).unwrap();
    let cache = StemCache::open(tmp.path().join("stems"), 16 * 1024 * 1024).unwrap();

    let stems_v1 = SeparatedStems {
        sample_rate_hz: 48_000,
        vocal_mono: vec![0.1_f32; 1024],
        accompaniment_stereo: vec![0.05_f32; 2048],
        center_dominance_hop_frames: Vec::new(),
        hop_size: 512,
        algorithm_version: "sep-v1".into(),
    };
    let stems_v2 = SeparatedStems {
        algorithm_version: "sep-v2".into(),
        ..stems_v1.clone()
    };

    let p1 = cache
        .save_stems("abcdef0123456789abcdef01", &stems_v1)
        .unwrap();
    let p2 = cache
        .save_stems("abcdef0123456789abcdef01", &stems_v2)
        .unwrap();
    assert_ne!(
        p1, p2,
        "different separator versions must produce distinct cache paths"
    );

    let loaded = cache.load_stems(&p1, "sep-v1").unwrap();
    assert_eq!(loaded.vocal_mono, stems_v1.vocal_mono);
    assert_eq!(loaded.accompaniment_stereo, stems_v1.accompaniment_stereo);
    assert!(
        cache.load_stems(&p1, "sep-v2").is_err(),
        "loading stems with mismatched separator version must fail validation"
    );

    db.upsert_track(&sample_track("t1", "Cached Track"))
        .unwrap();
    db.save_analysis("t1", &sample_analysis(48_000), Some(&p1.to_string_lossy()))
        .unwrap();

    assert_eq!(cache.clear().unwrap(), 2);
    assert_eq!(cache.total_bytes(), 0);
    assert!(
        db.get_latest_melody_revision("t1").unwrap().is_some(),
        "clearing disposable cache must never remove SQLite melody revisions"
    );
}

#[test]
fn scanner_reports_nonexistent_paths_without_panicking_or_swallowing_errors() {
    let missing = PathBuf::from("/definitely/does/not/exist/missing_track.wav");
    let batch = scan_and_probe_paths(&[missing], &AtomicBool::new(false));
    assert!(batch.probed.is_empty());
    assert_eq!(batch.failures.len(), 1);
    assert!(batch.failures[0].reason.contains("does not exist"));
}

#[test]
fn attempt_snapshot_survives_reopen_enforces_like_for_like_comparison_and_deletes_individually() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("attempts.sqlite");

    let sig = DeviceRouteSignature {
        input_device_id: "in:usb".into(),
        input_channel: 0,
        output_device_id: "out:wired".into(),
        input_sample_rate_hz: 48_000,
        output_sample_rate_hz: 48_000,
        input_buffer_frames: Some(256),
        output_buffer_frames: Some(256),
        route_description: "wired".into(),
    };

    let base_attempt = {
        let db = LibraryDb::open(&db_path).unwrap();
        assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        db.upsert_profile(&SingerProfile::new("p1", "Singer A"))
            .unwrap();
        db.upsert_profile(&SingerProfile::new("p2", "Singer B"))
            .unwrap();
        db.upsert_track(&sample_track("t1", "Song 1")).unwrap();
        let (_, rev1) = db
            .save_analysis("t1", &sample_analysis(48_000), None)
            .unwrap();

        let summary = score_phrase(&rev1.notes, &[], ScoringConfig::default(), &[]);
        let a1 = AttemptRecord {
            id: "a1".into(),
            profile_id: "p1".into(),
            track_id: "t1".into(),
            melody_revision_id: rev1.id.clone(),
            semitone_shift: -2,
            difficulty: Difficulty::Standard,
            phrase_start_sec: Some(1.0),
            phrase_end_sec: Some(4.0),
            calibrated: true,
            completion_status: "completed".into(),
            summary: summary.clone(),
            settings_snapshot: AttemptSettingsSnapshot {
                practice_mode: PracticeMode::ReducedVocal,
                guide_vocal_level: 0.35,
                count_in_enabled: true,
                scoring_tolerance_cents: Difficulty::Standard.tolerance_cents(),
                calibration_signature: Some(sig.clone()),
                measured_offset_ms: 41.5,
                manual_offset_ms: -2.0,
                playback_speed: 0.8,
                octave_shift: -1,
            },
            created_at_utc: "2026-12-15T01:00:00Z".into(),
        };
        let a2 = AttemptRecord {
            id: "a2".into(),
            created_at_utc: "2026-12-15T01:05:00Z".into(),
            ..a1.clone()
        };
        let diff_phrase = AttemptRecord {
            id: "a3".into(),
            phrase_start_sec: Some(2.0),
            phrase_end_sec: Some(5.0),
            ..a1.clone()
        };
        let diff_rev = AttemptRecord {
            id: "a4".into(),
            melody_revision_id: "other-rev".into(),
            ..a1.clone()
        };
        let diff_shift = AttemptRecord {
            id: "a5".into(),
            semitone_shift: 0,
            ..a1.clone()
        };
        let diff_diff = AttemptRecord {
            id: "a6".into(),
            difficulty: Difficulty::Advanced,
            settings_snapshot: AttemptSettingsSnapshot {
                scoring_tolerance_cents: Difficulty::Advanced.tolerance_cents(),
                ..a1.settings_snapshot.clone()
            },
            ..a1.clone()
        };
        let diff_prof = AttemptRecord {
            id: "a7".into(),
            profile_id: "p2".into(),
            ..a1.clone()
        };

        for a in [
            &a1,
            &a2,
            &diff_phrase,
            &diff_rev,
            &diff_shift,
            &diff_diff,
            &diff_prof,
        ] {
            db.save_attempt(a).unwrap();
        }
        assert!(a1.is_comparable_to(&a2));
        assert!(!a1.is_comparable_to(&diff_phrase));
        assert!(!a1.is_comparable_to(&diff_rev));
        assert!(!a1.is_comparable_to(&diff_shift));
        assert!(!a1.is_comparable_to(&diff_diff));
        assert!(!a1.is_comparable_to(&diff_prof));
        a1
    };

    // Reopen database from disk and verify full immutable snapshot & single deletion.
    let reopened = LibraryDb::open(&db_path).unwrap();
    let loaded = reopened.get_attempt("a1").unwrap().expect("a1 exists");
    assert_eq!(loaded.settings_snapshot, base_attempt.settings_snapshot);
    assert_eq!(loaded.settings_snapshot.calibration_signature, Some(sig));

    assert!(reopened.delete_attempt("a1").unwrap());
    assert!(reopened.get_attempt("a1").unwrap().is_none());
    assert!(reopened.get_attempt("a2").unwrap().is_some());
}

#[test]
fn durable_pending_reanalysis_survives_restart_and_publishes_new_contour_and_stems_atomically() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("reanalysis.sqlite");

    let (old_analysis_id, rev2_id) = {
        let db = LibraryDb::open(&db_path).unwrap();
        db.upsert_track(&sample_track("t1", "Edited Track"))
            .unwrap();
        let (stored1, rev1) = db
            .save_analysis("t1", &sample_analysis(48_000), Some("/cache/old.rvstem"))
            .unwrap();

        // User edits note 1 pitch from 57.0 -> 59.0 and commits rev2.
        let mut editor = MelodyEditor::new(rev1.notes.clone(), rev1.notes.clone());
        assert!(editor.move_note_pitch(1, 59.0));
        let rev2 =
            editor.commit_revision(&stored1.id, Some(rev1.id), "2026-12-15T01:00:00Z".into());
        db.save_melody_revision("t1", &rev2).unwrap();

        // Fresh reanalysis completes with a new contour, new stem cache path, and an extra note.
        let mut new_res = sample_analysis(48_000);
        new_res.separator_version = "sep-v2".into();
        new_res.contour.push(PitchFrame {
            time_sec: 1.0,
            frame_index: 48_000,
            sample_rate_hz: 48_000,
            freq_hz: Some(261.63),
            midi: Some(60.0),
            voicing: 0.95,
            confidence: 0.95,
            clipped: false,
        });
        new_res.notes.push(NoteEvent::new(
            2,
            7.0,
            9.0,
            48_000,
            62.0,
            ConfidenceClass::Reliable,
            0.95,
        ));
        db.save_pending_reanalysis(
            "t1",
            &new_res,
            Some("/cache/new_v2.rvstem"),
            "2026-12-15T01:10:00Z",
        )
        .unwrap();
        (stored1.id, rev2.id)
    };

    // Simulate restart: reopen DB from disk. Pending reanalysis MUST still be durable,
    // and active revision MUST still be the user's edited rev2 until accepted!
    let reopened = LibraryDb::open(&db_path).unwrap();
    assert_eq!(
        reopened
            .get_latest_melody_revision("t1")
            .unwrap()
            .unwrap()
            .id,
        rev2_id
    );
    assert!(reopened.get_pending_reanalysis("t1").unwrap().is_some());

    // Publish atomically preserving user edits.
    let (published_analysis, published_rev) = reopened
        .publish_pending_reanalysis(
            "t1",
            ReanalysisPublishMode::MergePreservingUserEdits,
            "2026-12-15T01:15:00Z",
        )
        .unwrap()
        .expect("pending reanalysis published");

    assert_ne!(published_analysis.id, old_analysis_id);
    assert_eq!(published_rev.analysis_id, published_analysis.id);
    assert_eq!(published_analysis.result.separator_version, "sep-v2");
    assert_eq!(published_analysis.result.contour.len(), 1);
    assert_eq!(
        published_analysis.stem_cache_path.as_deref(),
        Some("/cache/new_v2.rvstem")
    );
    // Merged revision retains user's 59.0 edit AND gains the new note at 62.0.
    assert!(
        published_rev
            .notes
            .iter()
            .any(|n| (n.midi_center - 59.0).abs() < 1e-6)
    );
    assert!(
        published_rev
            .notes
            .iter()
            .any(|n| (n.midi_center - 62.0).abs() < 1e-6)
    );
    assert!(reopened.get_pending_reanalysis("t1").unwrap().is_none());

    // UI preferences roundtrip across reopen.
    let prefs = UiPreferences {
        reduced_motion: true,
        high_contrast: true,
        label_scale: 1.25,
        record_takes: true,
    };
    reopened.save_ui_preferences(&prefs).unwrap();
    assert_eq!(reopened.load_ui_preferences().unwrap(), prefs);
}

// ---- Plan 8 Task 6: playback speed in attempt history ----

fn speed_attempt(id: &str, rev_id: &str, playback_speed: f64) -> AttemptRecord {
    AttemptRecord {
        id: id.into(),
        profile_id: "p1".into(),
        track_id: "t1".into(),
        melody_revision_id: rev_id.into(),
        semitone_shift: 0,
        difficulty: Difficulty::Standard,
        phrase_start_sec: None,
        phrase_end_sec: None,
        calibrated: false,
        completion_status: "completed".into(),
        summary: score_phrase(&[], &[], ScoringConfig::default(), &[]),
        settings_snapshot: AttemptSettingsSnapshot {
            playback_speed,
            ..AttemptSettingsSnapshot::default()
        },
        created_at_utc: "2026-12-17T10:00:00Z".into(),
    }
}

#[test]
fn legacy_attempt_without_speed_loads_at_full_speed() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy.sqlite");
    {
        let db = LibraryDb::open(&db_path).unwrap();
        db.upsert_profile(&SingerProfile::new("p1", "Singer A"))
            .unwrap();
        db.upsert_track(&sample_track("t1", "Song 1")).unwrap();
        let (_, rev) = db
            .save_analysis("t1", &sample_analysis(48_000), None)
            .unwrap();
        db.save_attempt(&speed_attempt("slow", &rev.id, 0.7))
            .unwrap();
    }

    // Rewrite the stored snapshot as a pre-speed build wrote it: no `playback_speed` key.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let json: String = conn
            .query_row(
                "SELECT settings_snapshot_json FROM attempts WHERE id = 'slow'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(
            value
                .as_object_mut()
                .unwrap()
                .remove("playback_speed")
                .is_some()
        );
        conn.execute(
            "UPDATE attempts SET settings_snapshot_json = ?1 WHERE id = 'slow'",
            [value.to_string()],
        )
        .unwrap();
    }

    let db = LibraryDb::open(&db_path).unwrap();
    let loaded = db.get_attempt("slow").unwrap().expect("attempt exists");
    assert!((loaded.settings_snapshot.playback_speed - 1.0).abs() < f64::EPSILON);
    assert!((AttemptSettingsSnapshot::default().playback_speed - 1.0).abs() < f64::EPSILON);
}

#[test]
fn attempts_at_different_speeds_are_not_comparable() {
    let slow = speed_attempt("a1", "rev", 0.7);
    let slow_again = speed_attempt("a2", "rev", 0.7);
    let full = speed_attempt("a3", "rev", 1.0);
    assert!(slow.is_comparable_to(&slow_again));
    assert!(!slow.is_comparable_to(&full));

    let context = |speed: f64| {
        slow.matches_context("p1", "t1", "rev", 0, 0, Difficulty::Standard, None, speed)
    };
    assert!(context(0.7));
    assert!(!context(1.0));
}

fn late_entry_timing() -> OnsetSummary {
    OnsetSummary {
        entries: vec![OnsetDetail {
            note_id: 1,
            target_name: "A3".into(),
            note_start_sec: 1.0,
            offset_ms: Some(150.0),
            verdict: OnsetVerdict::Late,
        }],
        judged: 1,
        missed: 0,
        on_time: 0,
        timing_accuracy: Some(0.0),
        median_offset_ms: Some(150.0),
        provisional: false,
        coaching: None,
    }
}

fn saved_attempt_with_timing(db_path: &std::path::Path) {
    let db = LibraryDb::open(db_path).unwrap();
    db.upsert_profile(&SingerProfile::new("p1", "Singer A"))
        .unwrap();
    db.upsert_track(&sample_track("t1", "Song 1")).unwrap();
    let (_, rev) = db
        .save_analysis("t1", &sample_analysis(48_000), None)
        .unwrap();
    let mut attempt = speed_attempt("timed", &rev.id, 1.0);
    attempt.summary.timing = Some(late_entry_timing());
    db.save_attempt(&attempt).unwrap();
}

#[test]
fn attempt_timing_round_trips() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("timing.sqlite");
    saved_attempt_with_timing(&db_path);

    let db = LibraryDb::open(&db_path).unwrap();
    let loaded = db.get_attempt("timed").unwrap().expect("attempt exists");
    assert_eq!(loaded.summary.timing, Some(late_entry_timing()));
}

#[test]
fn legacy_attempt_without_timing_loads_with_no_timing() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy-timing.sqlite");
    saved_attempt_with_timing(&db_path);

    // Rewrite the stored summary as a pre-timing build wrote it: no `timing` key.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let json: String = conn
            .query_row(
                "SELECT summary_json FROM attempts WHERE id = 'timed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(value.as_object_mut().unwrap().remove("timing").is_some());
        conn.execute(
            "UPDATE attempts SET summary_json = ?1 WHERE id = 'timed'",
            [value.to_string()],
        )
        .unwrap();
    }

    let db = LibraryDb::open(&db_path).unwrap();
    let loaded = db.get_attempt("timed").unwrap().expect("attempt exists");
    assert_eq!(loaded.summary.timing, None);
}

// ---- Plan 10 Task 2: phrase context across speeds ----

#[test]
fn phrase_context_match_ignores_speed_only() {
    let slow = speed_attempt("a1", "rev", 0.7);
    assert!(slow.matches_phrase_context("p1", "t1", "rev", 0, 0, Difficulty::Standard, None));
    assert!(!slow.matches_context("p1", "t1", "rev", 0, 0, Difficulty::Standard, None, 1.0));
    // Key, difficulty, revision and phrase window still separate attempts.
    assert!(!slow.matches_phrase_context("p1", "t1", "rev", 2, 0, Difficulty::Standard, None));
    assert!(!slow.matches_phrase_context("p1", "t1", "rev", 0, 0, Difficulty::Advanced, None));
    assert!(!slow.matches_phrase_context("p1", "t1", "rev2", 0, 0, Difficulty::Standard, None));
    assert!(!slow.matches_phrase_context(
        "p1",
        "t1",
        "rev",
        0,
        0,
        Difficulty::Standard,
        Some((1.0, 2.0))
    ));
}

// ---- Plan 11 Task 2: practised octave in attempt history ----

fn octave_attempt(id: &str, octave_shift: i8) -> AttemptRecord {
    let mut attempt = speed_attempt(id, "rev", 1.0);
    attempt.settings_snapshot.octave_shift = octave_shift;
    attempt
}

#[test]
fn attempts_at_different_octaves_are_not_comparable() {
    let written = octave_attempt("a1", 0);
    let lower = octave_attempt("a2", -1);
    let lower_again = octave_attempt("a3", -1);
    assert!(lower.is_comparable_to(&lower_again));
    assert!(!lower.is_comparable_to(&written));

    let std = Difficulty::Standard;
    assert!(lower.matches_context("p1", "t1", "rev", 0, -1, std, None, 1.0));
    assert!(!lower.matches_context("p1", "t1", "rev", 0, 0, std, None, 1.0));
    assert!(lower.matches_phrase_context("p1", "t1", "rev", 0, -1, std, None));
    assert!(!lower.matches_phrase_context("p1", "t1", "rev", 0, 0, std, None));
    // A key shift of -12 is not the same as singing an octave lower.
    assert!(!lower.matches_phrase_context("p1", "t1", "rev", -12, 0, std, None));
}

#[test]
fn legacy_attempt_without_octave_loads_as_written() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy_octave.sqlite");
    let rev_id = {
        let db = LibraryDb::open(&db_path).unwrap();
        db.upsert_profile(&SingerProfile::new("p1", "Singer A"))
            .unwrap();
        db.upsert_track(&sample_track("t1", "Song 1")).unwrap();
        let (_, rev) = db
            .save_analysis("t1", &sample_analysis(48_000), None)
            .unwrap();
        let mut attempt = octave_attempt("old", -1);
        attempt.melody_revision_id = rev.id.clone();
        db.save_attempt(&attempt).unwrap();
        rev.id
    };

    // Rewrite the stored snapshot as a pre-octave build wrote it: no `octave_shift` key.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let json: String = conn
            .query_row(
                "SELECT settings_snapshot_json FROM attempts WHERE id = 'old'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(
            value
                .as_object_mut()
                .unwrap()
                .remove("octave_shift")
                .is_some()
        );
        conn.execute(
            "UPDATE attempts SET settings_snapshot_json = ?1 WHERE id = 'old'",
            [value.to_string()],
        )
        .unwrap();
    }

    let db = LibraryDb::open(&db_path).unwrap();
    let loaded = db.get_attempt("old").unwrap().expect("attempt exists");
    assert_eq!(loaded.settings_snapshot.octave_shift, 0);
    let mut written = octave_attempt("new", 0);
    written.melody_revision_id = rev_id;
    assert!(loaded.is_comparable_to(&written));
}

// ---- Plan 15: opening a library made before schema version 2 ----

#[test]
fn a_version_1_library_keeps_its_records_when_upgraded() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("v1.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(include_str!("schema_v1.sql")).unwrap();
        let analysis = sample_analysis(48_000);
        let summary = score_phrase(&[], &[], ScoringConfig::default(), &[]);
        conn.execute_batch(
            "INSERT INTO tracks VALUES ('t1', '/virtual/t1.wav', 'hash', 'Song', 'Singer',
                 'Album', 10.0, 48000, 'WAV', 1, 'ready', 4);
             INSERT INTO profiles VALUES ('p1', 'Alto', 45, 72, 48, 69, NULL);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO analyses VALUES ('a1', 't1', ?1, NULL, '2026-12-15T00:00:00Z')",
            [serde_json::to_string(&analysis).unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO melody_revisions VALUES ('r1', 'a1', 't1', NULL, ?1, 1, '2026-12-15T00:01:00Z')",
            [serde_json::to_string(&analysis.notes).unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO attempts VALUES ('x1', 'p1', 't1', 'r1', -2, ?1, 1.0, 2.0, 0,
                 'completed', ?2, '2026-12-15T00:02:00Z')",
            [
                serde_json::to_string(&Difficulty::Beginner).unwrap(),
                serde_json::to_string(&summary).unwrap(),
            ],
        )
        .unwrap();
    }

    // Opening again must not repeat the upgrade.
    for _ in 0..2 {
        let db = LibraryDb::open(&db_path).unwrap();
        assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        assert_eq!(
            db.get_track("t1").unwrap().unwrap().analysis_status,
            TrackAnalysisStatus::Ready
        );
        assert_eq!(db.list_profiles().unwrap()[0].name, "Alto");
        let revision = db.get_latest_melody_revision("t1").unwrap().unwrap();
        assert!(revision.user_modified);
        assert_eq!(revision.notes.len(), 1);
        let attempt = db.get_attempt("x1").unwrap().unwrap();
        assert_eq!(attempt.semitone_shift, -2);
        assert_eq!(attempt.difficulty, Difficulty::Beginner);
        // Scored at the tolerance of its difficulty; the rest was not recorded then.
        assert_eq!(
            attempt.settings_snapshot,
            AttemptSettingsSnapshot {
                scoring_tolerance_cents: Difficulty::Beginner.tolerance_cents(),
                ..AttemptSettingsSnapshot::default()
            }
        );

        // The tables added by version 2 are usable.
        db.save_pending_reanalysis("t1", &sample_analysis(48_000), None, "2026-12-23T00:00:00Z")
            .unwrap();
        assert!(db.get_pending_reanalysis("t1").unwrap().is_some());
        db.save_ui_preferences(&UiPreferences::default()).unwrap();
    }
}

#[test]
fn a_failed_transaction_leaves_nothing_behind() {
    let db = LibraryDb::open_in_memory().unwrap();
    let failed = db.in_transaction(|| {
        db.upsert_track(&sample_track("t1", "One"))?;
        db.set_query_only(true)?;
        let refused = db.upsert_track(&sample_track("t2", "Two"));
        db.set_query_only(false)?;
        refused
    });
    assert!(failed.is_err());
    assert!(db.list_tracks().unwrap().is_empty());

    // The database is still usable, and a transaction that succeeds is kept.
    let kept = db.in_transaction(|| {
        db.upsert_track(&sample_track("t1", "One"))?;
        Ok(7)
    });
    assert_eq!(kept.unwrap(), 7);
    assert_eq!(db.list_tracks().unwrap().len(), 1);
}

/// Calibrations are found by a hash of the route's JSON, so a change in how a route is
/// written would lose every saved one. This row is written as the app wrote it before Plan 19.
#[test]
fn a_calibration_saved_by_an_earlier_version_is_still_found() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("calibration.sqlite");
    drop(LibraryDb::open(&db_path).unwrap());
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute(
            "INSERT INTO device_calibrations VALUES (?1, ?2, 0.042, -0.003, '2026-12-01T00:00:00Z')",
            [
                "4345b1ac199b78740c25d2010eb8268b9d0792911a81a95492a5c8ea31b44840",
                r#"{"input_device_id":"in:usb","input_channel":0,"output_device_id":"out:wired","input_sample_rate_hz":48000,"output_sample_rate_hz":48000,"input_buffer_frames":256,"output_buffer_frames":512,"route_description":"wired"}"#,
            ],
        )
        .unwrap();

    let route = DeviceRouteSignature {
        input_device_id: "in:usb".into(),
        input_channel: 0,
        output_device_id: "out:wired".into(),
        input_sample_rate_hz: 48_000,
        output_sample_rate_hz: 48_000,
        input_buffer_frames: Some(256),
        output_buffer_frames: Some(512),
        route_description: "wired".into(),
    };
    let db = LibraryDb::open(&db_path).unwrap();
    let saved = db.load_calibration(&route).unwrap().expect("still found");
    assert_eq!(saved.signature, route);
    assert!((saved.measured_offset_sec - 0.042).abs() < 1e-12);
    assert!((saved.manual_offset_sec + 0.003).abs() < 1e-12);
}

#[test]
fn a_calibration_with_an_unknown_buffer_size_is_kept_apart_from_256_frames() {
    let db = LibraryDb::open_in_memory().unwrap();
    let known = DeviceRouteSignature {
        input_device_id: "in:usb".into(),
        input_channel: 0,
        output_device_id: "out:wired".into(),
        input_sample_rate_hz: 48_000,
        output_sample_rate_hz: 48_000,
        input_buffer_frames: Some(256),
        output_buffer_frames: Some(256),
        route_description: "wired".into(),
    };
    let unknown = DeviceRouteSignature {
        input_buffer_frames: None,
        output_buffer_frames: None,
        ..known.clone()
    };
    db.save_calibration(&CalibrationRecord {
        signature: unknown.clone(),
        measured_offset_sec: 0.042,
        manual_offset_sec: 0.0,
        calibrated_at_utc: "2026-12-25T00:00:00Z".into(),
    })
    .unwrap();
    assert!(db.load_calibration(&known).unwrap().is_none());
    let saved = db.load_calibration(&unknown).unwrap().expect("saved");
    assert_eq!(saved.signature, unknown);
}

// ---- Plan 20: which version of the app analysed a track ----

fn analysis_by(algorithm: &str) -> AnalysisResult {
    AnalysisResult {
        algorithm_version: algorithm.into(),
        ..sample_analysis(48_000)
    }
}

fn algorithm_of(db: &LibraryDb, track_id: &str) -> Option<String> {
    let method = db.analysis_method(track_id).unwrap();
    method.map(|m| m.algorithm_version)
}

#[test]
fn the_method_of_a_track_is_that_of_the_analysis_in_use() {
    let db = LibraryDb::open_in_memory().unwrap();
    db.upsert_track(&sample_track("t1", "One")).unwrap();
    assert_eq!(db.analysis_method("t1").unwrap(), None);

    db.save_analysis("t1", &analysis_by("melody-v1"), None)
        .unwrap();
    assert_eq!(
        db.analysis_method("t1").unwrap(),
        Some(AnalysisMethod {
            algorithm_version: "melody-v1".into(),
            separator_version: "spectral-center-v1".into(),
        })
    );
    db.save_analysis("t1", &analysis_by("melody-v2"), None)
        .unwrap();
    assert_eq!(algorithm_of(&db, "t1").as_deref(), Some("melody-v2"));

    // A track saved again by an import keeps it.
    db.upsert_track(&sample_track("t1", "Renamed")).unwrap();
    assert_eq!(algorithm_of(&db, "t1").as_deref(), Some("melody-v2"));

    let now = "2026-12-25T00:00:00Z";
    let wait = |algorithm| {
        db.save_pending_reanalysis("t1", &analysis_by(algorithm), None, now)
            .unwrap();
        assert_eq!(
            db.analysis_method("t1").unwrap(),
            None,
            "waiting for review"
        );
    };
    wait("melody-v3");
    db.delete_pending_reanalysis("t1").unwrap();
    assert_eq!(algorithm_of(&db, "t1").as_deref(), Some("melody-v2"));
    wait("melody-v3");
    db.publish_pending_reanalysis("t1", ReanalysisPublishMode::ReplaceAllWithAutomatic, now)
        .unwrap();
    assert_eq!(algorithm_of(&db, "t1").as_deref(), Some("melody-v3"));
}

/// Otherwise it would be offered for review after a restart, although it is older.
#[test]
fn a_new_analysis_replaces_one_still_waiting_for_review() {
    let db = LibraryDb::open_in_memory().unwrap();
    db.upsert_track(&sample_track("t1", "One")).unwrap();
    db.save_pending_reanalysis(
        "t1",
        &analysis_by("melody-v1"),
        None,
        "2026-12-25T00:00:00Z",
    )
    .unwrap();
    db.save_analysis("t1", &analysis_by("melody-v2"), None)
        .unwrap();
    assert!(db.get_pending_reanalysis("t1").unwrap().is_none());
    assert_eq!(algorithm_of(&db, "t1").as_deref(), Some("melody-v2"));
}

#[test]
fn a_version_2_library_learns_how_its_tracks_were_analysed() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("v2.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(include_str!("schema_v1.sql")).unwrap();
        // What version 2 added.
        conn.execute_batch(
            "ALTER TABLE attempts ADD COLUMN settings_snapshot_json TEXT;
             CREATE TABLE pending_reanalyses (
                 track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                 result_json TEXT NOT NULL, stem_cache_path TEXT, created_at_utc TEXT NOT NULL);
             CREATE TABLE app_preferences (key TEXT PRIMARY KEY, value_json TEXT NOT NULL);
             PRAGMA user_version = 2;",
        )
        .unwrap();
        for id in ["twice", "damaged", "never"] {
            conn.execute(
                "INSERT INTO tracks VALUES (?1, ?1, 'hash', ?1, 'Singer', 'Album', 10.0, 48000,
                     'WAV', 1, 'ready', NULL)",
                [id],
            )
            .unwrap();
        }
        let json = |algorithm| serde_json::to_string(&analysis_by(algorithm)).unwrap();
        for (id, track, result) in [
            ("a1", "twice", json("melody-v0")),
            ("a2", "damaged", "{\"algorithm_version\":".into()),
            ("a3", "twice", json("melody-v1")),
        ] {
            conn.execute(
                "INSERT INTO analyses VALUES (?1, ?2, ?3, NULL, '2026-12-15T00:00:00Z')",
                [id, track, &result],
            )
            .unwrap();
        }
    }

    // Opening again must not repeat the upgrade.
    for _ in 0..2 {
        let db = LibraryDb::open(&db_path).unwrap();
        assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        assert_eq!(db.list_tracks().unwrap().len(), 3);
        assert_eq!(algorithm_of(&db, "twice").as_deref(), Some("melody-v1"));
        assert_eq!(algorithm_of(&db, "damaged"), None);
        assert_eq!(algorithm_of(&db, "never"), None);
    }
}

// ---- Plan 22: melodies merged when notes could still share an ID ----

/// Notes are edited by ID, so a shared one would change the wrong note.
#[test]
fn a_melody_saved_with_shared_note_ids_is_read_with_separate_ones() {
    let db = LibraryDb::open_in_memory().unwrap();
    db.upsert_track(&sample_track("t1", "One")).unwrap();
    let (_, mut rev) = db
        .save_analysis("t1", &sample_analysis(48_000), None)
        .unwrap();
    let note = rev.notes[0].clone();
    rev.id = "merged".into();
    rev.notes = [1, 2, 2, 3]
        .map(|id| NoteEvent { id, ..note.clone() })
        .to_vec();
    db.save_melody_revision("t1", &rev).unwrap();

    let latest = db.get_latest_melody_revision("t1").unwrap().unwrap();
    let ids: Vec<u64> = latest.notes.iter().map(|n| n.id).collect();
    assert_eq!(ids, [1, 2, 4, 3]);
    let by_id = db.get_melody_revision_by_id("merged").unwrap();
    assert_eq!(by_id, Some(latest));
}

// ---- Plan 37: damaged attempts and presets ----

/// A library with three attempts and three presets, the newest being "3".
fn three_attempts_and_presets(path: &std::path::Path) -> LibraryDb {
    let db = LibraryDb::open(path).unwrap();
    db.upsert_profile(&SingerProfile::new("p1", "Singer A"))
        .unwrap();
    db.upsert_track(&sample_track("t1", "Song 1")).unwrap();
    for id in ["1", "2", "3"] {
        let mut attempt = speed_attempt(id, "rev", 1.0);
        attempt.created_at_utc = format!("2026-12-30T00:00:0{id}Z");
        db.save_attempt(&attempt).unwrap();
        db.save_preset(&PracticePreset {
            id: id.into(),
            profile_id: "p1".into(),
            track_id: "t1".into(),
            name: format!("Loop {id}"),
            loop_start_frame: Some(0),
            loop_end_frame: Some(48_000),
            loop_sample_rate_hz: 48_000,
            loop_enabled: true,
            semitone_shift: 0,
            guide_level: 1.0,
            difficulty: Difficulty::Standard,
            updated_at_utc: attempt.created_at_utc,
        })
        .unwrap();
    }
    db
}

/// The IDs of the attempts or presets that can be read, and how many cannot.
fn read_ids(db: &LibraryDb, table: &str) -> (Vec<String>, usize) {
    if table == "attempts" {
        let (attempts, unreadable) = db.list_attempts("p1", "t1").unwrap();
        (attempts.into_iter().map(|a| a.id).collect(), unreadable)
    } else {
        let (presets, unreadable) = db.list_presets("p1", "t1").unwrap();
        (presets.into_iter().map(|p| p.id).collect(), unreadable)
    }
}

/// Every column that can be damaged alone, by table, and what is written there.
const DAMAGES: [(&str, &[&str], &str); 3] = [
    // Not text, and not a number: no column accepts it.
    (
        "attempts",
        &[
            "id",
            "melody_revision_id",
            "semitone_shift",
            "difficulty",
            "phrase_start_sec",
            "phrase_end_sec",
            "calibrated",
            "completion_status",
            "summary_json",
            "settings_snapshot_json",
            "created_at_utc",
        ],
        "X'FF'",
    ),
    (
        "practice_presets",
        &[
            "id",
            "name",
            "loop_start_frame",
            "loop_end_frame",
            "loop_sample_rate_hz",
            "loop_enabled",
            "semitone_shift",
            "guide_level",
            "difficulty",
            "updated_at_utc",
        ],
        "X'FF'",
    ),
    // Text, as it should be, but cut short.
    (
        "attempts",
        &["summary_json", "settings_snapshot_json"],
        "'{\"overall'",
    ),
];

#[test]
fn a_damaged_row_is_left_out_and_counted() {
    for (table, columns, value) in DAMAGES {
        for column in columns {
            let tmp = TempDir::new().unwrap();
            let path = tmp.path().join("damaged.sqlite");
            let db = three_attempts_and_presets(&path);
            assert_eq!(read_ids(&db, table).1, 0);
            let disk = rusqlite::Connection::open(&path).unwrap();
            let sql = format!("UPDATE {table} SET {column} = {value} WHERE id = '2'");
            assert_eq!(disk.execute(&sql, []).unwrap(), 1);
            let expected = (vec!["3".to_owned(), "1".to_owned()], 1);
            assert_eq!(read_ids(&db, table), expected, "{table}.{column}");

            let sql = format!("SELECT COUNT(*) FROM {table}");
            let kept: i64 = disk.query_row(&sql, [], |r| r.get(0)).unwrap();
            assert_eq!(kept, 3, "{table}.{column}: nothing is deleted");
        }
    }
}

/// When the library itself fails, that is an error and not a number of damaged rows.
#[test]
fn a_failed_query_is_not_taken_for_damaged_rows() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("failing.sqlite");
    let db = three_attempts_and_presets(&path);
    let disk = rusqlite::Connection::open(&path).unwrap();
    // The first fails before any row is read, the second at the first row.
    for sql in [
        "ALTER TABLE {} RENAME COLUMN semitone_shift TO hidden",
        "ALTER TABLE {} RENAME TO gone_{}; \
         CREATE VIEW {} AS SELECT *, abs(-9223372036854775807 - 1) AS semitone_shift \
         FROM gone_{}",
    ] {
        for table in ["attempts", "practice_presets"] {
            disk.execute_batch(&sql.replace("{}", table)).unwrap();
        }
        assert!(db.list_attempts("p1", "t1").is_err(), "{sql}");
        assert!(db.list_presets("p1", "t1").is_err(), "{sql}");
    }
}

fn delete_unreadable(
    db: &LibraryDb,
    table: &str,
    singer: &str,
    track: &str,
) -> Result<(), rusty_voice_library::db::DbError> {
    if table == "attempts" {
        db.delete_unreadable_attempts(singer, track)
    } else {
        db.delete_unreadable_presets(singer, track)
    }
}

/// Plan 41: what can be read is never deleted, nor anything of another singer or track.
#[test]
fn only_damaged_rows_of_that_singer_and_track_are_deleted() {
    for (table, columns, value) in DAMAGES {
        for column in columns {
            let what = format!("{table}.{column}");
            let tmp = TempDir::new().unwrap();
            let path = tmp.path().join("damaged.sqlite");
            let db = three_attempts_and_presets(&path);
            let all = read_ids(&db, table);
            delete_unreadable(&db, table, "p1", "t1").unwrap();
            assert_eq!(read_ids(&db, table), all, "{what}: nothing was damaged");

            let disk = rusqlite::Connection::open(&path).unwrap();
            let sql = format!("UPDATE {table} SET {column} = {value} WHERE id = '2'");
            assert_eq!(disk.execute(&sql, []).unwrap(), 1);
            let readable = vec!["3".to_owned(), "1".to_owned()];
            for (singer, track) in [("p2", "t1"), ("p1", "t2")] {
                delete_unreadable(&db, table, singer, track).unwrap();
                assert_eq!(read_ids(&db, table), (readable.clone(), 1), "{what}");
            }
            delete_unreadable(&db, table, "p1", "t1").unwrap();
            assert_eq!(read_ids(&db, table), (readable, 0), "{what}");
            let sql = format!("SELECT COUNT(*) FROM {table}");
            let kept: i64 = disk.query_row(&sql, [], |r| r.get(0)).unwrap();
            assert_eq!(kept, 2, "{what}");
            let other = DAMAGES.iter().find(|d| d.0 != table).unwrap().0;
            assert_eq!(read_ids(&db, other).0.len(), 3, "{what}: the other table");
        }
    }
}

/// An unknown difficulty is read as Standard, so such a row is not damaged.
#[test]
fn deleting_damaged_rows_is_all_or_nothing_and_spares_what_can_be_read() {
    for (table, damage) in [
        ("attempts", "summary_json = 'damaged'"),
        ("practice_presets", "loop_enabled = 'damaged'"),
    ] {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("damaged.sqlite");
        let db = three_attempts_and_presets(&path);
        let disk = rusqlite::Connection::open(&path).unwrap();
        disk.execute_batch(&format!(
            "UPDATE {table} SET difficulty = 'unknown' WHERE id = '3';
             UPDATE {table} SET {damage} WHERE id != '3';
             CREATE TRIGGER refuse BEFORE DELETE ON {table}
             WHEN (SELECT COUNT(*) FROM {table}) < 3
             BEGIN SELECT RAISE(ABORT, 'refused'); END;"
        ))
        .unwrap();
        let before = (vec!["3".to_owned()], 2);
        assert_eq!(read_ids(&db, table), before);
        assert!(delete_unreadable(&db, table, "p1", "t1").is_err());
        assert_eq!(read_ids(&db, table), before, "{table}: one was refused");

        disk.execute_batch(&format!(
            "DROP TRIGGER refuse; ALTER TABLE {table} RENAME COLUMN difficulty TO hidden;"
        ))
        .unwrap();
        assert!(delete_unreadable(&db, table, "p1", "t1").is_err());
        disk.execute_batch(&format!(
            "ALTER TABLE {table} RENAME COLUMN hidden TO difficulty;"
        ))
        .unwrap();
        assert_eq!(read_ids(&db, table), before, "{table}: a failed query");

        delete_unreadable(&db, table, "p1", "t1").unwrap();
        assert_eq!(read_ids(&db, table), (vec!["3".to_owned()], 0), "{table}");
    }
}

/// Deletes the only note, then merges `misses` analyses that find nothing.
fn deleted_and_missed(db: &LibraryDb, misses: usize) -> Vec<String> {
    db.upsert_track(&sample_track("t1", "One")).unwrap();
    let (stored, rev) = db
        .save_analysis("t1", &sample_analysis(48_000), None)
        .unwrap();
    let mut editor = MelodyEditor::new(rev.notes.clone(), rev.notes.clone());
    assert!(editor.delete_note(rev.notes[0].id));
    let deleted = editor.commit_revision(&stored.id, Some(rev.id), String::new());
    db.save_melody_revision("t1", &deleted).unwrap();
    let mut analyses = vec![stored.id];
    for _ in 0..misses {
        let mut nothing = sample_analysis(48_000);
        nothing.notes.clear();
        db.save_pending_reanalysis("t1", &nothing, None, "")
            .unwrap();
        let mode = ReanalysisPublishMode::MergePreservingUserEdits;
        let merged = db.publish_pending_reanalysis("t1", mode, "").unwrap();
        analyses.push(merged.unwrap().0.id);
    }
    analyses
}

const DAMAGE_FIRST_MELODY: &str = "UPDATE melody_revisions SET notes_json = '{' WHERE rowid = 1";

/// What cannot be read cannot be remembered, but must not stop the rest from being used
/// (Plan 42). It is told, as something may have been removed there (Plan 44).
#[test]
fn removals_are_read_from_earlier_melodies_as_far_as_possible() {
    let removed = |db: &LibraryDb| {
        let latest = db.get_latest_melody_revision("t1").unwrap().unwrap();
        db.removed_before(&latest)
    };
    let note = &sample_analysis(48_000).notes[0];
    let span = [(note.start_sec, note.end_sec)];
    for (damage, expected) in [
        ("", &span[..]),
        ("UPDATE analyses SET result_json = '{' WHERE id = ?1", &[]),
        (
            "UPDATE melody_revisions SET notes_json = '{' WHERE analysis_id = ?1",
            &[],
        ),
    ] {
        // Damage to the first analysis or its melody, then to the one in between.
        for damaged in [0, 1] {
            let tmp = TempDir::new().unwrap();
            let path = tmp.path().join("library.sqlite");
            let db = LibraryDb::open(&path).unwrap();
            let analyses = deleted_and_missed(&db, 2);
            assert_eq!(removed(&db), (span.to_vec(), true));
            if !damage.is_empty() {
                let conn = rusqlite::Connection::open(&path).unwrap();
                conn.execute(damage, [&analyses[damaged]]).unwrap();
                // It has what the first analysis found (Plan 48).
                conn.execute(DAMAGE_FIRST_MELODY, []).unwrap();
            }
            // An analysis that found nothing is no loss.
            let still_known = damaged == 1 && damage.contains("analyses");
            let expected = if still_known { &span[..] } else { expected };
            let expected = (expected.to_vec(), damage.is_empty());
            assert_eq!(removed(&db), expected, "{damage} {damaged}");
        }
    }
}

/// An analysis and its first melody are saved together. Unless a merge kept corrections,
/// that melody has just what the analysis found (Plan 48).
#[test]
fn the_first_melody_has_the_notes_of_a_damaged_analysis() {
    let found = sample_analysis(48_000).notes;
    for (case, damage, expected) in [
        ("only the analysis", "", Some(&found)),
        ("a damaged melody", DAMAGE_FIRST_MELODY, None),
        // Not even though the last melody is uncorrected too.
        (
            "a corrected melody",
            "UPDATE melody_revisions SET user_modified = 1 WHERE rowid = 1",
            None,
        ),
        ("no melody", "DELETE FROM melody_revisions", None),
    ] {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("library.sqlite");
        let db = LibraryDb::open(&path).unwrap();
        for id in ["t0", "t1"] {
            db.upsert_track(&sample_track(id, id)).unwrap();
        }
        let (stored, first) = db
            .save_analysis("t1", &sample_analysis(48_000), None)
            .unwrap();
        // Before Plan 47 a melody could be saved as uncorrected by mistake.
        let mut mistaken = first.clone();
        mistaken.id = "later".into();
        mistaken.notes.clear();
        db.save_melody_revision("t1", &mistaken).unwrap();
        // Another analysis is no help.
        let mut other = sample_analysis(48_000);
        other.notes.clear();
        db.save_analysis("t0", &other, None).unwrap();

        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "UPDATE analyses SET result_json = '{' WHERE id = ?1",
            [&stored.id],
        )
        .unwrap();
        conn.execute_batch(damage).unwrap();
        let notes = db.get_analysis_notes(&stored.id);
        assert_eq!(notes.as_ref().ok(), expected, "{case}");
        assert!(db.get_latest_analysis("t1").is_err(), "the rest is lost");
    }
}

/// The same holds for an analysis that was asked about first (Plan 48).
#[test]
fn a_damaged_analysis_that_replaced_another_is_recovered_unless_corrections_were_kept() {
    use ReanalysisPublishMode::{MergePreservingUserEdits, ReplaceAllWithAutomatic};
    let found = sample_analysis(48_000).notes;
    for (corrected, mode, recovered) in [
        (false, MergePreservingUserEdits, true),
        (true, MergePreservingUserEdits, false),
        (true, ReplaceAllWithAutomatic, true),
    ] {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("library.sqlite");
        let db = LibraryDb::open(&path).unwrap();
        db.upsert_track(&sample_track("t1", "One")).unwrap();
        let mut nothing = sample_analysis(48_000);
        nothing.notes.clear();
        let (stored, rev) = db.save_analysis("t1", &nothing, None).unwrap();
        if corrected {
            let mut editor = MelodyEditor::new(rev.notes.clone(), rev.notes);
            editor.insert_note(9.0, 9.5, 48_000, 60.0).unwrap();
            let edited = editor.commit_revision(&stored.id, Some(rev.id), String::new());
            db.save_melody_revision("t1", &edited).unwrap();
        }
        db.save_pending_reanalysis("t1", &sample_analysis(48_000), None, "")
            .unwrap();
        let (published, _) = db
            .publish_pending_reanalysis("t1", mode, "")
            .unwrap()
            .unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute("UPDATE analyses SET result_json = '{'", [])
            .unwrap();
        let notes = db.get_analysis_notes(&published.id).ok();
        assert_eq!(
            notes,
            recovered.then(|| found.clone()),
            "{corrected} {mode:?}"
        );
    }
}

/// Only the last melody of an analysis shows what was removed from it, so damage to the
/// ones before it loses nothing. One that is gone altogether may have (Plan 44).
#[test]
fn a_melody_that_is_not_needed_may_be_damaged() {
    let note = &sample_analysis(48_000).notes[0];
    let span = vec![(note.start_sec, note.end_sec)];
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("library.sqlite");
    let db = LibraryDb::open(&path).unwrap();
    deleted_and_missed(&db, 1);
    let mut latest = db.get_latest_melody_revision("t1").unwrap().unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(conn.execute(DAMAGE_FIRST_MELODY, []).unwrap(), 1);
    assert_eq!(db.removed_before(&latest), (span, true));

    latest.parent_revision_id = Some("gone".into());
    assert_eq!(db.removed_before(&latest), (vec![], false));
}

/// What was removed from a melody is found through the one it was made from, so that must
/// not be another track's (Plan 43).
#[test]
fn a_published_melody_names_the_one_it_replaces() {
    for mode in [
        ReanalysisPublishMode::MergePreservingUserEdits,
        ReanalysisPublishMode::ReplaceAllWithAutomatic,
    ] {
        let db = LibraryDb::open_in_memory().unwrap();
        for id in ["t1", "t2"] {
            db.upsert_track(&sample_track(id, id)).unwrap();
        }
        let analysis = sample_analysis(48_000);
        let (_, replaced) = db.save_analysis("t1", &analysis, None).unwrap();
        db.save_analysis("t2", &analysis, None).unwrap();
        db.save_pending_reanalysis("t1", &analysis, None, "")
            .unwrap();
        let (_, rev) = db
            .publish_pending_reanalysis("t1", mode, "")
            .unwrap()
            .unwrap();
        assert_eq!(rev.parent_revision_id, Some(replaced.id), "{mode:?}");
    }
}
