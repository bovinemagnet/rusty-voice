# Plan 14 — P1 optional local take recording

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status (23 December 2026): planned on `feature/p1-take-recording`. Requirements: PRD section 10 P1 line ("optional local take recording"). The PRD gives P1 no requirement IDs, so this plan cites the P0 contracts it must not break: HIS-01 (attempts are saved and compared "without retaining microphone audio"), section 8 ("Keep raw mic audio in bounded memory only. Persist summary metrics by default. Offer deletion by track, profile or all data"), AUD-02 (show active capture clearly), AUD-04 (device loss) and PRA-01 (no audio from an earlier pass carries into a new one). Depends on audio sessions (Plan 2) and attempt history (Plan 4). The design was approved through review rather than discussion, and its decisions await the maintainer's confirmation.

**Goal:** Let a singer choose to keep a recording of each scored pass, hear it back from the attempt history, and delete it.

**Architecture:** The audio worker, not the callback, copies the microphone samples of an active pass into events tagged with their generation. The controller collects them beside that pass's pitch samples, with the same boundaries, and hands them to the I/O worker once the attempt is saved. `library::TakeStore` keeps one WAV file per attempt. Playback is an overlay in the transport, like the reference tone.

**Tech Stack:** Rust 1.100.1 (edition 2024); no new dependency.

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md) sections 4 (HIS-01, AUD-02, AUD-04, PRA-01), 8 and 10.

## Decisions (agent defaults taken with review, awaiting maintainer confirmation)

1. **Off by default.** `Record Takes` in Audio & Privacy turns it on. The choice is stored with the display preferences and survives a restart. `Delete All Local Data` turns it off again. With it off, no microphone sample leaves the audio worker.
2. **Visible:** while it is on, the Practice tab says that takes are being recorded.
3. **One take is one saved attempt.** A pass that is not saved (listen-only, unscored, too short, or against an unsaved melody) keeps no audio.
4. **What is recorded:** the raw input channel from the end of the count-in to the end of the pass, mono, 16-bit, at the device's rate, in real time even when the song is slowed. The song itself is not mixed in.
5. **Limits:** a take holds at most 10 minutes; longer passes keep their first 10 minutes. If samples were lost, the take is dropped and a message says so, because a silent gap would mislead. If the UI stops reading events, the audio worker stops sending audio, so memory stays bounded.
6. **Storage:** `takes/take-<attempt id>.wav` beside the database, not in the disposable cache, so clearing the cache keeps takes. No schema change: a take belongs to an attempt by its file name.
7. **Deletion:** deleting an attempt, track, profile or all data removes the audio. After each of these, and at start-up, any take whose attempt is not in the database is removed. `Delete Take` removes the audio and keeps the score.
8. **If the database cannot be opened**, the app runs on temporary storage. Take recording is then unavailable and nothing is removed, because every take would look orphaned.
9. **Playback:** `Play Take` pauses the song and plays the recording alone at the master volume. `Stop Take`, playing the song, or opening a track stops it. It counts as a reference tone, so a take heard by the microphone never advances a warm-up or range exercise and never changes the observed range.
10. **Diagnostics** exports do not mention takes.
11. **Not included:** hearing the take with the song, a waveform, exporting, trimming, a size limit for all takes, and deleting all takes without other data.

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

- [ ] Red: `a_saved_take_decodes_to_the_same_samples`; `retain_removes_only_takes_without_an_attempt` (another file in the folder survives); `opening_removes_unfinished_takes_only`; `deleting_a_take_leaves_the_others`; `an_id_that_is_not_a_plain_name_is_refused` (`../x`); `preferences_saved_before_takes_existed_still_load`.
- [ ] Green. Commit "Store takes beside the library (Plan 14 Task 1)".

### Task 2: Capture and playback in `transport` and `audio`

**Files:** Modify `crates/transport/src/engine.rs`, `crates/audio/src/engine.rs`; test in `crates/transport/src/engine.rs` and `crates/audio/tests/timing_and_queues.rs`.

