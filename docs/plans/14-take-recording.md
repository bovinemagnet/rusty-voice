# Plan 14 — P1 optional local take recording

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status (23 December 2026): merged to `main` in PR #8, headless-tested only; no real microphone or output tried. As merged, a take played after a pause was silent, because the tests checked the command and not the sound; [Plan 15](15-p0-gap-closure.md) fixes it. Requirements: PRD section 10 P1 line ("optional local take recording"). The PRD gives P1 no requirement IDs, so this plan cites the P0 contracts it must not break: HIS-01 (attempts are saved and compared "without retaining microphone audio"), section 8 ("Keep raw mic audio in bounded memory only. Persist summary metrics by default. Offer deletion by track, profile or all data"), AUD-02 (show active capture clearly), AUD-04 (device loss) and PRA-01 (no audio from an earlier pass carries into a new one). Depends on audio sessions (Plan 2) and attempt history (Plan 4). The design was approved through review rather than discussion, and its decisions await the maintainer's confirmation.

**Goal:** Let a singer choose to keep a recording of each scored pass, hear it back from the attempt history, and delete it.

**Architecture:** The audio worker, not the callback, copies the microphone samples of an active pass into events tagged with their generation. The controller collects them beside that pass's pitch samples, with the same boundaries, and hands them to the I/O worker once the attempt is saved. `library::TakeStore` keeps one WAV file per attempt. Playback is an overlay in the transport, like the reference tone.

**Tech Stack:** Rust 1.100.1 (edition 2024); no new dependency.

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md) sections 4 (HIS-01, AUD-02, AUD-04, PRA-01), 8 and 10.

## Decisions (agent defaults taken with review, awaiting maintainer confirmation)

1. **Off by default.** `Record Takes` in Audio & Privacy turns it on. The choice is stored with the display preferences and survives a restart. `Delete All Local Data` turns it off again. With it off, no microphone sample leaves the audio worker, and turning it off mid-pass discards what was held.
2. **Visible:** while it is on, the Practice tab says that takes are being recorded.
3. **One take is one saved attempt.** A pass that is not saved (listen-only, unscored, too short, or against an unsaved melody) keeps no audio.
4. **What is recorded:** the raw input channel from the end of the count-in to the end of the pass, mono, 16-bit, at the device's rate, in real time even when the song is slowed. The song itself is not mixed in.
5. **Limits:** a take holds at most 10 minutes (about 58 MB in memory at 48 kHz, held as 16-bit samples); longer passes keep their first 10 minutes. A pass with a fault, or whose audio has a gap, keeps no take, because a silent jump would mislead; a message says so when the attempt itself was saved. If the UI stops reading events, the audio worker stops sending audio, so memory stays bounded.
6. **Storage:** `takes/take-<attempt id>.wav` beside the database, not in the disposable cache, so clearing the cache keeps takes. No schema change: a take belongs to an attempt by its file name.
7. **Deletion:** deleting an attempt, track, profile or all data removes the audio. After each of these, and at start-up, any take whose attempt is not in the database is removed. If the list of attempts cannot be read, nothing is removed. `Delete Take` removes the audio and keeps the score. Since [Plan 36](36-ask-before-deleting-attempt.md), deleting an attempt or a take asks first. `Delete All Local Data` reports that everything is gone only once no recording or cached stem is left. It cancels imports, analyses and loading that are still running, ignores their late results, and waits for a recording or analysis that was already finishing.
8. **If the database cannot be opened**, the app runs on temporary storage. Take recording is then unavailable and nothing is removed, because every take would look orphaned.
9. **Playback:** `Play Take` pauses the song and plays the recording alone at the master volume. `Stop Take`, playing the song, opening a track, or any other sound (a reference or test tone, an exercise, a calibration) stops it. It counts as a reference tone, so a take heard by the microphone never advances a warm-up or range exercise and never changes the observed range.
10. **Diagnostics** exports do not mention takes.
11. **One singer per pass:** changing profile mid-pass drops the whole pass; the next one counts for the new singer. Today the pass is scored and saved under the profile active when it ends, so this also changes existing behaviour without recording.
12. **Not included:** hearing the take with the song, a waveform, exporting, trimming, a size limit for all takes, and deleting all takes without other data.

