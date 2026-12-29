# Plan 23 — Ask before opening something drops melody edits

Status (27 December 2026): merged (PR #17), headless-tested only. Requirements: ANA-04, HIS-01, LIB-04. Depends on Plans 13, 21 and 22.

**Goal:** Opening a track or reopening a saved attempt never drops unsaved melody edits until the singer has chosen.

**Before this plan:** both replaced the melody on screen at once. Plan 21 recorded this as a limitation.

## Behaviour

1. When another melody is about to replace one with unsaved edits, a window names the track and asks. This covers every way to open a track: `Start Practice`, the lowest and highest note buttons, `Practice in Suggested Key`, and opening the same track again. It also covers `Reopen`.
2. `Save Edits` saves a revision, then goes ahead. If it cannot be saved, nothing changes and the question stays. The window says if saving leaves out notes past the end of the song.
3. `Discard Edits` goes ahead. The saved melody is unchanged.
4. `Keep Editing` drops the request. The melody, sound and screen stay as they were.
5. A reset that is not saved counts as an edit.
6. For a track, the question comes once its file has been read, not at the click. The editor works while a track loads, so asking earlier would miss edits made meanwhile. A file that cannot be read costs no edits.
7. If the edits are saved or undone behind the window, what was asked for goes ahead. Opening something else replaces the question, and deleting the track that was to open withdraws it.
8. If a review of a new analysis is also waiting, it is shown afterwards.

One defect is fixed on the way: in GPUI, a click on the backdrop of the review window also reached the control behind it.

## Components

- `crates/desktop/src/controller.rs`: `AfterEdits` holds what was asked for; `open_decoded_track` and `reopen_attempt` decide whether to ask; `unsaved_prompt`, `save_edits_and_continue`, `discard_edits_and_continue`, `keep_editing`.
- `crates/desktop/src/app.rs`: the window. `crates/desktop/src/gpui_app/mod.rs`: `modal`, used by both windows.

No schema or dependency changes.

## Slices

- [x] **Tracks.** Red: opening a track replaces edits unasked, including those made while it loads.
- [x] **Attempts.** Red: reopening an attempt does the same.
- [x] **Stale questions.** Red: the edits or the track go while the question waits.
- [x] **Controls.** Red: no window appears in either frontend; in GPUI, a click passes through it.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort`, temporary databases, and an SQLite trigger that refuses one write. The controls test uses the real worker, analysis and database.

- `controller_contracts.rs`: `opening_a_track_asks_before_dropping_unsaved_edits`, `edits_made_while_a_track_loads_are_asked_about`, `a_track_that_cannot_be_read_leaves_the_edits_alone`, `an_unsaved_reset_is_asked_about_before_opening_a_track`, `edits_that_cannot_be_saved_keep_the_question`, `the_question_says_which_notes_saving_leaves_out`, `reopening_an_attempt_asks_before_dropping_unsaved_edits`, `what_was_asked_for_goes_ahead_once_no_edit_is_unsaved`, `opening_another_track_replaces_the_question`, `deleting_the_track_to_open_withdraws_the_question`, `the_review_waits_behind_the_question_about_unsaved_edits`, `a_review_outlives_edits_discarded_to_reopen_an_attempt`.
- `ui_buttons.rs`: step 10 of the melody editor test, in both frontends.

All failed first except two. `a_track_that_cannot_be_read_leaves_the_edits_alone` guards what already worked, and `a_review_outlives_edits_discarded_to_reopen_an_attempt` was added afterwards to record a limitation. `what_was_asked_for_goes_ahead_once_no_edit_is_unsaved` failed in its setup, as the edits were already gone; taking out the code it covers makes it fail as intended. `a_waiting_analysis_is_used_once_the_edits_are_gone` now answers `Discard Edits` where opening the track used to be enough.

Twenty-two breakages were made on purpose, and all were caught.

## Known limitations

- Closing the app still drops unsaved edits without asking. (Fixed for closing the window in [Plan 24](24-ask-before-closing.md).)
- `Delete Track Data` on the open track drops them with the rest of its data, also without asking. (Fixed in [Plan 29](29-ask-before-deleting.md).)
- The decoded song is held in memory while the question waits.
- If a review concerns only unsaved edits, and those are discarded to reopen an attempt, the review still appears and still counts them. Using the new analysis at once would replace the melody just reopened.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: the question from the library and from an attempt, with large labels and a screen reader. See the [native checklist](../testing/native-checklist.md).
