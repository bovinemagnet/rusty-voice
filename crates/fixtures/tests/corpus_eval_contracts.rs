//! Integration tests proving `evaluate_corpus_manifest` rejects fake/text files,
//! hash mismatches, and empty annotations, and genuinely decodes, runs `SongAnalyzer`,
//! computes PRD Section 9 metrics, and evaluates release gates (Plan 3, Issue 4).

use std::fs;
use std::sync::atomic::AtomicBool;

use rusty_voice_analysis::{
    AnnotatedFrame, CorpusCategory, CorpusManifest, CorpusSplit, CorpusTrackEntry,
    ExpectedSustainedRange, SegmentationConfig, SeparatedStems, SeparationError, SongAnalyzer,
    VocalSeparator,
};
use rusty_voice_fixtures::corpus_eval::{
    EvalCorpusArgs, evaluate_corpus_manifest, evaluate_corpus_manifest_with,
    evaluate_with_optional_separator, parse_eval_corpus_args,
};
use rusty_voice_fixtures::{synth_vocal_tone, write_wav_pcm16};
use rusty_voice_library::compute_file_sha256;
use tempfile::TempDir;

fn write_manifest(dir: &TempDir, manifest: &CorpusManifest) -> std::path::PathBuf {
    let p = dir.path().join("manifest.json");
    fs::write(&p, serde_json::to_string_pretty(manifest).unwrap()).unwrap();
    p
}

fn sample_annotations() -> Vec<AnnotatedFrame> {
    let mut anns = Vec::new();
    // 0.0..0.9s: non-vocal rest/intro
    for i in 0..10 {
        anns.push(AnnotatedFrame {
            time_sec: 0.1 + i as f64 * 0.08,
            lead_midi: None,
            non_vocal: true,
        });
    }
    // 1.2..2.8s: centered A3 (MIDI 57.0)
    for i in 0..16 {
        anns.push(AnnotatedFrame {
            time_sec: 1.2 + i as f64 * 0.1,
            lead_midi: Some(57.0),
            non_vocal: false,
        });
    }
    anns
}

#[test]
fn corpus_evaluator_rejects_text_file_named_wav_wrong_hash_and_empty_annotations() {
    let tmp = TempDir::new().unwrap();
    let fake_wav = tmp.path().join("disguised.wav");
    fs::write(&fake_wav, b"This is plain text pretending to be a WAV file").unwrap();
    let real_hash = compute_file_sha256(&fake_wav).unwrap();

    // 1. Empty annotations MUST fail!
    let empty_ann = CorpusManifest {
        schema_version: 1,
        description: "empty annotations".into(),
        tracks: vec![CorpusTrackEntry {
            id: "t1".into(),
            singer_id: "s1".into(),
            audio_rel_path: "disguised.wav".into(),
            sha256: real_hash.clone(),
            license: "CC0".into(),
            provenance: "synthetic".into(),
            split: CorpusSplit::Evaluation,
            category: CorpusCategory::IsolatedVocal,
            expected_sustained_range: None,
            annotations: Vec::new(),
        }],
    };
    let err_empty = evaluate_corpus_manifest(&write_manifest(&tmp, &empty_ann)).unwrap_err();
    assert!(
        err_empty.contains("empty annotations"),
        "expected empty annotations failure, got: {err_empty}"
    );

    // 2. Wrong SHA-256 hash MUST fail!
    let wrong_hash = CorpusManifest {
        schema_version: 1,
        description: "wrong hash".into(),
        tracks: vec![CorpusTrackEntry {
            id: "t1".into(),
            singer_id: "s1".into(),
            audio_rel_path: "disguised.wav".into(),
            sha256: "0".repeat(64),
            license: "CC0".into(),
            provenance: "synthetic".into(),
            split: CorpusSplit::Evaluation,
            category: CorpusCategory::IsolatedVocal,
            expected_sustained_range: None,
            annotations: sample_annotations(),
        }],
    };
    let err_hash = evaluate_corpus_manifest(&write_manifest(&tmp, &wrong_hash)).unwrap_err();
    assert!(
        err_hash.contains("SHA-256 mismatch"),
        "expected SHA-256 mismatch error, got: {err_hash}"
    );

    // 3. Valid hash on a text file named `.wav` MUST fail Symphonia decoding!
    let text_wav = CorpusManifest {
        schema_version: 1,
        description: "text disguised as wav".into(),
        tracks: vec![CorpusTrackEntry {
            id: "t1".into(),
            singer_id: "s1".into(),
            audio_rel_path: "disguised.wav".into(),
            sha256: real_hash,
            license: "CC0".into(),
            provenance: "synthetic".into(),
            split: CorpusSplit::Evaluation,
            category: CorpusCategory::IsolatedVocal,
            expected_sustained_range: None,
            annotations: sample_annotations(),
        }],
    };
    let err_decode = evaluate_corpus_manifest(&write_manifest(&tmp, &text_wav)).unwrap_err();
    assert!(
        err_decode.contains("failed to decode audio"),
        "expected decode error on text .wav file, got: {err_decode}"
    );
}

