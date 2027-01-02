//! End-to-end integration tests covering every mandatory regression and P0
//! acceptance check from `docs/prd/RustyVoice-PRD.md`.

use std::fs;
use std::path::PathBuf;

use rusty_voice_analysis::{
    AnalysisInputMode, AnalysisQueue, MelodyEditor, ReanalysisReview, SongAnalyzer,
};
use rusty_voice_fixtures::{
    replay_simulated_capture, synth_vocal_tone, write_wav_pcm16, write_wav_pcm24,
};
use rusty_voice_library::{
    AttemptRecord, CalibrationRecord, LibraryDb, LibraryFilter, LibrarySort, PracticePreset,
    StemCache, TrackAnalysisStatus, compute_file_sha256, decode_audio_file, filter_and_sort_tracks,
    import_paths, rescan_library,
};
use rusty_voice_scoring::{
    AttemptFault, ConfidenceClass, Difficulty, NoteEvent, OnsetConfig, OnsetVerdict, ScoringConfig,
    SingerProfile, VocalRange, cents_error, compute_fit_summary, compute_range_summary,
    detect_playback_leakage, hz_to_midi, midi_to_hz, parse_note_name, score_onsets, score_phrase,
};
use rusty_voice_transport::{
    AudioSource, DeviceRouteSignature, DeviceTimingModel, LatencyComponents, LoopRegion,
    TransportEngine, estimate_loopback_offset, generate_calibration_signal, resample_mono,
};
use tempfile::TempDir;

#[test]
fn lib_01_and_lib_02_mixed_unicode_folder_corrupt_file_rescan_and_relink() {
    let dir = TempDir::new().unwrap();
    let unicode_sub = dir.path().join("日本語_Vocal_フォルダ");
    fs::create_dir_all(&unicode_sub).unwrap();

    // 16-bit stereo 44.1 kHz WAV
    let wav16_path = unicode_sub.join("track_16bit_44k.wav");
    let tone = synth_vocal_tone(220.0, 1.0, 44_100, 0.4, 0.0);
    let mut stereo = Vec::with_capacity(tone.len() * 2);
    for s in &tone {
        stereo.push(*s);
        stereo.push(*s);
    }
    write_wav_pcm16(&wav16_path, 44_100, 2, &stereo).unwrap();

    // 24-bit mono 48 kHz WAV
    let wav24_path = dir.path().join("track_24bit_48k.wav");
    let tone48 = synth_vocal_tone(261.63, 1.0, 48_000, 0.4, 0.0);
    write_wav_pcm24(&wav24_path, 48_000, 1, &tone48).unwrap();

    // Broken / corrupt audio file
    let broken_path = dir.path().join("broken_song.wav");
    fs::write(&broken_path, b"NOT_A_VALID_RIFF_WAV_PAYLOAD").unwrap();

    // Unrelated document
    let doc_path = dir.path().join("lyrics_notes.txt");
    fs::write(&doc_path, b"Some unrelated text document").unwrap();

    let hash_before = compute_file_sha256(&wav16_path).unwrap();
    let db = LibraryDb::open_in_memory().unwrap();

    let report = import_paths(&db, &[dir.path().to_path_buf()]).unwrap();
    assert_eq!(report.imported.len(), 2, "both valid WAVs must import");
    assert_eq!(report.ignored_unsupported, 1, "txt file must be ignored");
    assert_eq!(
        report.failures.len(),
        1,
        "broken wav must fail individually"
    );

    // Originals stay strictly read-only (hash unchanged).
    assert_eq!(compute_file_sha256(&wav16_path).unwrap(), hash_before);

    // Rescan skips unchanged content.
    let report2 = import_paths(&db, &[dir.path().to_path_buf()]).unwrap();
    assert_eq!(report2.imported.len(), 0);
    assert_eq!(report2.skipped_unchanged, 2);

    // Simulate missing file & relink without losing practice history.
    let track = db
        .find_track_by_path(&wav16_path.to_string_lossy())
        .unwrap()
        .unwrap();
    let moved_path = dir.path().join("relocated_track.wav");
    fs::rename(&wav16_path, &moved_path).unwrap();

    let (avail, missing) = rescan_library(&db).unwrap();
    assert_eq!(avail, 1);
    assert_eq!(missing, 1);
    assert!(!db.get_track(&track.id).unwrap().unwrap().available);

    assert!(
        db.relink_track(&track.id, &moved_path.to_string_lossy())
            .unwrap()
    );
    assert!(db.get_track(&track.id).unwrap().unwrap().available);

    // Decode 24-bit WAV cleanly via Symphonia.
    let dec24 = decode_audio_file(&wav24_path).unwrap();
    assert_eq!(dec24.sample_rate_hz, 48_000);
    assert!(!dec24.stereo_interleaved.is_empty());
}