## Global Constraints

- Nothing is added to an audio callback. File access is on the I/O worker, except deletion.
- No schema or scoring change. HIS-01 tests pass unchanged with recording off.
- British spelling. Unique accessible names on each tab.
- Never describe headless or fake-backend results as native or hardware validation.

## Review Focus

1. **Deleting while the file is still being written:** no audio is left behind. Controller test.
2. **Fallback database:** existing takes survive. Controller test.
3. **Overrun or device loss mid-pass:** no take with a silent gap. Controller and audio tests.
4. **Loop passes:** each take holds only its own pass. Audio test.
5. **Disk full or folder not writable:** the attempt is kept, and a message says the take was not. Controller test.

---

### Task 1: Take storage in `library`

**Files:** Create `crates/library/src/takes.rs`; modify `crates/library/src/lib.rs`, `crates/library/src/db.rs`; test `crates/library/tests/takes.rs`.

**Interfaces (produces):**
- `pub struct TakeStore` (`Clone`); `open(root: PathBuf) -> io::Result<Self>` creates the folder and removes unfinished files.
- `save(&self, attempt_id: &str, sample_rate_hz: u32, samples: &[i16]) -> io::Result<()>` writes a temporary file, then renames it.
- `path(&self, attempt_id: &str) -> Option<PathBuf>` when the take exists; `delete(&self, attempt_id: &str) -> io::Result<()>`; `retain(&self, attempt_ids: &HashSet<String>) -> io::Result<usize>`; `total_bytes(&self) -> u64`.
- `LibraryDb::attempt_ids(&self) -> Result<HashSet<String>, DbError>`; `UiPreferences::record_takes: bool` with a serde default.

- [x] Red: `a_saved_take_decodes_to_the_same_samples`; `retain_removes_only_takes_without_an_attempt` (another file in the folder survives); `opening_removes_unfinished_takes_only`; `deleting_a_take_leaves_the_others`; `an_id_that_is_not_a_plain_name_is_refused` (`../x`); `preferences_saved_before_takes_existed_still_load`.
- [x] Green. Commit "Store takes beside the library (Plan 14 Task 1)".

### Task 2: Capture in `audio`

**Files:** Modify `crates/audio/src/engine.rs`; test `crates/audio/tests/timing_and_queues.rs`.

**Interfaces (produces):**
- `AudioCommand::SetTakeRecording(bool)`.
- `AudioEvent::TakeAudio { generation_id: u64, sample_rate_hz: u32, start_frame: i64, samples: Vec<f32> }`, sent only while playing, after the count-in and not in listen-only mode.
- `AudioWorkerCore::set_event_backlog(&mut self, events: usize)`; `run_audio_worker` sets it from the event channel before each step. Above `MAX_TAKE_EVENT_BACKLOG` no take audio is sent.

- [x] Red: `no_microphone_audio_leaves_the_worker_unless_recording`; `recorded_audio_matches_the_microphone_and_skips_the_count_in`; `each_loop_pass_records_only_its_own_samples` (replaced in [Plan 50](50-score-the-end-of-each-pass.md)); `take_audio_is_dropped_when_events_are_not_read`.
- [x] Green. Commit "Send take audio from the audio worker (Plan 14 Task 2)".

### Task 3: Record and delete in the controller

**Files:** Modify `crates/desktop/src/controller.rs`, `crates/desktop/src/ports.rs`, `crates/desktop/src/worker.rs`; test `crates/desktop/tests/controller_contracts.rs` and `crates/desktop/tests/worker_and_revisions.rs`.