#[test]
fn corpus_evaluator_decodes_runs_analyzer_computes_metrics_and_flags_small_corpus_gate() {
    let tmp = TempDir::new().unwrap();
    let sr = 48_000_u32;
    let total_frames = sr as usize * 3;
    let mut stereo = vec![0.0_f32; total_frames * 2];

    // 0.0..1.0s: silent/non-vocal; 1.0..3.0s: vocal A3 (220 Hz)
    let a3 = synth_vocal_tone(220.0, 2.0, sr, 0.45, 0.0);
    let offset = sr as usize;
    for (i, &v) in a3.iter().enumerate() {
        stereo[(offset + i) * 2] = v;
        stereo[(offset + i) * 2 + 1] = v;
    }

    let wav_path = tmp.path().join("valid_mix.wav");
    write_wav_pcm16(&wav_path, sr, 2, &stereo).unwrap();
    let sha = compute_file_sha256(&wav_path).unwrap();

    let manifest = CorpusManifest {
        schema_version: 1,
        description: "small synthetic verification corpus".into(),
        tracks: vec![CorpusTrackEntry {
            id: "syn-1".into(),
            singer_id: "singer-a".into(),
            audio_rel_path: "valid_mix.wav".into(),
            sha256: sha,
            license: "CC0".into(),
            provenance: "synthesized in test".into(),
            split: CorpusSplit::Evaluation,
            category: CorpusCategory::SingleLeadMix,
            expected_sustained_range: Some(ExpectedSustainedRange {
                low_midi: 57.0,
                high_midi: 57.0,
            }),
            annotations: sample_annotations(),
        }],
    };

    let report = evaluate_corpus_manifest(&write_manifest(&tmp, &manifest)).unwrap();
    assert_eq!(report.track_count, 1);
    assert!(report.total_audio_duration_sec > 2.9);
    assert!(report.total_cpu_elapsed_sec > 0.0);
    assert!(
        report.mean_live_pitch_accuracy.unwrap() > 0.90,
        "expected high live pitch accuracy, got {:?}",
        report.mean_live_pitch_accuracy
    );
    assert!(
        report.mean_accepted_melody_precision.unwrap() > 0.90,
        "expected high accepted precision, got {:?}",
        report.mean_accepted_melody_precision
    );
    assert_eq!(report.mean_non_vocal_false_target_rate, Some(0.0));
    assert_eq!(report.sustained_range_pass_rate_1st, Some(1.0));

    // Must honestly fail corpus size gate because 1 track < 30 mixes + 10 challenge tracks!
    assert!(!report.gates.corpus_size_gate_passed);
    assert!(!report.gates.all_gates_passed);
    assert!(report.gates.metrics_gate_passed);
}

fn separator_manifest_json(licence: &str) -> String {
    serde_json::json!({
        "schema_version": 1,
        "id": "htdemucs-4s",
        "family": "HtDemucsHybrid",
        "file": "htdemucs.onnx",
        "sha256": "0".repeat(64),
        "licence": licence,
        "licence_url": "https://example.invalid/licence",
        "provenance": "test",
        "sample_rate_hz": 44_100,
        "segment_frames": 343_980,
        "overlap": 0.25,
        "vocals_source_index": 3,
        "input_names": ["mix", "spec"],
        "output_names": ["time", "spec_out"]
    })
    .to_string()
}

#[test]
fn unknown_separator_manifest_fails_fast() {
    // The corpus path never exists, so an error that is not about the corpus
    // proves the separator is validated before any track is processed. A
    // manifest problem is exit code 1 in every build; only a valid manifest
    // reaches the feature gate (exit 2 without `separator-onnx`).
    let dir = TempDir::new().unwrap();
    let corpus = dir.path().join("no-such-corpus.json");

    let missing = dir.path().join("no-such-model.json");
    let error = evaluate_with_optional_separator(&corpus, Some(&missing)).unwrap_err();
    assert_eq!(error.exit_code, 1, "{}", error.message);
    assert!(
        !error.message.contains("corpus manifest"),
        "{}",
        error.message
    );

    let invalid = dir.path().join("invalid-model.json");
    fs::write(&invalid, separator_manifest_json("")).unwrap();
    let error = evaluate_with_optional_separator(&corpus, Some(&invalid)).unwrap_err();
    assert_eq!(error.exit_code, 1, "{}", error.message);
    assert!(
        !error.message.contains("corpus manifest"),
        "{}",
        error.message
    );

    let valid = dir.path().join("valid-model.json");
    fs::write(&valid, separator_manifest_json("MIT")).unwrap();
    let error = evaluate_with_optional_separator(&corpus, Some(&valid)).unwrap_err();
    assert!(
        !error.message.contains("corpus manifest"),
        "{}",
        error.message
    );
    if cfg!(feature = "separator-onnx") {
        // Weights are absent, so the model cannot load.
        assert_eq!(error.exit_code, 1, "{}", error.message);
    } else {
        assert_eq!(error.exit_code, 2, "{}", error.message);
    }
}

/// Model backend whose inference always fails.
struct FailingSeparator;

impl VocalSeparator for FailingSeparator {
    fn algorithm_version(&self) -> &str {
        "failing-test"
    }

