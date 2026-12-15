//! Integration tests proving `evaluate_corpus_manifest` rejects fake/text files,
//! hash mismatches, and empty annotations, and genuinely decodes, runs `SongAnalyzer`,
//! computes PRD Section 9 metrics, and evaluates release gates (Plan 3, Issue 4).

use std::fs;

use rusty_voice_analysis::{
    AnnotatedFrame, CorpusCategory, CorpusManifest, CorpusSplit, CorpusTrackEntry,
    ExpectedSustainedRange,
};
use rusty_voice_fixtures::corpus_eval::{
    evaluate_corpus_manifest, evaluate_with_optional_separator,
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

#[test]
fn unknown_separator_manifest_fails_fast() {
    // Neither path exists: the error must name the separator model, which proves
    // the backend is set up before the corpus is opened or any track processed.
    let dir = TempDir::new().unwrap();
    let corpus = dir.path().join("no-such-corpus.json");
    let model = dir.path().join("no-such-model.json");
    let error = evaluate_with_optional_separator(&corpus, Some(&model)).unwrap_err();
    assert!(
        !error.message.contains("corpus manifest"),
        "separator must fail before the corpus is read: {}",
        error.message
    );
    if cfg!(feature = "separator-onnx") {
        assert_eq!(error.exit_code, 1);
    } else {
        assert_eq!(error.exit_code, 2);
        assert!(
            error
                .message
                .contains("blocked: built without the separator-onnx feature")
        );
    }
}