**Interfaces (produces):**
- `WorkerPort::submit_save_take(SaveTakeRequest)`; `WorkerEvent::TakeSaved { attempt_id, error: Option<String> }`.
- `AppController::use_take_store(&mut self, TakeStore)` removes orphans and applies the saved choice; without it recording is unavailable. `set_record_takes(bool)`, `record_takes: bool`, `take_recording_unavailable_reason() -> Option<&'static str>`, `has_take(&str) -> bool` (from a set held in memory, filled once a take is written), `delete_take(&str)`, `takes_bytes() -> u64`.
- `open_storage(data_dir: &Path)` holds the choice between the on-disk and temporary database, so the fallback can be tested.

The take is cleared wherever the pass's pitch samples are, and audio arriving for a finished generation starts nothing.

- [x] Red: `takes_are_off_by_default_and_nothing_is_written`; `a_saved_attempt_keeps_its_take`; `a_pass_that_is_not_saved_keeps_no_take` (listen-only, unsaved melody); `a_new_pass_drops_the_previous_audio`; `late_audio_after_a_pass_ends_starts_no_take`; `changing_octave_mid_pass_drops_the_audio_so_far`; `a_gap_or_fault_drops_the_take_but_keeps_the_attempt`; `a_take_stops_growing_at_ten_minutes`; `turning_recording_off_mid_pass_discards_the_audio`; `deleting_an_attempt_track_profile_or_everything_deletes_takes`; `deleting_an_attempt_before_its_take_is_written_leaves_no_audio`; `a_take_that_cannot_be_written_keeps_the_attempt_and_says_so`; `orphaned_takes_are_removed_at_start_up`; `a_database_that_cannot_be_opened_leaves_takes_alone`; `recording_choice_is_sent_after_a_restart_and_delete_all_turns_it_off`. Characterisation, expected to pass at once: `clearing_the_cache_keeps_takes`; `diagnostics_do_not_mention_takes`.
- [x] Green. Commit "Keep and delete takes with their attempts (Plan 14 Task 3)".

### Task 4: Playback

**Files:** Modify `crates/transport/src/engine.rs`, `crates/audio/src/engine.rs`, `crates/desktop/src/controller.rs`; test in `crates/transport/src/engine.rs`, `crates/audio/tests/timing_and_queues.rs` and `crates/desktop/tests/controller_contracts.rs`.

**Interfaces (produces):**
- `AudioCommand::PlayTake { sample_rate_hz: u32, samples: Arc<[f32]> }`, `AudioCommand::StopTake`; `AudioTelemetry::take_playing: bool`. `reference_tone_active` is also true while a take plays.
- `TransportEngine::play_take(&mut self, sample_rate_hz: u32, samples: Arc<[f32]>)`, `stop_take(&mut self)`, `is_take_playing(&self) -> bool`.
- `AppController::play_take(&str)`, `stop_take()`. The file is read with `DecodeRequest` under its own request ID.

- [x] Red: `a_take_plays_at_its_own_rate_and_then_stops`; `playing_the_song_or_loading_a_source_stops_a_take`; `a_playing_take_counts_as_a_reference_tone`; `playing_a_take_pauses_the_song`; `a_take_and_a_track_load_do_not_disturb_each_other`; `opening_a_track_cancels_a_take_still_loading`; `deleting_a_playing_take_stops_it`.
- [x] Green. Commit "Play takes back (Plan 14 Task 4)".

### Task 5: Both frontends and the shared journey

**Files:** Modify `crates/ui-test/src/lib.rs`, `crates/desktop/src/ui_testing.rs`, `crates/desktop/src/views_audio.rs`, `crates/desktop/src/views_practice.rs`, `crates/desktop/src/gpui_app/views.rs`, `crates/desktop/tests/ui_journeys.rs`, `crates/desktop/tests/ui_buttons.rs`, `docs/testing/ui-automation.md`.

