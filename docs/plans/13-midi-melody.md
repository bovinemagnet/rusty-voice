# Plan 13 — P1 MIDI melody import and export

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status (23 December 2026): merged through PR #7 (MIDI reader and writer and whole-melody edits in `analysis`; import, alignment, export and unsaved-melody handling in the controller; egui and GPUI controls; the shared `MidiMelody` journey with a new `ChooseFile` action). Verified by headless and fake-backend tests only: no MIDI file from another program, native file dialogue or native window has been tried (see the last section). Requirements: PRD section 10 P1 line ("MIDI melody import/export"). The PRD gives P1 no requirement IDs, so this plan cites the P0 contracts it must not break: ANA-04 (edits undo, reset, survive restart, and reanalysis asks before replacing them), HIS-01 (attempts are compared like for like, against the melody they were sung to), LIB-02 (original files are read-only), PRA-01 (targets share the song timeline) and section 5 ("Never wrap notes into a different octave silently"). Depends on the melody editor and revisions (Plan 3). The maintainer chose MIDI melody as the next P1 slice on 23 December 2026; the design was approved through review rather than discussion, and its decisions await the maintainer's confirmation.

**Goal:** Let a singer replace a track's extracted melody with one from a MIDI file, line it up with the recording and practise against it, and save the current melody as MIDI.

**Architecture:** A pure `analysis::midi` module turns MIDI bytes into monophonic parts and notes into MIDI bytes. `MelodyEditor` gains undoable whole-melody edits, so an import is an ordinary unsaved melody edit. The controller reads and writes the files and holds the parts awaiting a choice; both frontends render the same controls in the melody editor panel.

**Tech Stack:** Rust 1.100.1 (edition 2024); new dependency `midly` 0.5 (Unlicense) with `default-features = false, features = ["std"]`, which leaves out rayon.

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md) sections 4 (ANA-04, HIS-01, LIB-02), 5 and 10.

## Decisions (agent defaults taken with review, awaiting maintainer confirmation)

1. **An import is a melody edit.** It replaces every note in the editor as one undoable step. Nothing is stored until `Save Revision`. Imported notes are `UserInserted`, approved and `Reliable`, so they are scored, counted in range fit and protected by the reanalysis review. No schema change.
2. **The track must be analysed first**, because a revision belongs to an analysis. A track where no vocals were found qualifies. Without an analysis both MIDI buttons are disabled and a line explains why.
3. **Lining up:** imported notes keep the file's own times. `Start Melody at Playhead` moves the whole melody so its first note starts at the playhead, as one undoable step. It also works on an extracted melody, whose notes then count as the singer's corrections. A different or drifting tempo is not corrected.
4. **Parts** are split by MIDI track and channel. One part is used straight away; with several the singer chooses. Percussion (channel 10) is ignored. A part is named after its track, or `Track N`, with `channel N` added when a track holds several.
5. **One note at a time:** notes starting within 0.03 s of each other are a chord and keep only the top note; otherwise a new note ends the one before it.
6. **Left out, never moved:** notes outside C1–C7 (MIDI 24–96, the editor's limits) or shorter than 0.03 s (the editor's minimum) are dropped and counted in the message. No octave is changed.
7. **Notes past the end of the song** stay in the editor, because moving the melody may bring them back, and a line counts them. `Save Revision` removes them and shortens a note that runs over the end, as one undoable step. A target after the end can never be sung.
8. **Tempo:** the file's tempo map is applied across all tracks; 120 BPM until the first tempo event. SMPTE timing and format 2 files are refused with a message.
9. **Unsaved melodies do not record attempts.** Today a pass sung against unsaved melody edits is saved under the previous revision's ID, so its history compares different melodies (HIS-01). An unsaved import would make that common. Such a pass is still scored on screen but not saved, and the banner says to save the revision first. This changes existing behaviour for hand edits too.
10. **Changing the melody mid-pass** by import or move discards that pass's samples, as an octave change does (Plan 11).
11. **Export** writes every note not marked as accompaniment, as shown in the editor, at the written key and octave: format 0, 120 BPM, 480 ticks per beat (about 1 ms). Pitches round to the nearest semitone. Overlaps are cut at the next note. Only `.mid` and `.midi` names are written, so an export can never overwrite a song.
12. **File access** is on the UI thread but bounded: files over 1 MiB are refused before reading. Audio decoding and analysis stay on the worker.
13. **Not included:** practising from MIDI without audio, tempo stretching, lyrics, pitch bend and dragging in `.mid` files.

## Global Constraints

- `analysis::midi` is pure: bytes in, notes out, and back. No file access.
- No audio-callback, scoring or schema changes.
- British spelling. Unique accessible names on the Practice tab.
- Tests must not check the reader only against the writer: reader tests use hand-built bytes.
- Never describe headless or fake-backend results as native or hardware validation.