#[test]
fn aud_03_and_pra_01_calibrated_end_to_end_replay_and_loop_generation_isolation() {
    let play_sr = 44_100_u32;
    let cap_sr = 48_000_u32;
    let known_delay_sec = 0.055; // 55 ms device loopback delay

    // 1. Calibrate device pair (44.1k out / 48k in) with known 55 ms delay.
    let probe = generate_calibration_signal(play_sr);
    let resampled_probe = resample_mono(&probe.samples, play_sr, cap_sr);
    let delay_cap_frames = (known_delay_sec * f64::from(cap_sr)).round() as usize;
    let mut loopback_cap = vec![0.0_f32; delay_cap_frames];
    loopback_cap.extend_from_slice(&resampled_probe);

    let cal_res = estimate_loopback_offset(&probe, &loopback_cap, cap_sr);
    assert!(
        cal_res.accepted,
        "calibration must succeed: {}",
        cal_res.reason
    );
    assert!((cal_res.measured_offset_ms - 55.0).abs() < 2.0);

    let sig = DeviceRouteSignature {
        input_device_id: "in:usb-mic".into(),
        input_channel: 0,
        output_device_id: "out:wired-hp".into(),
        input_sample_rate_hz: cap_sr,
        output_sample_rate_hz: play_sr,
        input_buffer_frames: Some(256),
        output_buffer_frames: Some(256),
        route_description: "wired".into(),
    };

    // Persist calibration in SQLite and verify route change invalidation.
    let db = LibraryDb::open_in_memory().unwrap();
    db.save_calibration(&CalibrationRecord {
        signature: sig.clone(),
        measured_offset_sec: cal_res.measured_offset_sec,
        manual_offset_sec: 0.0,
        calibrated_at_utc: "2026-12-15T00:00:00Z".into(),
    })
    .unwrap();
    let loaded_cal = db
        .load_calibration(&sig)
        .unwrap()
        .expect("saved calibration");

    let mut timing = DeviceTimingModel::new(sig.clone(), LatencyComponents::default());
    assert!(timing.apply_saved_calibration(
        &loaded_cal.signature,
        loaded_cal.measured_offset_sec,
        loaded_cal.manual_offset_sec
    ));
    timing.set_anchor(0, 0.0);

    // 2. Build a 4-second melody: A3 (0.5..2.0s) then C4 (2.2..3.7s).
    let target_notes = vec![
        NoteEvent::new(1, 0.5, 2.0, play_sr, 57.0, ConfidenceClass::Reliable, 0.95),
        NoteEvent::new(2, 2.2, 3.7, play_sr, 60.0, ConfidenceClass::Reliable, 0.95),
    ];

    // 3. Simulate an in-tune singer singing those exact notes, captured with 55 ms latency at 48 kHz.
    let total_frames = (4.2 * f64::from(play_sr)) as usize;
    let mut singer_pcm = vec![0.0_f32; total_frames];
    let n1 = synth_vocal_tone(220.0, 1.5, play_sr, 0.45, 0.0);
    let n2 = synth_vocal_tone(261.6256, 1.5, play_sr, 0.45, 0.0);
    let o1 = (0.5 * f64::from(play_sr)) as usize;
    let o2 = (2.2 * f64::from(play_sr)) as usize;
    singer_pcm[o1..o1 + n1.len()].copy_from_slice(&n1);
    singer_pcm[o2..o2 + n2.len()].copy_from_slice(&n2);

    let samples = replay_simulated_capture(&singer_pcm, play_sr, cap_sr, known_delay_sec, &timing);
    let summary = score_phrase(
        &target_notes,
        &samples,
        ScoringConfig {
            difficulty: Difficulty::Standard,
            semitone_shift: 0,
            phrase_window_sec: None,
        },
        &[],
    );

    assert!(
        summary.pitch_accuracy.unwrap() > 0.95,
        "expected >95% pitch accuracy after calibration, got {:?}",
        summary.pitch_accuracy
    );
    assert!(
        summary.coverage.unwrap() > 0.90,
        "expected >90% coverage after calibration, got {:?}",
        summary.coverage
    );
    assert!(
        summary.overall_score.unwrap() > 88.0,
        "expected high overall score, got {:?}",
        summary.overall_score
    );

    // 4. Verify playback leakage detection during listen-only test.
    assert!(detect_playback_leakage(&target_notes, &samples, 0));

    // 5. Verify route/sample-rate change invalidates calibration (AUD-03 / Section 9).
    let mut changed_sig = sig;
    changed_sig.output_sample_rate_hz = 48_000;
    assert!(db.load_calibration(&changed_sig).unwrap().is_none());
    assert!(!timing.apply_saved_calibration(&changed_sig, 0.055, 0.0));
}

