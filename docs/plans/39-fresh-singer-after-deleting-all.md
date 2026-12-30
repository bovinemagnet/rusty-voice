# Plan 39 — Deleting everything leaves one new, empty singer

Status (30 December 2026): merged (PR #33), headless-tested only. Requirements: PRO-01, HIS-01, and deletion of all data in section 8 of the PRD. Depends on Plans 4, 14 and 38.

**Goal:** after `Delete All Local Data…`, no deleted singer is left on screen, and the app can be used at once.

**Before this plan:** the profiles were deleted from the library file but stayed on screen, with their names and ranges. Every attempt and preset was then refused, as its singer was no longer stored: `FOREIGN KEY constraint failed`. Adding a profile ended this. So did saving a range, which wrote the deleted profile back. A range exercise or warm-up went on, with the microphone on.

## Behaviour

After `Yes, Delete All`:

1. There is one profile, `Default Singer`, with no range, as on first start. It is new and stored, so attempts and presets can be saved at once.
2. The last singer's recording, range exercise, warm-up, pitch line and score go, and the `Low note` and `High note` boxes show A2 and C4, as for any change of singer ([Plan 38](38-singer-change-stops-activity.md)).

If the library cannot be deleted, the error is shown and the singers stay as they were.

## Components

- `crates/desktop/src/controller.rs`: `start_with_a_new_singer`, called by `delete_all_local_data` once the records are gone. It uses `switch_profile`, and so the clean-up of Plan 38.

No view, schema or dependency changes.

## Slices

- [x] **One new singer.** Red: both deleted singers are still listed, one with its range.
- [x] **Saving.** Red: `FOREIGN KEY constraint failed` for a preset and for an attempt.
- [x] **What was running.** Red: the exercise and warm-up go on, the microphone stays on, and the pitch line or score and the boxes stay.
- [x] Refactor: the default name is one constant. Full validation, and `ui_compare`.

## Tests

Test seams: `FakeAudioPort`, `FakeWorkerPort`, temporary databases and take folders.

- `controller_contracts.rs`: `deleting_everything_leaves_one_new_singer`, `attempts_and_presets_can_be_saved_after_deleting_everything`, `deleting_everything_ends_what_the_singer_was_doing`, `a_failed_deletion_keeps_the_singers`.
- `ui_buttons.rs`: step 8 of the audio and privacy test adds a singer with a range, deletes everything, imports the song again and saves a preset, in both frontends.

All failed first except `a_failed_deletion_keeps_the_singers`, which guards what already worked. No existing assertion was changed.

Ten breakages were made on purpose, and all were caught by the controller tests. Three were also tried against the UI test, which caught them in both frontends.

## Known limitations

- **Deleted songs stay in the analysis queue** on the Library tab, by title and marked `Cancelled`, until the app is started again. Their `Retry` can only fail: "Track not found". Deleting a single track does the same. This is only on screen, as the stored queue is emptied. Found while working on this plan, and left for a plan of its own. (Fixed in [Plan 40](40-deleted-songs-leave-queue.md).)
- The saved calibration is deleted, but from reading the code the audio engine goes on using the offset it has until the app is started again or the audio route changes.
- An exported diagnostics report stays on screen on the Audio & Privacy tab. It names no files, but lists the deleted tracks' IDs, formats, lengths and the start of each content fingerprint.
- Text typed into `New singer name`, `Easy starting note` and the preset name stays, as do key, octave, difficulty, speed and loop.
- From reading the code, if the new profile cannot be stored, an error says so, and attempts and presets cannot be saved until a range is saved or a profile added. The first start has the same limitation.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: section 9 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 30 December 2026, so it was not tried and no screenshot was taken.
