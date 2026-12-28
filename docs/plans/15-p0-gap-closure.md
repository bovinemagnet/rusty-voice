# Plan 15 — Close P0 test gaps

Status (23 December 2026): merged (PR #9), headless-tested only; no real microphone or output tried. Requirements: LIB-03, ANA-04, AUD-01, AUD-04, PRA-01, PRA-04, SCO-01, HIS-01 and the PRD's mandatory regressions for seek, pause and reconnect. Depends on Plans 1–3 and 14.

**Goal:** Write the regression tests that Plans 1–3 still listed as open, and fix the defects they find. No new features.

## Audit of the open items

The status lines in Plans 1–4 dated from 17 December. Checked against the code:

| Item | Result |
| --- | --- |
| Separator ignores cancellation in its loop | Already fixed; it checks every 16 hops. A mid-run test was missing |
| `separation_alignment_sec` is always 0 | Correct for the spectral separator, whose stems are not delayed. Now tested. Not checked for an ONNX model |
| Device loss saves an incomplete attempt | Worked; only a dropout was tested in the controller |
| Single-attempt deletion proven only in the database | Already covered by Plan 10 and 14 controller tests and the shared journeys |
| Flush on pause, source replacement and reconnect | Untested; **a defect was found** |
| Reanalysis replace and cancel, failing `save_analysis` | Untested; **defects were found** |
| Schema migration, callback allocation | Untested; no defect found |

## Defects fixed

1. **Sounds were silent after playback stopped.** After a pause, an output change, a device loss, an input overrun or a calibration, reference tones, the test tone and `Play Take` could not be heard until the song was played or moved. `Play Take` pauses a playing song first, so it was affected directly. Stopping told the output to discard every generation below one the transport had not reached. Each block while stopped also counted as an underrun, which would have spoiled that release measurement. `TransportEngine::pause` now starts a new generation, and every flush uses it. Present since the workspace baseline (`0903f85`).
2. **A device loss or overrun in a short loop left later passes playing** for as long as the output queue lasted (about 0.2 s). Same cause and fix.
3. **A reanalysis waiting for review showed "Analysing", and declining it left the track there for good.** The track now shows the status of the analysis in use.
4. **Cancelling a reanalysis marked a track with a melody as "Unanalysed".** Same fix.
5. **An analysis that could not be saved, for example on a full disk, was lost.** Its job was marked completed and removed first, and the track stayed on "Analysing". The job is now failed, can be retried, and is queued again after a restart. The melody in use is kept. A track that could not be read at that moment left its job running, which blocked the queue; it now fails too.
6. **A late cancellation notice stopped a newer job for the same track.** Notices for replaced jobs are now ignored.

## Tests

- [x] `crates/audio/tests/timing_and_queues.rs`: `tones_and_takes_are_heard_after_playback_stops`, `a_stopped_song_is_silent_and_adds_no_underruns`, `stopping_a_short_loop_silences_every_queued_pass`, `pausing_silences_queued_audio_and_drops_unread_microphone_samples`, `replacing_the_source_discards_the_old_audio_and_microphone_samples`, `reconnecting_at_another_rate_starts_clean`.
- [x] `crates/audio/tests/callback_allocations.rs`: the output and input callback bodies make no allocator calls, including with full and empty queues.
- [x] `crates/desktop/tests/controller_contracts.rs`: `a_reanalysis_waiting_for_review_or_declined_keeps_the_track_ready`, `replacing_after_review_uses_only_the_fresh_analysis`, `cancelling_a_reanalysis_keeps_the_melody_and_its_status`, `a_late_cancellation_does_not_stop_a_newer_job`, `an_analysis_that_cannot_be_saved_is_failed_and_can_be_retried`, `an_unreadable_track_fails_its_job_instead_of_blocking_the_queue`, `singing_again_after_a_pause_saves_two_attempts_and_no_empty_one`, `losing_the_device_saves_an_incomplete_attempt_once`.
- [x] `crates/separator/src/spectral.rs`: `cancelling_part_way_stops_before_the_end`, `the_vocal_stem_is_not_delayed`.
- [x] `crates/library/tests/db_contracts.rs`: `a_version_1_library_keeps_its_records_when_upgraded`, from the first commit's schema (`schema_v1.sql`).

`rusqlite`, already a workspace dependency, is now also a test dependency of `desktop`, to make single writes fail.

## Red steps observed

- Defects 1, 3, 4, 5 and 6: each test failed before its fix. For defect 1, every sound was silent after every kind of stop when run against the old engine.
- Defect 2: the first version of the test passed because its queue held too little of the loop. Once corrected it failed for the device loss and the overrun, then passed with the fix.
- Review added the unreadable-track and pause-and-sing-again tests after the fixes. The first fails when that branch no longer fails the job.
- The other tests passed at once. Each was checked by breaking the code: cancelling only at the start, delaying the stem by 10 samples, skipping the new column, allocating in each callback, leaving out the flush on pause or on load, keeping the old timing after an output change, not saving on device loss, and merging instead of replacing. The load and output-change breakages were missed at first, so those two tests were made stricter.

## Awaiting the maintainer

These were left open. Each changes behaviour or saved data, so none was started:

- **Imports arrive as one batch** (since done in [Plan 16](16-incremental-import.md)), and are saved on the UI thread. The PRD's first journey has tracks appearing as they are read. `refresh_library` also reads every track's melody each time.
- **Cache keys have no settings hash.** Adding one invalidates existing stem caches. (Since done in [Plan 19](19-saved-data-keys.md) for models, without invalidating any.)
- **The 256-frame fallback** in route signatures. Changing it invalidates saved calibrations on affected devices. (Since done in [Plan 19](19-saved-data-keys.md).)
- **After a pause, `Play` may skip up to the length of the output queue** (about 0.2 s), because the song resumes from the position already queued rather than the one heard. Seen in the code, not measured. (Measured and fixed in [Plan 27](27-resume-where-paused.md).)

Also open: the rest of the codec matrix, a written fixture-generation procedure, and focus and large-label tests (Plan 4).

## Known limitations

- The allocation test covers the callback bodies, not the CPAL closures around them. It does not detect locks, file access or logging.
- Tracks already stuck on "Analysing" are not repaired; analysing them again does so.
- The library list is not refreshed when a job starts, so a track shows its earlier status there while the queue shows progress (since fixed in [Plan 17](17-library-row-updates.md)).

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

- On real outputs: a test tone after changing device, a reference tone and `Play Take` after pausing, and unplugging during a loop.
- The underrun count over a 30-minute wired session.