#[test]
fn ana_01_to_04_and_his_01_full_journey_revisions_presets_cache_and_privacy() {
    let tmp = TempDir::new().unwrap();
    let db = LibraryDb::open(&tmp.path().join("rv.sqlite")).unwrap();
    let cache = StemCache::open(tmp.path().join("stems"), 64 * 1024 * 1024).unwrap();

    // Create a stereo full mix: 1.0s panned guitar intro + 3.0s centered A3 + 2.5s centered D4.
    let sr = 48_000_u32;
    let frames = (6.8 * f64::from(sr)) as usize;
    let mut stereo = vec![0.0_f32; frames * 2];
    let a3 = synth_vocal_tone(220.0, 3.0, sr, 0.45, 35.0); // with vibrato!
    let d4 = synth_vocal_tone(293.66, 2.5, sr, 0.45, 0.0);

    for i in 0..frames {
        let t = i as f64 / f64::from(sr);
        if t < 1.0 {
            // Panned intro guitar
            stereo[i * 2] = (2.0 * std::f64::consts::PI * 330.0 * t).sin() as f32 * 0.35;
            stereo[i * 2 + 1] = (2.0 * std::f64::consts::PI * 495.0 * t).sin() as f32 * 0.35;
        }
    }
    let s1 = (1.1 * f64::from(sr)) as usize;
    for (k, &v) in a3.iter().enumerate() {
        stereo[(s1 + k) * 2] = v;
        stereo[(s1 + k) * 2 + 1] = v;
    }
    let s2 = (4.2 * f64::from(sr)) as usize;
    for (k, &v) in d4.iter().enumerate() {
        stereo[(s2 + k) * 2] = v;
        stereo[(s2 + k) * 2 + 1] = v;
    }

    let wav_path = tmp.path().join("full_mix.wav");
    write_wav_pcm16(&wav_path, sr, 2, &stereo).unwrap();

    let rep = import_paths(&db, std::slice::from_ref(&wav_path)).unwrap();
    let track = &rep.imported[0];

    let analyzer = SongAnalyzer::default();
    let (analysis, stems) =
        analyzer.analyze_stereo(&stereo, sr, AnalysisInputMode::FullMix, |_| {});
    let stems = stems.expect("full mix should generate aligned stems");
    let stem_path = cache.save_stems(&track.content_hash, &stems).unwrap();
    let (stored, rev1) = db
        .save_analysis(&track.id, &analysis, Some(&stem_path.to_string_lossy()))
        .unwrap();

    // Range & Fit with manual profile A2..C4 (PRO-01, no mic needed).
    let mut profile = SingerProfile::new("prof-1", "Alex");
    let range = VocalRange::new(
        parse_note_name("A2").unwrap(),
        parse_note_name("C4").unwrap(),
    )
    .unwrap();
    profile.set_comfortable_range(range, Some("2026-12-15T00:00:00Z".into()));
    // Single outlier never expands comfortable range (PRO-01).
    profile.record_observed_pitch(80.0);
    assert_eq!(profile.comfortable_range, Some(range));
    assert_eq!(profile.observed_range.unwrap().high_midi, 80.0);
    db.upsert_profile(&profile).unwrap();

    // Save an attempt referencing rev1.
    let sum1 = score_phrase(&rev1.notes, &[], ScoringConfig::default(), &[]);
    db.save_attempt(&AttemptRecord {
        id: "att-1".into(),
        profile_id: profile.id.clone(),
        track_id: track.id.clone(),
        melody_revision_id: rev1.id.clone(),
        semitone_shift: -2,
        difficulty: Difficulty::Standard,
        phrase_start_sec: Some(1.0),
        phrase_end_sec: Some(4.0),
        calibrated: true,
        completion_status: "completed".into(),
        summary: sum1,
        settings_snapshot: Default::default(),
        created_at_utc: "2026-12-15T00:01:00Z".into(),
    })
    .unwrap();

    // Edit melody (ANA-04), save rev2, verify rev1 attempt retains original reference revision!
    let mut editor = MelodyEditor::new(analysis.notes.clone(), rev1.notes.clone());
    let first_id = editor.notes()[0].id;
    assert!(editor.move_note_pitch(first_id, 58.0));
    let rev2 = editor.commit_revision(
        &stored.id,
        Some(rev1.id.clone()),
        "2026-12-15T00:02:00Z".into(),
    );
    db.save_melody_revision(&track.id, &rev2).unwrap();

    let (saved_attempts, _) = db.list_attempts(&profile.id, &track.id).unwrap();
    assert_eq!(saved_attempts[0].melody_revision_id, rev1.id);
    assert_ne!(
        db.get_latest_melody_revision(&track.id)
            .unwrap()
            .unwrap()
            .id,
        rev1.id
    );

    // Reanalysis review protects user edits (ANA-04).
    let review = ReanalysisReview::prepare(&rev2, &analysis.notes, &[], analysis.notes.clone());
    assert!(review.requires_user_confirmation);

    // Save loop preset and reopen (PRA-04).
    let preset = PracticePreset {
        id: "pre-1".into(),
        profile_id: profile.id.clone(),
        track_id: track.id.clone(),
        name: "Chorus".into(),
        loop_start_frame: Some(48_000),
        loop_end_frame: Some(192_000),
        loop_sample_rate_hz: sr,
        loop_enabled: true,
        semitone_shift: -2,
        guide_level: 0.3,
        difficulty: Difficulty::Standard,
        updated_at_utc: "2026-12-15T00:03:00Z".into(),
    };
    db.save_preset(&preset).unwrap();
    assert_eq!(db.list_presets(&profile.id, &track.id).unwrap().0.len(), 1);

    // Clear disposable stem cache: melody edits and practice history MUST survive (Section 8).
    assert!(cache.clear().unwrap() >= 1);
    assert!(
        db.get_latest_melody_revision(&track.id)
            .unwrap()
            .unwrap()
            .user_modified
    );
    assert_eq!(db.list_attempts(&profile.id, &track.id).unwrap().0.len(), 1);

    // Diagnostics export redacts file paths by default (Section 8).
    let diag = db.export_redacted_diagnostics().unwrap();
    assert!(!diag.contains("full_mix.wav"));
    assert!(diag.contains("<redacted:"));

    // Library search/filter (LIB-04) & fit computation.
    let rs = compute_range_summary(&rev2.notes);
    assert!(rs.reliable_duration_sec >= 4.0);
    let fit = compute_fit_summary(&rev2.notes, range);
    assert!(fit.suggested.is_some());
    let item = rusty_voice_library::TrackListItem {
        track: db.get_track(&track.id).unwrap().unwrap(),
        range_summary: Some(rs),
        fit_summary: Some(fit),
        outdated: None,
    };
    let filtered = filter_and_sort_tracks(
        &[item],
        &LibraryFilter {
            search_query: "full_mix".into(),
            status_filter: Some(TrackAnalysisStatus::Ready),
            only_available: true,
            ..Default::default()
        },
        LibrarySort::BestFitDesc,
    );
    assert_eq!(filtered.len(), 1);

    // Transport PRA-02 & PRA-03: verify stems + transposition + return to 0.
    let mut src = AudioSource::from_stereo(sr, stereo);
    src.vocal_stem_mono = Some(stems.vocal_mono);
    src.accompaniment_stereo = Some(stems.accompaniment_stereo);
    assert!(src.has_aligned_stems());
    let mut transport = TransportEngine::new();
    transport.load_source(src);
    transport.set_loop_region(Some(LoopRegion::from_seconds(1.0, 3.0, sr, true)));
    transport.set_semitone_shift(2);
    assert_eq!(transport.semitone_shift(), 2);
    transport.set_semitone_shift(0);
    assert_eq!(transport.pitch_shifter_delay_sec(sr), 0.0);

    // Sanity check queue persistence across restart (LIB-03).
    let mut q = AnalysisQueue::new(2);
    q.enqueue(&track.id, &track.title, AnalysisInputMode::FullMix, 5);
    let claimed = q.claim_next_pending().unwrap();
    db.persist_queue_job(&claimed).unwrap();
    let recovered = db.load_pending_queue_jobs().unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        recovered[0].state,
        rusty_voice_analysis::AnalysisJobState::Pending
    );

    // Sanity check mandatory math & faults.
    assert!((hz_to_midi(220.0).unwrap() - 57.0).abs() < 1e-9);
    assert!((midi_to_hz(57.0) - 220.0).abs() < 1e-9);
    assert!((cents_error(220.0, 440.0).unwrap() - (-1200.0)).abs() < 1e-9);
    let faulted = score_phrase(
        &rev2.notes,
        &[],
        ScoringConfig::default(),
        &[AttemptFault::DeviceLoss],
    );
    assert!(faulted.incomplete);

    let _unused: PathBuf = wav_path;
}

