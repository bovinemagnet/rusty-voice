# Plan 34 — Deleting the open track stops it

Status (29 December 2026): implemented on `fix/stop-when-open-track-deleted`, headless-tested only. Requirements: PRA-01, HIS-01; PRD section 8 (deletion). Depends on Plans 15 and 30.

**Goal:** a deleted track is not heard any more.

**Before this plan:** deleting the open track while it played sent nothing to the audio engine. The song played on, and the Practice tab, showing "No Track Loaded", had no `Pause` button. The space bar still worked there, and could start the song again after a pause. `Delete All Local Data…` did the same.

## Behaviour

1. Deleting the open track pauses it, whether through `Delete Track Data` or `Delete All Local Data…`.
2. What was being sung is not saved, as the track it belongs to is gone.
3. It plays on while the question is on screen, after `Keep Track`, when another track is deleted, and when the deletion fails.
4. With no track open, playing and restarting do nothing, so the space bar and `R` cannot start the deleted song.

## Components

- `crates/desktop/src/controller.rs`: `delete_track_data`, `delete_all_local_data`, `play` and `restart_phrase`.

The pause is sent whether or not the engine has reported that it is playing, because that report comes later than the click on `Play`. It does not go through the controller's `pause`, which would first save the pass.

No view, audio engine, schema or dependency changes.

## Slices

- [x] **Deleting pauses.** Red: only the earlier `Play` is sent.
- [x] **No starting without a track.** Red: `Play` is sent.
- [x] **Playing on otherwise.** A characterisation test, which passed before the change.
- [x] **Controls.** Red: the song still plays after the deletion, in both frontends.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort`, temporary databases, and a database made read-only. The controls test uses the real worker, analysis and database, with simulated audio.

- `controller_contracts.rs`: `deleting_the_open_track_stops_it`, `a_deleted_track_cannot_be_started_again`, `the_open_track_plays_on_unless_it_is_deleted`.
- `ui_buttons.rs`: step 12 of the melody editor test, in both frontends, now deletes the track while it plays and then presses the space bar.

No assertion was changed. Fifteen breakages were made on purpose, and the controller tests caught all of them. The controls test, tried with two of them, caught both in each frontend.

## Known limitations

- The engine keeps the decoded song in memory until another track is opened or the app closes. It is not played or written anywhere.
- After the deletion the microphone follows the tab, as before: it stays on if the Practice tab is showing.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window with real sound: steps 6.17 and 6.18 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 29 December 2026, so neither was tried and no screenshot was taken.