## Review Focus

1. **Tempo change in another track:** notes after it land at the right second. Reader test.
2. **Strummed or humanised chord:** the top note survives. Reader test.
3. **Damaged, empty or non-MIDI file:** a message, and the melody is untouched. Reader and controller tests.
4. **Practising before saving:** no attempt is filed under the old melody. Controller test.
5. **Melody longer than the song:** nothing is lost until saved, then nothing unsingable is stored. Controller test.

---

### Task 1: MIDI reader and writer in `analysis`

**Files:** Create `crates/analysis/src/midi.rs`; modify `crates/analysis/src/lib.rs`, `crates/analysis/Cargo.toml`, `Cargo.toml`, `Cargo.lock`, `crates/fixtures/src/lib.rs`; test `crates/fixtures/tests/midi_melody.rs`.

**Interfaces (produces):**
- `pub struct MidiNote { pub start_sec: f64, pub end_sec: f64, pub midi: u8 }`.
- `pub struct MidiPart { pub name: String, pub notes: Vec<MidiNote>, pub chord_notes: usize, pub out_of_range: usize }`; `out_of_range` counts notes dropped by decision 6. `pub fn label(&self) -> String` gives `Melody (3 notes, C4–E4)`.
- `pub fn read_midi_parts(bytes: &[u8]) -> Result<Vec<MidiPart>, String>`; parts without a usable note are left out, and no parts at all is an error.
- `pub fn write_midi(notes: &[NoteEvent], track_name: &str) -> Vec<u8>`.
- In `fixtures`: `pub fn smf_bytes(format: u16, ticks_per_beat: u16, tracks: &[Vec<(u32, Vec<u8>)>]) -> Vec<u8>` builds a file from delta times and raw event bytes, without `midly`.

- [x] Red: `tempo_change_in_another_track_moves_later_notes` (480 ticks per beat; 120 BPM, then 60 BPM from beat 2; a one-beat note on beat 3 runs 2.0–3.0 s); `default_tempo_is_120`; `velocity_zero_ends_a_note`; `top_note_of_a_strummed_chord_survives`; `a_new_note_ends_the_one_before`; `parts_split_by_track_and_channel_without_percussion`; `notes_outside_c1_to_c7_are_left_out_and_counted`; `damaged_empty_smpte_and_format_2_files_are_refused`; `written_file_has_expected_bytes_and_reads_back` (accompaniment left out, overlap cut, pitch rounded).
- [x] Green, then commit "Read and write MIDI melodies (Plan 13 Task 1)".

### Task 2: Whole-melody edits in `MelodyEditor`

**Files:** `crates/analysis/src/revision.rs`.

**Interfaces (produces):** `replace_notes(&mut self, notes: &[MidiNote], sample_rate_hz: u32)`; `start_at(&mut self, start_sec: f64) -> bool` (false when empty or already there); `trim_to(&mut self, duration_sec: f64) -> bool` (false when nothing changed); `notes_past(&self, duration_sec: f64) -> usize` (notes starting at or after the end).

- [x] Red: `replacing_the_melody_is_one_undo_step_with_fresh_ids`; `start_at_moves_every_note_together`; `trim_drops_late_notes_and_shortens_the_last`.
- [x] Green, then commit "Replace, move and trim a whole melody (Plan 13 Task 2)".

### Task 3: Controller and file dialogues

**Files:** `crates/desktop/src/controller.rs`, `crates/desktop/src/ports.rs`; test `crates/desktop/tests/controller_contracts.rs`.

**Interfaces (produces):**
- `pub midi_parts: Vec<MidiPart>` (parts awaiting a choice); `import_melody_midi(&Path)`, `use_midi_part(usize)`, `start_melody_at_playhead()`, `export_melody_midi(&Path)`, `midi_export_file_name() -> String`, `midi_unavailable_reason() -> Option<&'static str>`, `melody_past_end_readout() -> Option<String>`, `melody_unsaved() -> bool`.
- `FilePickerPort::pick_midi_file() -> Option<PathBuf>` and `save_midi_file(&str) -> Option<PathBuf>`; `FakeFilePickerHandle::queue_midi_path(Option<PathBuf>)` answers either, and `midi_prompt_count()` counts both.