#[test]
fn cross_crate_replay_with_drift_non_vocal_spans_and_separate_loop_generations() {
    let play_sr = 44_100_u32;
    let cap_sr = 48_000_u32;
    let sig = DeviceRouteSignature {
        input_device_id: "in:usb-mic".into(),
        input_channel: 0,
        output_device_id: "out:wired-hp".into(),
        input_sample_rate_hz: cap_sr,
        output_sample_rate_hz: play_sr,
        input_buffer_frames: Some(256),
        output_buffer_frames: Some(256),
        route_description: "wired".into(),
    };
    let mut timing = DeviceTimingModel::new(sig.clone(), LatencyComponents::default());
    assert!(timing.apply_saved_calibration(&sig, 0.045, 0.0));
    timing.set_anchor(0, 0.0);

    // Feed clock pairs with +80 ppm drift + ±3 ms callback jitter across 3 minutes.
    for sec in (2..=180).step_by(2) {
        let jitter_sec = if sec % 4 == 0 { 0.003 } else { -0.003 };
        let cap_frame = ((sec as f64 + jitter_sec) * f64::from(cap_sr) * 1.00008).round() as i64;
        timing.observe_clock_pair(cap_frame, sec as f64);
    }

    // Two notes separated by a non-vocal rest (0.5..1.8s A3, 1.8..2.6s rest, 2.6..3.8s C4).
    let notes = vec![
        NoteEvent::new(1, 0.5, 1.8, play_sr, 57.0, ConfidenceClass::Reliable, 0.95),
        NoteEvent::new(2, 2.6, 3.8, play_sr, 60.0, ConfidenceClass::Reliable, 0.95),
    ];

    // Loop generation 1: singer hits A3 cleanly, stays silent during rest, misses C4 flat.
    let mut pass1 = vec![0.0_f32; (4.0 * f64::from(play_sr)) as usize];
    let n1 = synth_vocal_tone(220.0, 1.3, play_sr, 0.45, 0.0);
    let n2_flat = synth_vocal_tone(midi_to_hz(58.5), 1.2, play_sr, 0.45, 0.0);
    let o1 = (0.5 * f64::from(play_sr)) as usize;
    let o2 = (2.6 * f64::from(play_sr)) as usize;
    pass1[o1..o1 + n1.len()].copy_from_slice(&n1);
    pass1[o2..o2 + n2_flat.len()].copy_from_slice(&n2_flat);

    // Loop generation 2: singer hits both A3 and C4 accurately.
    let mut pass2 = vec![0.0_f32; (4.0 * f64::from(play_sr)) as usize];
    let n2_good = synth_vocal_tone(261.6256, 1.2, play_sr, 0.45, 0.0);
    pass2[o1..o1 + n1.len()].copy_from_slice(&n1);
    pass2[o2..o2 + n2_good.len()].copy_from_slice(&n2_good);

    let mut t_gen = timing.clone();
    t_gen.set_anchor(0, 0.0);
    let s1 = replay_simulated_capture(&pass1, play_sr, cap_sr, 0.045, &t_gen);
    let sum1 = score_phrase(&notes, &s1, ScoringConfig::default(), &[]);

    let s2 = replay_simulated_capture(&pass2, play_sr, cap_sr, 0.045, &t_gen);
    let sum2 = score_phrase(&notes, &s2, ScoringConfig::default(), &[]);

    assert!(
        sum1.pitch_accuracy.unwrap() < 0.70,
        "pass 1 should reflect flat second note"
    );
    assert!(
        sum2.pitch_accuracy.unwrap() > 0.92,
        "pass 2 must be scored independently of pass 1 (got {:?})",
        sum2.pitch_accuracy
    );
}

