# Plan 41 — Damaged attempts and presets can be deleted

Status (30 December 2026): implemented on `fix/remove-damaged-attempts`, headless-tested only. Requirements: HIS-01, PRA-04. Depends on Plans 14, 36 and 37.

**Goal:** the singer can get rid of attempts and presets that cannot be read, and so of the line about them, without losing anything else.

**Before this plan:** the Practice tab said "Could not read 1 saved attempt for this track." and offered nothing. Only deleting the profile, the track's data or everything removed the damaged attempt. Plan 37 recorded this as a limitation.

## Behaviour

1. Beside each line stands a button: `Delete Unreadable Attempts` or `Delete Unreadable Presets`.
2. It asks first, as every other deletion does: "Delete 2 saved attempts that could not be read for this track, with any recorded takes? This cannot be undone. Attempts that can be read are kept." The answers are `Delete Attempts` and `Keep Attempts`, or the same for presets.
3. The answer deletes all of them for this singer and track, or none if one cannot be deleted, which is an error. What belongs to another singer or track is kept.
4. What is damaged is decided again when the answer comes. An attempt that can be read by then is kept.
5. A change of singer or track withdraws the question.

They are deleted together, as a damaged attempt has no reliable number, date or score to tell it by.

## Components

- `crates/library/src/db.rs`: `delete_unreadable_attempts` and `delete_unreadable_presets`. They read the rows with the same query and code as `list_attempts` and `list_presets`, now shared, so both agree on what is damaged. Rows are deleted by SQLite's own row ID, as the attempt's ID may be what is damaged.
- `crates/desktop/src/controller.rs`: two more questions, `DeleteUnreadableAttempts` and `DeleteUnreadablePresets`.
- `crates/desktop/src/views_practice.rs`, `app.rs`, `gpui_app/views.rs` and `gpui_app/mod.rs`: the buttons and windows.

No schema or dependency changes.

## Slices

- [x] **Library.** Red: the damaged row stays.
- [x] **Question and answer.** Red: nothing is asked, and nothing deleted.
- [x] **Controls.** Red: neither frontend has the button.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: temporary databases in which a second connection damages rows, take folders, `FakeWorkerPort` and `FakeAudioPort`.

- `db_contracts.rs`: `only_damaged_rows_of_that_singer_and_track_are_deleted` (every column that can be damaged alone), `deleting_damaged_rows_is_all_or_nothing_and_spares_what_can_be_read`.
- `controller_contracts.rs`: `damaged_attempts_and_presets_are_deleted_once_confirmed`, `what_is_readable_again_when_the_answer_comes_is_kept`, `a_change_of_singer_or_track_withdraws_the_question_about_damaged_rows`, `the_question_about_damaged_rows_stays_when_a_track_has_loaded`, `damaged_rows_that_cannot_be_deleted_stay_and_an_error_says_so`.
- `ui_buttons.rs`: `damaged_attempt_and_preset`, in both frontends, now ends by keeping and then deleting each. It damages the library file as Plan 37 describes.

The library and controller tests were first run against empty functions. Both library tests and three controller tests failed as intended. The other two were wrong themselves and were corrected: `a_change_of_singer_or_track_withdraws_the_question_about_damaged_rows` passed, as it did not check that a question had been asked, and `the_question_about_damaged_rows_stays_when_a_track_has_loaded` stopped in its own set-up. Those two have been seen failing only against breakages made on purpose. No existing assertion was changed; the list of damaged columns in `db_contracts.rs` is now shared by two tests.

Of 29 breakages made on purpose, in the library, the controller and both frontends, 28 were caught. The other cleans up takes even when the deletion failed, which changes nothing: that only removes takes whose attempt is gone.

## Known limitations

- An attempt cannot be repaired, nor one of several damaged ones deleted alone.
- The app cannot tell damage from an attempt written by a later version of the app that it does not understand. Both are offered for deletion, and only after the question.
- From reading the code, an attempt whose singer or track is what is damaged is neither counted nor deleted here. Deleting everything removes it.
- While an attempt's own ID is damaged, deleting any attempt, track or profile reports "Failed to delete recordings that are no longer needed" and leaves the recordings, as was so before. Deleting the damaged attempt here ends that and removes them. This was tried once, for deleting another attempt, and has no test of its own.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- The fault needs a damaged database, which the [native checklist](../testing/native-checklist.md) does not make, so it lists this under "Not covered". How the buttons look in a real window has not been seen, and no screenshot was taken, as the Mac's screen was locked on 30 December 2026.