The simulated `Sing` also sends its audio when recording is on, and the simulated audio engine answers the play and stop commands. `Evidence` gains `takes: usize`, the number of take files. `Play Take N` appears only once the file is written, so the journey waits for it before checking files or deleting.

- [x] Red: `Scenario::TakeRecording` in both frontends: turn on `Record Takes`; the Practice tab says takes are being recorded; a pass gives `Play Take 1` and 1 take; play and stop it; `Delete` (one attempt listed) leaves 0 takes and 0 attempts; a second pass gives 1 take; `Delete Take 1` leaves 0 takes and 1 attempt; with recording off, a third pass leaves 0 takes and 2 attempts.
- [x] Green: the switch, the space used and corrected privacy text in Audio & Privacy; the notice and the take buttons in the attempt history. The macOS microphone permission text (`packaging/macos/Info.plist`) makes the same claim and changes too. "Raw microphone audio is never saved to disk" becomes "Microphone audio is saved only while Record Takes is on, and only on this computer."
- [x] Commit "Show take recording in both frontends (Plan 14 Task 5)".

### Task 6: Validation

- [x] Run the commands below, record results here and in the plans README, and commit "Record Plan 14 validation".

## Red steps observed

- Task 1: 5 of 6 storage tests failed against stubs. `preferences_saved_before_takes_existed_still_load` passed at once.
- Task 2: all 4 audio tests failed against stubs.
- Task 3: 15 controller tests and `a_take_waiting_when_the_app_quits_is_still_written` failed against stubs. `takes_are_off_by_default_and_nothing_is_written`, `a_pass_that_is_not_saved_keeps_no_take` and `deleting_an_attempt_before_its_take_is_written_leaves_no_audio` passed against them, so each was checked by breaking the code: collecting while off, saving against an unsaved melody, and ignoring a deletion during the write each made the matching test fail. Giving the fallback database a take folder made `a_database_that_cannot_be_opened_leaves_takes_alone` fail.
- Task 4: 2 transport, 1 audio and 4 controller tests failed against stubs. `opening_a_track_cancels_a_take_still_loading` became `starting_something_else_cancels_a_take_still_loading`, which also covers play, restart and stop. It passed against the stubs and fails when `play` no longer cancels the load. `a_take_that_cannot_be_read_says_so` was added.
- Task 5: the `TakeRecording` journey failed in egui and GPUI because `Record Takes` did not exist. The `Record Takes` checks in `ui_buttons` were added with the control and were not seen failing.
- Review: each finding below had a failing test before its fix.
  - `Delete All Local Data` claimed success while a recording or cached stem remained, or while one was still being written; without a take folder it did not forget the choice.
  - An import still scanning brought songs back after everything was deleted, and an analysis that was finishing left its stems. The worker could also lose the notice that an analysis was cancelled, so it now always delivers it.
  - Changing profile mid-pass scored and recorded one singer's pass as another's.
  - A tone, exercise or calibration played over a take.

## Known limitations

- A take has no limit on total space and no warning when the disk is nearly full.
- Deleting a take removes its file; it does not overwrite the data on the disk.
- If the app is closed during an analysis that was finishing when everything was deleted, its stems can remain in the disposable cache until the cache is cleared.

## Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --features rusty-voice-desktop/gpui,rusty-voice-desktop/ui-test -- -D warnings
cargo test --workspace --locked
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --test ui_buttons --locked
cargo test -p rusty-voice-desktop --features "gpui,ui-test" --test ui_journeys --test ui_buttons --locked
```

Also run `ui_compare` for both frontends and compare the reports (see `docs/testing/ui-automation.md`).

## Remaining validation

- A real microphone on each platform: level, clipping, and that a take starts and ends where the singer expects.
- Playback through real outputs, including Bluetooth and a device rate different from the take's.
- A full disk and a read-only data folder on each platform.