/// Plan 8 Task 4: a singer following 70% playback sings in real time; scoring
/// must see song time, so coverage stays proportional rather than inflated.
#[test]
fn slowed_replay_scores_sung_target_at_seventy_percent() {
    let speed = 0.7;
    let play_sr = 44_100_u32;
    let cap_sr = 48_000_u32;
    let delay_sec = 0.055;
    let sig = DeviceRouteSignature {
        input_device_id: "usb-mic".into(),
        input_channel: 0,
        output_device_id: "wired-hp".into(),
        input_sample_rate_hz: cap_sr,
        output_sample_rate_hz: play_sr,
        input_buffer_frames: Some(256),
        output_buffer_frames: Some(256),
        route_description: "wired".into(),
    };
    let mut timing = DeviceTimingModel::new(sig.clone(), LatencyComponents::default());
    assert!(timing.apply_saved_calibration(&sig, delay_sec, 0.0));
    timing.set_playback_speed(speed);
    timing.set_anchor(0, 0.0);

    // Song-time targets: A3 (0.5..2.0 s) then C4 (2.2..3.7 s).
    let target_notes = vec![
        NoteEvent::new(1, 0.5, 2.0, play_sr, 57.0, ConfidenceClass::Reliable, 0.95),
        NoteEvent::new(2, 2.2, 3.7, play_sr, 60.0, ConfidenceClass::Reliable, 0.95),
    ];
    let config = ScoringConfig {
        difficulty: Difficulty::Standard,
        semitone_shift: 0,
        phrase_window_sec: None,
    };

    // The singer hears each note at real time song/speed and sings `fraction` of it.
    let sing = |fraction: f64| {
        let total_frames = (4.2 / speed * f64::from(play_sr)) as usize;
        let mut pcm = vec![0.0_f32; total_frames];
        for (start, end, hz) in [(0.5, 2.0, 220.0), (2.2, 3.7, 261.6256)] {
            let real_len = (end - start) * fraction / speed;
            let tone = synth_vocal_tone(hz, real_len, play_sr, 0.45, 0.0);
            let onset = (start / speed * f64::from(play_sr)) as usize;
            pcm[onset..onset + tone.len()].copy_from_slice(&tone);
        }
        let samples = replay_simulated_capture(&pcm, play_sr, cap_sr, delay_sec, &timing);
        score_phrase(&target_notes, &samples, config, &[])
    };

    let full = sing(1.0);
    assert!(
        full.pitch_accuracy.unwrap() > 0.95,
        "accuracy at 70%: {:?}",
        full.pitch_accuracy
    );
    let full_coverage = full.coverage.unwrap();
    assert!(
        full_coverage > 0.90 && full_coverage <= 1.0,
        "coverage at 70%: {full_coverage}"
    );
    assert!(
        full.overall_score.unwrap() > 88.0,
        "{:?}",
        full.overall_score
    );

    // Half of each note sung: real-time sample durations would inflate this to ~0.71.
    let half_coverage = sing(0.5).coverage.unwrap();
    assert!(
        (0.42..=0.56).contains(&half_coverage),
        "half-sung coverage at 70% should be ~0.5, got {half_coverage}"
    );
}

