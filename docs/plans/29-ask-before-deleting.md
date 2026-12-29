# Plan 29 — Ask before deleting a track drops melody edits

Status (29 December 2026): merged (PR #23), headless-tested only. [Plan 30](30-always-ask-before-deleting.md) replaces behaviours 2 to 4: every deletion asks. Requirements: ANA-04, HIS-01. Depends on Plans 23 and 24.

**Goal:** `Delete Track Data` never drops unsaved melody edits until the singer has chosen.

**Before this plan:** it deleted the open track at once, edits included. Plans 23 and 24 recorded this as a limitation.

## Behaviour

1. `Delete Track Data` on the open track, with unsaved edits, shows a window. It names the track and says that its saved melody and attempts go too, and that this cannot be undone.
2. There are two answers, not the three of Plan 23. `Delete Anyway` deletes. `Keep Editing` drops the request. `Save Edits` is not offered, because the saved melody would be deleted with the track.
3. With nothing unsaved, or for another track than the open one, it deletes at once, as before.
4. If the edits are saved or undone behind the window, the question goes and the track stays. Someone who has just saved a melody does not want it deleted unasked.
5. Opening a track, reopening an attempt or closing the app afterwards replaces the question. A track that was already loading does not: it has to be opened again.
6. If the track cannot be deleted, an error is shown and the edits stay.
7. If a review of a new analysis is also waiting, it is shown afterwards.

## Components

- `crates/desktop/src/controller.rs`: `AfterEdits::DeleteTrack`, `request_delete_track` and `delete_prompt`. `delete_track_data` still deletes unasked, and is what runs after the answer.
- `crates/desktop/src/app.rs` and `views_library.rs`; `crates/desktop/src/gpui_app/mod.rs` and `views.rs`: the window and the button. GPUI's `modal` now takes any number of answers.

No schema or dependency changes.

## Slices

- [x] **Controller.** Red: the open track goes at once, with its edits.
- [x] **Settled edits and later requests.** Red: as above.
- [x] **Controls.** Red: no window appears in either frontend.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort`, temporary databases, and a database made read-only. The controls test uses the real worker, analysis and database.

- `controller_contracts.rs`: `deleting_the_open_track_asks_before_dropping_unsaved_edits`, `a_track_without_unsaved_edits_is_deleted_at_once`, `edits_settled_behind_the_question_do_not_delete_the_track`, `a_track_that_cannot_be_deleted_keeps_its_edits`, `the_question_about_deleting_gives_way_to_later_requests_only`, `the_review_waits_behind_the_question_about_deleting`.
- `ui_buttons.rs`: step 12 of the melody editor test, in both frontends.

All failed first except `a_track_without_unsaved_edits_is_deleted_at_once`, which guards what already worked. No existing assertion changed. Fourteen breakages were made on purpose, and all were caught.

## Known limitations

- Only unsaved edits are asked about. A track with nothing unsaved is still deleted at once, with its saved melody, attempts and takes. (Fixed in [Plan 30](30-always-ask-before-deleting.md).)
- `Delete All Local Data…` has its own confirmation, which does not mention unsaved edits separately.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: steps 6.8 and 6.9 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 29 December 2026, so neither was tried and no screenshot was taken.