- [x] Red: `importing_midi_with_a_single_part_replaces_the_melody_until_undone`; `midi_import_says_what_was_left_out`; `several_midi_parts_wait_for_a_choice`; `a_bad_midi_file_leaves_the_melody_alone`; `midi_needs_an_analysed_track`; `a_midi_melody_gives_a_track_without_vocals_a_range`; `midi_melody_starts_at_the_playhead`; `saving_a_midi_melody_drops_notes_past_the_end`; `a_pass_against_an_unsaved_midi_melody_is_not_saved`; `importing_or_moving_a_midi_melody_mid_pass_discards_its_samples`; `midi_export_writes_the_melody_and_refuses_other_extensions`; `midi_export_file_name_is_safe_on_every_platform`; `opening_a_track_forgets_waiting_midi_parts`; `reanalysis_reviews_a_saved_midi_melody`; `finishing_an_analysis_discards_an_unsaved_midi_melody` (characterisation); after review, `reanalysis_reviews_an_extracted_melody_moved_without_midi`.
- [x] Green, then commit "Import and export melodies as MIDI in the controller (Plan 13 Task 3)".

### Task 4: Both frontends and the shared journey

**Files:** `crates/desktop/src/views_practice.rs`, `crates/desktop/src/gpui_app/views.rs`, `crates/desktop/src/gpui_app/ui_driver.rs`, `crates/desktop/src/ui_testing.rs`, `crates/ui-test/src/lib.rs`, `crates/desktop/tests/ui_journeys.rs`, `docs/testing/ui-automation.md`.

- [x] Add `Action::ChooseFile { button: String, file: String }`: click the rendered button, then answer the open or save dialogue it raises with `file` in the test directory. It fails if no dialogue opened. The environment writes `ui-melody.mid` with `smf_bytes`: part `Melody` (C4, D4, E4, half a second each from 1.0 s) and part `Bass` (one C2).
- [x] Red: `Scenario::MidiMelody` in both frontends: open the fixture and the editor; `Import MIDI…`; wait for `Use part 1: Melody (3 notes, C4–E4)` and click it; wait for `Imported 3 notes` and `C4 @ 00:01`; `Start Melody at Playhead` gives `C4 @ 00:00`; `Undo` gives `C4 @ 00:01`; `Save Revision`, with 3 approved notes in evidence; `Export MIDI…` to `ui-export.mid`; import that file, and wait for `Imported 3 notes from "ui-guide"`; the original song is unchanged. `ALL` grows to 10.
- [x] Green: a MIDI row in the editor panel. GPUI ids `ed-midi-import`, `ed-midi-export`, `ed-midi-align`, `("ed-midi-part", index)`. Commit "Show MIDI import and export in both frontends (Plan 13 Task 4)".

### Task 5: Validation record

- [x] Run the commands below; update this status, `docs/plans/README.md` (row and validation record) and commit "Record Plan 13 validation".

## Red steps observed

- Task 1: all 9 reader and writer tests failed against stubs.
- Task 2: all 3 editor tests failed against stubs.
- Task 3: 14 of 15 controller tests failed against stubs. `a_pass_against_an_unsaved_midi_melody_is_not_saved` failed on the saved attempt, which confirms the existing defect in decision 9. `finishing_an_analysis_discards_an_unsaved_midi_melody` is a characterisation test and was only meaningful once import worked. Removing the trim on save, or the reset of waiting parts, makes the matching test fail.
- Task 4: the `MidiMelody` journey failed in egui and GPUI because `Import MIDI…` did not exist.
- Review: moving and saving an extracted melody let reanalysis replace it without asking (ANA-04). `reanalysis_reviews_an_extracted_melody_moved_without_midi` failed, then passed once moved notes counted as edits. `analysed_notes_never_run_past_the_end_of_the_song` passed first time (characterisation): trimming on save does not alter what the analyser found.

## Known limitations

- An analysis that finishes while an import is unsaved discards the import, unless the saved melody already has edits (then it asks for a review). This is existing behaviour for every unsaved edit and is covered by a characterisation test. ([Plan 21](21-unsaved-melody-edits.md) has since made it ask for unsaved edits too.)
- A track where no vocals were found keeps that status in the library filter after a melody is imported, though its range and fit are then shown. Hand-made edits already behave this way.

## Commands

```bash
cargo test -p rusty-voice-fixtures --test midi_melody
cargo test -p rusty-voice-analysis revision
cargo test -p rusty-voice-desktop --test controller_contracts midi
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --features rusty-voice-desktop/gpui,rusty-voice-desktop/ui-test -- -D warnings
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --test ui_buttons --locked
cargo test -p rusty-voice-desktop --features "gpui,ui-test" --test ui_journeys --test ui_buttons --locked
cargo run -p rusty-voice-desktop --features ui-test --example ui_compare -- compare <egui-dir>/suite.json <gpui-dir>/suite.json
```

## Remaining validation (not covered by this plan's tests)

- Real MIDI files from common editors and download sites: part names, tempo maps and how often a playhead shift is enough to line up with a commercial recording.
- Slow strums: a chord spread over more than 0.03 s keeps a short lower note before its top note.
- Opening an exported file in a notation or audio editor.
- Native open and save dialogues on macOS, Windows and Linux; screen-reader checks of the new controls; screenshots.