/// Replays a singer entering two phrases `entry_delay_real_sec` after each target
/// start, through delayed 44.1 → 48 kHz capture and the live tracker, at `speed`.
fn replay_entries(
    speed: f64,
    entry_delay_real_sec: f64,
    phrases: &[(f64, f64, f64, f64)],
) -> (
    rusty_voice_scoring::PhraseScoreSummary,
    rusty_voice_scoring::OnsetSummary,
) {
    let play_sr = 44_100_u32;
    let cap_sr = 48_000_u32;
    let delay_sec = 0.055;
    let sig = DeviceRouteSignature {
        input_device_id: "usb-mic".into(),
        input_channel: 0,
        output_device_id: "wired-hp".into(),
        input_sample_rate_hz: cap_sr,
        output_sample_rate_hz: play_sr,
        input_buffer_frames: Some(256),
        output_buffer_frames: Some(256),
        route_description: "wired".into(),
    };
    let mut timing = DeviceTimingModel::new(sig.clone(), LatencyComponents::default());
    assert!(timing.apply_saved_calibration(&sig, delay_sec, 0.0));
    timing.set_playback_speed(speed);
    timing.set_anchor(0, 0.0);

    let target_notes: Vec<NoteEvent> = phrases
        .iter()
        .enumerate()
        .map(|(i, &(start, end, midi, _))| {
            NoteEvent::new(
                i as u64 + 1,
                start,
                end,
                play_sr,
                midi,
                ConfidenceClass::Reliable,
                0.95,
            )
        })
        .collect();

    let total_frames = (4.4 / speed * f64::from(play_sr)) as usize;
    let mut pcm = vec![0.0_f32; total_frames];
    for &(start, end, _, hz) in phrases {
        let real_start = start / speed + entry_delay_real_sec;
        let real_len = end / speed - real_start;
        let tone = synth_vocal_tone(hz, real_len, play_sr, 0.45, 0.0);
        let onset = (real_start * f64::from(play_sr)) as usize;
        pcm[onset..onset + tone.len()].copy_from_slice(&tone);
    }
    let samples = replay_simulated_capture(&pcm, play_sr, cap_sr, delay_sec, &timing);

    let pitch = score_phrase(&target_notes, &samples, ScoringConfig::default(), &[]);
    let onsets = score_onsets(
        &target_notes,
        &samples,
        OnsetConfig {
            difficulty: Difficulty::Standard,
            semitone_shift: 0,
            playback_speed: speed,
            calibrated: true,
            phrase_window_sec: None,
        },
    )
    .expect("two phrase entries in scope");
    (pitch, onsets)
}

