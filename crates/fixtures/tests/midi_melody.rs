//! MIDI melody reading and writing against hand-built files (Plan 13 Task 1).

use rusty_voice_analysis::{
    AnalysisInputMode, MidiNote, MidiPart, SongAnalyzer, read_midi_parts, write_midi,
};
use rusty_voice_fixtures::{smf_bytes, synth_vocal_tone};
use rusty_voice_scoring::{ConfidenceClass, NoteEvent};

const BEAT: u32 = 480;

fn on(key: u8) -> Vec<u8> {
    vec![0x90, key, 100]
}
fn off(key: u8) -> Vec<u8> {
    vec![0x80, key, 0]
}
fn name(text: &str) -> Vec<u8> {
    let mut ev = vec![0xFF, 0x03, text.len() as u8];
    ev.extend(text.as_bytes());
    ev
}
fn tempo(us_per_beat: u32) -> Vec<u8> {
    let mut ev = vec![0xFF, 0x51, 3];
    ev.extend(&us_per_beat.to_be_bytes()[1..]);
    ev
}
fn read_one(bytes: &[u8]) -> MidiPart {
    let mut parts = read_midi_parts(bytes).unwrap();
    assert_eq!(parts.len(), 1, "{parts:?}");
    parts.remove(0)
}
/// Notes as `(key, start ms, end ms)`.
fn ms(notes: &[MidiNote]) -> Vec<(u8, i64, i64)> {
    let r = |s: f64| (s * 1_000.0).round() as i64;
    notes
        .iter()
        .map(|n| (n.midi, r(n.start_sec), r(n.end_sec)))
        .collect()
}

#[test]
fn tempo_change_in_another_track_moves_later_notes() {
    let bytes = smf_bytes(
        1,
        480,
        &[
            vec![(0, tempo(500_000)), (2 * BEAT, tempo(1_000_000))],
            vec![
                (0, on(60)),
                (BEAT, off(60)),
                (2 * BEAT, on(62)),
                (BEAT, off(62)),
            ],
        ],
    );
    // Beats 0-2 last 0.5 s each and later beats 1 s: beat 3 is at 1.0 + 1.0 s.
    assert_eq!(
        ms(&read_one(&bytes).notes),
        [(60, 0, 500), (62, 2_000, 3_000)]
    );
}

#[test]
fn default_tempo_is_120() {
    let bytes = smf_bytes(0, 480, &[vec![(BEAT, on(60)), (BEAT, off(60))]]);
    assert_eq!(ms(&read_one(&bytes).notes), [(60, 500, 1_000)]);
}

#[test]
fn velocity_zero_ends_a_note() {
    let bytes = smf_bytes(
        0,
        480,
        &[vec![(0, on(60)), (BEAT, vec![0x90, 60, 0]), (BEAT, on(64))]],
    );
    // The second note is never ended and has no length, so only the first is left.
    assert_eq!(ms(&read_one(&bytes).notes), [(60, 0, 500)]);
}

#[test]
fn top_note_of_a_strummed_chord_survives() {
    // Each string starts 10 ticks (about 10 ms) after the last, highest first.
    let bytes = smf_bytes(
        0,
        480,
        &[vec![
            (0, on(67)),
            (10, on(64)),
            (10, on(60)),
            (BEAT, off(67)),
            (0, off(64)),
            (0, off(60)),
        ]],
    );
    let part = read_one(&bytes);
    assert_eq!(ms(&part.notes), [(67, 0, 521)]);
    assert_eq!(part.chord_notes, 2);

    // Lowest first: the top note still wins, from where the chord began.
    let bytes = smf_bytes(
        0,
        480,
        &[vec![
            (0, on(60)),
            (10, on(67)),
            (BEAT, off(60)),
            (0, off(67)),
        ]],
    );
    let part = read_one(&bytes);
    assert_eq!(ms(&part.notes), [(67, 0, 510)]);
    assert_eq!(part.chord_notes, 1);
}

#[test]
fn a_new_note_ends_the_one_before() {
    let bytes = smf_bytes(
        0,
        480,
        &[vec![
            (0, on(60)),
            (BEAT, on(62)),
            (BEAT, off(60)),
            (BEAT, off(62)),
        ]],
    );
    let part = read_one(&bytes);
    assert_eq!(ms(&part.notes), [(60, 0, 500), (62, 500, 1_500)]);
    assert_eq!(part.chord_notes, 0);
}