    fn separate_stereo(
        &self,
        _stereo_interleaved: &[f32],
        _sample_rate_hz: u32,
        _cancel_flag: &AtomicBool,
        _on_progress: &mut dyn FnMut(f32),
    ) -> Result<SeparatedStems, SeparationError> {
        Err(SeparationError::Backend("inference failed".to_string()))
    }
}

/// Writes a one-second stereo 220 Hz tone and returns its file name and SHA-256.
fn write_tone_wav(dir: &TempDir, name: &str) -> (String, String) {
    let sr = 48_000_u32;
    let tone = synth_vocal_tone(220.0, 1.0, sr, 0.45, 0.0);
    let stereo: Vec<f32> = tone.iter().flat_map(|&v| [v, v]).collect();
    let path = dir.path().join(name);
    write_wav_pcm16(&path, sr, 2, &stereo).unwrap();
    (name.to_string(), compute_file_sha256(&path).unwrap())
}

fn track(id: &str, file: &(String, String), category: CorpusCategory) -> CorpusTrackEntry {
    CorpusTrackEntry {
        id: id.into(),
        singer_id: "singer-a".into(),
        audio_rel_path: file.0.clone(),
        sha256: file.1.clone(),
        license: "CC0".into(),
        provenance: "synthesized in test".into(),
        split: CorpusSplit::Evaluation,
        category,
        expected_sustained_range: None,
        annotations: sample_annotations(),
    }
}

#[test]
fn failing_separator_is_reported_per_track_not_panicking() {
    // The mix goes through the failing separator; the isolated vocal does not,
    // so the run must carry on past the failure and score the second track.
    let tmp = TempDir::new().unwrap();
    let file = write_tone_wav(&tmp, "tone.wav");
    let manifest = CorpusManifest {
        schema_version: 1,
        description: "failing separator".into(),
        tracks: vec![
            track("mix-1", &file, CorpusCategory::SingleLeadMix),
            track("vocal-1", &file, CorpusCategory::IsolatedVocal),
        ],
    };
    let analyzer = SongAnalyzer::new(Box::new(FailingSeparator), SegmentationConfig::default());

    let report = evaluate_corpus_manifest_with(&write_manifest(&tmp, &manifest), &analyzer)
        .expect("a per-track failure does not abort the run");

    assert_eq!(report.track_count, 2);
    assert_eq!(report.failed_tracks(), 1);
    let failed = &report.tracks[0];
    assert_eq!(failed.track_id, "mix-1");
    let failure = failed.failure.as_deref().expect("mix-1 failed");
    assert!(failure.contains("inference failed"), "{failure}");
    assert!(failed.metrics.is_none());
    let scored = &report.tracks[1];
    assert_eq!(scored.track_id, "vocal-1");
    assert!(scored.failure.is_none() && scored.metrics.is_some());
    assert!(!report.gates.all_gates_passed);
    assert!(
        report.gates.failures.iter().any(|f| f.contains("mix-1")),
        "{:?}",
        report.gates.failures
    );
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|a| (*a).to_string()).collect()
}

#[test]
fn unknown_flag_is_rejected_with_exit_2() {
    // A misspelt flag must not silently fall back to the spectral backend.
    for list in [
        &["corpus.json", "--separator-modle", "model.json"][..],
        &["--check-gate", "corpus.json"][..],
    ] {
        let error = parse_eval_corpus_args(&args(list)).unwrap_err();
        assert_eq!(error.exit_code, 2, "{list:?}: {}", error.message);
        assert!(
            error
                .message
                .contains(list.iter().find(|a| a.starts_with("--")).unwrap())
        );
        assert!(error.message.contains("Usage"), "{}", error.message);
    }

    let parsed = parse_eval_corpus_args(&args(&[
        "corpus.json",
        "--check-gates",
        "--separator-model",
        "model.json",
    ]))
    .expect("known flags parse");
    assert_eq!(
        parsed,
        EvalCorpusArgs {
            manifest: "corpus.json".into(),
            check_gates: true,
            separator_model: Some("model.json".into()),
        }
    );
    for list in [&[][..], &["--separator-model"][..]] {
        let error = parse_eval_corpus_args(&args(list)).unwrap_err();
        assert_eq!(error.exit_code, 2, "{list:?}: {}", error.message);
    }
}

#[test]
fn report_records_separator_version() {
    let tmp = TempDir::new().unwrap();
    let file = write_tone_wav(&tmp, "tone.wav");
    let manifest = CorpusManifest {
        schema_version: 1,
        description: "separator identity".into(),
        tracks: vec![track("mix-1", &file, CorpusCategory::SingleLeadMix)],
    };
    let manifest_path = write_manifest(&tmp, &manifest);

    let spectral = evaluate_corpus_manifest(&manifest_path).unwrap();
    assert_eq!(spectral.separator_version, "spectral-center-v1");

    let analyzer = SongAnalyzer::new(Box::new(FailingSeparator), SegmentationConfig::default());
    let failing = evaluate_corpus_manifest_with(&manifest_path, &analyzer).unwrap();
    assert_eq!(failing.separator_version, "failing-test");
}