/// Two phrase entries after a 400 ms rest: A3 (0.5..2.0 s) and C4 (2.4..3.9 s),
/// as `(start_sec, end_sec, midi, hz)`.
const TWO_PHRASES: [(f64, f64, f64, f64); 2] =
    [(0.5, 2.0, 57.0, 220.0), (2.4, 3.9, 60.0, 261.6256)];

#[test]
fn delayed_capture_replay_reports_late_entries() {
    for speed in [1.0, 0.7] {
        let (on_time_pitch, on_time) = replay_entries(speed, 0.0, &TWO_PHRASES);
        assert_eq!(on_time.judged, 2, "on-time entries at {speed}: {on_time:?}");
        assert_eq!(
            on_time.on_time, 2,
            "on-time entries at {speed}: {on_time:?}"
        );
        assert!(on_time_pitch.overall_score.unwrap() > 80.0);

        let (late_pitch, late) = replay_entries(speed, 0.150, &TWO_PHRASES);
        assert_eq!(late.judged, 2, "late entries at {speed}: {late:?}");
        for entry in &late.entries {
            assert_eq!(entry.verdict, OnsetVerdict::Late, "at {speed}: {entry:?}");
            let offset = entry.offset_ms.unwrap();
            assert!(
                (offset - 150.0).abs() <= 20.0,
                "late entry at {speed} should read 150 ms real time, got {offset}"
            );
        }
        // Timing feedback stays separate: the late but in-tune pass keeps a good pitch score.
        assert!(
            late_pitch.overall_score.unwrap() > 80.0,
            "pitch score at {speed}: {:?}",
            late_pitch.overall_score
        );
    }
}