**Interfaces (produces):**
- `AudioCommand::SetTakeRecording(bool)`, `AudioCommand::PlayTake { sample_rate_hz: u32, samples: Arc<[f32]> }`, `AudioCommand::StopTake`.
- `AudioEvent::TakeAudio { generation_id: u64, sample_rate_hz: u32, start_frame: i64, samples: Vec<f32> }`, sent only while playing, after the count-in and not in listen-only mode.
- `AudioTelemetry::take_playing: bool`; `reference_tone_active` is also true while a take plays.
- `TransportEngine::play_take(&mut self, sample_rate_hz: u32, samples: Arc<[f32]>)`, `stop_take(&mut self)`, `is_take_playing(&self) -> bool`.

- [ ] Red: `no_microphone_audio_leaves_the_worker_unless_recording`; `recorded_audio_matches_the_microphone_and_skips_the_count_in`; `each_loop_pass_records_only_its_own_samples`; `a_take_plays_at_its_own_rate_and_then_stops`; `playing_the_song_stops_a_take`; `take_audio_is_dropped_when_events_are_not_read`.
- [ ] Green. Commit "Capture and play takes in the audio worker (Plan 14 Task 2)".

### Task 3: Controller

**Files:** Modify `crates/desktop/src/controller.rs`, `crates/desktop/src/ports.rs`, `crates/desktop/src/worker.rs`; test `crates/desktop/tests/controller_contracts.rs` and `crates/desktop/tests/worker_and_revisions.rs`.

**Interfaces (produces):**
- `WorkerPort::submit_save_take(SaveTakeRequest)`; `WorkerEvent::TakeSaved { attempt_id, error: Option<String> }`. Loading reuses `DecodeRequest`.
- `AppController::with_take_store(self, TakeStore) -> Self` removes orphans; without it recording is unavailable. `set_record_takes(bool)`, `record_takes() -> bool`, `take_recording_unavailable_reason() -> Option<&'static str>`, `has_take(&str) -> bool`, `play_take(&str)`, `stop_take()`, `delete_take(&str)`, `takes_bytes() -> u64`.

- [ ] Red: `takes_are_off_by_default_and_nothing_is_written`; `a_saved_attempt_keeps_its_take`; `a_pass_that_is_not_saved_keeps_no_take` (listen-only, too short, unsaved melody); `a_new_pass_drops_the_previous_audio`; `a_gap_in_the_audio_drops_the_take_but_keeps_the_attempt`; `a_take_stops_growing_at_ten_minutes`; `deleting_an_attempt_track_profile_or_everything_deletes_takes`; `deleting_an_attempt_before_its_take_is_written_leaves_no_audio`; `clearing_the_cache_keeps_takes`; `a_take_that_cannot_be_written_keeps_the_attempt_and_says_so`; `orphaned_takes_are_removed_at_start_up`; `without_a_take_store_recording_is_unavailable`; `playing_a_take_pauses_the_song`; `recording_choice_survives_a_restart_and_delete_all_turns_it_off`; `diagnostics_do_not_mention_takes`.
- [ ] Green. Commit "Keep, play and delete takes with their attempts (Plan 14 Task 3)".

### Task 4: Both frontends and the shared journey

**Files:** Modify `crates/ui-test/src/lib.rs`, `crates/desktop/src/ui_testing.rs`, `crates/desktop/src/views_audio.rs`, `crates/desktop/src/views_practice.rs`, `crates/desktop/src/gpui_app/views.rs`, `crates/desktop/tests/ui_journeys.rs`, `crates/desktop/tests/ui_buttons.rs`, `docs/testing/ui-automation.md`.

The simulated `Sing` also sends its audio when recording is on. `Evidence` gains `takes: usize`, the number of take files.

- [ ] Red: `Scenario::TakeRecording` in both frontends: a pass with recording off leaves 0 takes; turn on `Record Takes`; the Practice tab says takes are being recorded; a second pass leaves 1 take; `Play Take 2`, then `Stop Take`; `Delete Take 2` leaves 0 takes and 2 attempts; a third pass, then `Delete`, leaves 0 takes and 2 attempts.
- [ ] Green: the switch, the space used and corrected privacy text in Audio & Privacy; the notice and the take buttons in the attempt history. "Raw microphone audio is never saved to disk" becomes "Microphone audio is saved only while Record Takes is on, and only on this computer."
- [ ] Commit "Show take recording in both frontends (Plan 14 Task 4)".

### Task 5: Validation

- [ ] Run the commands below, record results here and in the plans README, and commit "Record Plan 14 validation".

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