#[test]
fn parts_split_by_track_and_channel_without_percussion() {
    let bytes = smf_bytes(
        1,
        480,
        &[
            vec![
                (0, name("Vocals")),
                (0, on(60)),
                (BEAT, off(60)),
                (0, on(64)),
                (BEAT, off(64)),
            ],
            vec![
                (0, vec![0x91, 40, 90]),
                (0, vec![0x92, 72, 90]),
                (0, vec![0x99, 38, 90]),
                (BEAT, vec![0x81, 40, 0]),
                (0, vec![0x82, 72, 0]),
                (0, vec![0x89, 38, 0]),
            ],
        ],
    );
    let labels: Vec<_> = read_midi_parts(&bytes)
        .unwrap()
        .iter()
        .map(MidiPart::label)
        .collect();
    assert_eq!(
        labels,
        [
            "Vocals (2 notes, C4–E4)",
            "Track 2, channel 2 (1 note, E2–E2)",
            "Track 2, channel 3 (1 note, C5–C5)",
        ]
    );
}

#[test]
fn notes_outside_c1_to_c7_are_left_out_and_counted() {
    let bytes = smf_bytes(
        0,
        480,
        &[vec![
            (0, on(23)),
            (BEAT, off(23)),
            (0, on(24)),
            (BEAT, off(24)),
            (0, on(96)),
            (BEAT, off(96)),
            (0, on(97)),
            (BEAT, off(97)),
            // 20 ticks is about 21 ms, below the 30 ms minimum.
            (0, on(60)),
            (20, off(60)),
        ]],
    );
    let part = read_one(&bytes);
    assert_eq!(
        ms(&part.notes),
        [(24, 500, 1_000), (96, 1_000, 1_500)],
        "no note changes octave"
    );
    assert_eq!(part.out_of_range, 3);
}

#[test]
fn damaged_empty_smpte_and_format_2_files_are_refused() {
    let note = || vec![(0, on(60)), (BEAT, off(60))];
    for (bytes, expected) in [
        (b"RIFF not midi".to_vec(), "not a readable MIDI file"),
        (Vec::new(), "not a readable MIDI file"),
        (smf_bytes(0, 0, &[note()]), "not a readable MIDI file"),
        (smf_bytes(0, 480, &[vec![]]), "no melody notes"),
        // 25 frames per second, 40 ticks per frame.
        (smf_bytes(0, 0xE728, &[note()]), "SMPTE"),
        (smf_bytes(2, 480, &[note()]), "format 2"),
    ] {
        let error = read_midi_parts(&bytes).unwrap_err();
        assert!(error.contains(expected), "{error:?} lacks {expected:?}");
    }
}

#[test]
fn written_file_has_expected_bytes_and_reads_back() {
    let note = |id, start, end, midi| {
        NoteEvent::new(
            id,
            start,
            end,
            44_100,
            midi,
            ConfidenceClass::Ambiguous,
            0.4,
        )
    };
    let mut accompaniment = note(3, 1.5, 2.0, 50.0);
    accompaniment.excluded = true;
    // Rounded to 60; cut where the next note starts.
    let notes = [
        note(1, 0.5, 1.25, 60.3),
        note(2, 1.0, 1.5, 62.0),
        accompaniment,
    ];
    let bytes = write_midi(&notes, "Tune");
    let expected = smf_bytes(
        0,
        480,
        &[vec![
            (0, name("Tune")),
            (0, tempo(500_000)),
            (480, vec![0x90, 60, 96]),
            (480, vec![0x80, 60, 64]),
            (0, vec![0x90, 62, 96]),
            (480, vec![0x80, 62, 64]),
        ]],
    );
    assert_eq!(bytes, expected);
    let part = read_one(&bytes);
    assert_eq!(part.name, "Tune");
    assert_eq!(ms(&part.notes), [(60, 500, 1_000), (62, 1_000, 1_500)]);
}

/// Saving trims a melody to the song's length, which must not alter what the
/// analyser itself found in a song sung to its very end.
#[test]
fn analysed_notes_never_run_past_the_end_of_the_song() {
    let mut found = 0;
    for frames in [66_150_usize, 66_151, 66_290, 66_371, 66_480, 66_590] {
        let mono = synth_vocal_tone(220.0, 2.0, 44_100, 0.4, 0.0);
        let stereo: Vec<f32> = mono[..frames].iter().flat_map(|&s| [s, s]).collect();
        let (result, _) = SongAnalyzer::default().analyze_stereo(
            &stereo,
            44_100,
            AnalysisInputMode::IsolatedVocal,
            |_| {},
        );
        let duration_sec = frames as f64 / 44_100.0;
        for note in &result.notes {
            found += 1;
            assert!(
                note.end_sec <= duration_sec,
                "note ends at {} in a {duration_sec} s song",
                note.end_sec
            );
        }
    }
    assert!(found >= 6, "every length should give a note");
}