/// The song is analysed here, as the analysis sets when its notes start. At half
/// speed an error there counts twice, and `Advanced` allows 50 ms.
#[test]
fn an_entry_on_time_reads_on_time_against_an_analysed_song_at_half_speed() {
    let (sr, speed, start_sec) = (48_000_u32, 0.5, 1.0);
    let place = |tone: &[f32], at_sec: f64, length_sec: f64| {
        let mut pcm = vec![0.0_f32; (length_sec * f64::from(sr)) as usize];
        let at = (at_sec * f64::from(sr)).round() as usize;
        pcm[at..at + tone.len()].copy_from_slice(tone);
        pcm
    };
    let signature = DeviceRouteSignature {
        input_device_id: "usb-mic".into(),
        input_channel: 0,
        output_device_id: "wired-hp".into(),
        input_sample_rate_hz: sr,
        output_sample_rate_hz: sr,
        input_buffer_frames: Some(256),
        output_buffer_frames: Some(256),
        route_description: "wired".into(),
    };
    let mut timing = DeviceTimingModel::new(signature, LatencyComponents::default());
    timing.set_playback_speed(speed);
    timing.set_anchor(0, 0.0);

    for hz in [147.0, 440.0] {
        // A voice in the middle, with hiss at the sides.
        let mut noise = 7_u32;
        let mut hiss = || {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0.1 * ((noise >> 16) as f32 / 65_536.0 - 0.5)
        };
        let voice = synth_vocal_tone(hz, 1.0, sr, 0.45, 0.0);
        let song: Vec<f32> = place(&voice, start_sec, 2.5)
            .iter()
            .flat_map(|&v| [v + hiss(), v + hiss()])
            .collect();
        let (analysis, _) =
            SongAnalyzer::default().analyze_stereo(&song, sr, AnalysisInputMode::FullMix, |_| {});

        let sung = synth_vocal_tone(hz, 1.0 / speed, sr, 0.45, 0.0);
        let singing = place(&sung, start_sec / speed, 2.5 / speed);
        let samples = replay_simulated_capture(&singing, sr, sr, 0.0, &timing);
        let entry = &score_onsets(
            &analysis.notes,
            &samples,
            OnsetConfig {
                difficulty: Difficulty::Advanced,
                semitone_shift: 0,
                playback_speed: speed,
                calibrated: true,
                phrase_window_sec: None,
            },
        )
        .expect("the analysed phrase has an entry")
        .entries[0];
        assert_eq!(entry.verdict, OnsetVerdict::OnTime, "{hz} Hz: {entry:?}");
    }
}

/// A teacher's recorded guide, low and with audible hiss, is a melody to be scored
/// against: one note, and rests where nobody sings.
#[test]
fn singing_with_a_low_isolated_guide_is_scored() {
    let sr = 48_000_u32;
    for hz in [98.0, 147.0, 220.0] {
        let mut recording = vec![0.0_f32; 3 * sr as usize];
        let guide = synth_vocal_tone(hz, 1.0, sr, 0.4, 0.0);
        recording[sr as usize..2 * sr as usize].copy_from_slice(&guide);
        let mut noise = 7_u32;
        let song: Vec<f32> = recording
            .iter()
            .flat_map(|&v| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                [v + 0.05 * ((noise >> 16) as f32 / 65_536.0 - 0.5); 2]
            })
            .collect();
        let mode = AnalysisInputMode::IsolatedVocal;
        let (analysis, _) = SongAnalyzer::default().analyze_stereo(&song, sr, mode, |_| {});
        assert_eq!(analysis.notes.len(), 1, "{hz} Hz: {:?}", analysis.notes);

        let signature = DeviceRouteSignature {
            input_device_id: "usb-mic".into(),
            input_channel: 0,
            output_device_id: "wired-hp".into(),
            input_sample_rate_hz: sr,
            output_sample_rate_hz: sr,
            input_buffer_frames: Some(256),
            output_buffer_frames: Some(256),
            route_description: "wired".into(),
        };
        let mut timing = DeviceTimingModel::new(signature, LatencyComponents::default());
        timing.set_anchor(0, 0.0);
        let samples = replay_simulated_capture(&recording, sr, sr, 0.0, &timing);
        let summary = score_phrase(&analysis.notes, &samples, ScoringConfig::default(), &[]);
        assert!(
            summary.overall_score.is_some_and(|score| score > 95.0),
            "{hz} Hz: {:?}",
            summary.overall_score
        );
    }
}

#[test]
fn entry_after_short_rest_is_judged_in_replay() {
    // A 200 ms rest after a phrase sung to its end: the tracker's voicing tail
    // must not make the next entry unjudgeable.
    let phrases = [(0.5, 2.0, 57.0, 220.0), (2.2, 3.7, 60.0, 261.6256)];
    for speed in [1.0, 0.7] {
        let (_, timing) = replay_entries(speed, 0.0, &phrases);
        let second = timing.entries.iter().find(|e| e.note_id == 2).unwrap();
        assert_eq!(
            second.verdict,
            OnsetVerdict::OnTime,
            "entry after a 200 ms rest at {speed}: {second:?}"
        );
    }
}
