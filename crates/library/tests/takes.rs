//! Take storage (Plan 14).

use std::collections::HashSet;

use rusty_voice_library::{LibraryDb, TakeStore, UiPreferences, decode_audio_file};
use tempfile::TempDir;

fn store(tmp: &TempDir) -> TakeStore {
    TakeStore::open(tmp.path().join("takes")).unwrap()
}

#[test]
fn a_saved_take_decodes_to_the_same_samples() {
    let tmp = TempDir::new().unwrap();
    let takes = store(&tmp);
    let samples: Vec<i16> = (0..5_000)
        .map(|i| (i * 13 % 60_000 - 30_000) as i16)
        .collect();
    takes.save("attempt-1", 48_000, &samples).unwrap();

    let decoded = decode_audio_file(&takes.path("attempt-1").unwrap()).unwrap();
    assert_eq!(decoded.sample_rate_hz, 48_000);
    assert_eq!(decoded.source_channels, 1);
    let left: Vec<i16> = decoded
        .stereo_interleaved
        .iter()
        .step_by(2)
        .map(|s| (s * 32_768.0).round() as i16)
        .collect();
    assert_eq!(left, samples);
    assert_eq!(takes.total_bytes(), 44 + 2 * 5_000);
}

#[test]
fn retain_removes_only_takes_without_an_attempt() {
    let tmp = TempDir::new().unwrap();
    let takes = store(&tmp);
    takes.save("kept", 48_000, &[1, 2]).unwrap();
    takes.save("orphan", 48_000, &[1, 2]).unwrap();
    let other = tmp.path().join("takes/my notes.wav");
    std::fs::write(&other, b"not ours").unwrap();

    let removed = takes.retain(&HashSet::from(["kept".into()])).unwrap();

    assert_eq!(removed, 1);
    assert!(takes.path("kept").is_some());
    assert!(takes.path("orphan").is_none());
    assert!(other.is_file(), "a file that is not a take is left alone");
}

#[test]
fn opening_removes_unfinished_takes_only() {
    let tmp = TempDir::new().unwrap();
    let takes = store(&tmp);
    takes.save("done", 48_000, &[1, 2]).unwrap();
    let unfinished = tmp.path().join("takes/take-half.wav.tmp");
    std::fs::write(&unfinished, b"RIFF").unwrap();

    let takes = store(&tmp);

    assert!(!unfinished.exists());
    assert!(takes.path("done").is_some());
}

#[test]
fn deleting_a_take_leaves_the_others() {
    let tmp = TempDir::new().unwrap();
    let takes = store(&tmp);
    takes.save("a", 48_000, &[1]).unwrap();
    takes.save("b", 48_000, &[1]).unwrap();

    takes.delete("a").unwrap();
    takes.delete("a").expect("already gone is not an error");

    assert!(takes.path("a").is_none());
    assert!(takes.path("b").is_some());
}

#[test]
fn an_id_that_is_not_a_plain_name_is_refused() {
    let tmp = TempDir::new().unwrap();
    let takes = store(&tmp);
    for id in ["../x", "a/b", "a\\b", ""] {
        assert!(takes.save(id, 48_000, &[1]).is_err(), "{id:?}");
        assert!(takes.path(id).is_none(), "{id:?}");
    }
}

#[test]
fn preferences_saved_before_takes_existed_still_load() {
    let old = r#"{"reduced_motion":true,"high_contrast":false,"label_scale":1.25}"#;
    let prefs: UiPreferences = serde_json::from_str(old).unwrap();
    assert!(prefs.reduced_motion);
    assert!(!prefs.record_takes);

    let db = LibraryDb::open_in_memory().unwrap();
    assert!(db.attempt_ids().unwrap().is_empty());
}
