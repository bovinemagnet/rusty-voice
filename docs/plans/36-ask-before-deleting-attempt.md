# Plan 36 — Ask before deleting an attempt or its take

Status (30 December 2026): implemented on `feature/ask-before-deleting-attempt`, headless-tested only. Requirement: HIS-01. Depends on Plans 14, 30 and 31.

**Goal:** no single click deletes an attempt or a recorded take.

**Before this plan:** `Delete` and `Delete Take` in the list of attempts acted at once, and nothing could bring the score or the recording back. They sit beside `Reopen` and `Play Take`. Plans 30 and 31 recorded this as a limitation.

## Behaviour

1. `Delete` shows a window, "Delete This Attempt?". It gives the attempt's number and score as the list does, and says that its score is deleted, and its recorded take if it has one. A take that is still being written counts.
2. `Delete Attempt` deletes. `Keep Attempt` drops the request.
3. `Delete Take` shows "Delete This Take?", which says that the score is kept. The answers are `Delete Take` and `Keep Take`.
4. The question keeps to the attempt it was asked about. In egui the key can be changed, another pass sung or a melody saved behind the window, any of which can change the list. The number and score in the question stay as they were when it was asked.
5. Choosing or adding another profile, opening a track or deleting everything withdraws the question, as the attempt is then out of sight. Nothing is deleted by that, other than by deleting everything.
6. It is one of the questions of Plans 23, 30 and 31: one is shown at a time, the latest request replaces an earlier one, and a review waits behind it. With unsaved melody edits, a track that was already loading does not replace it, and has to be opened again.

## Components

- `crates/desktop/src/controller.rs`: `AfterEdits::DeleteAttempt` and `DeleteTake`, `request_delete_attempt`, `request_delete_take`, `delete_attempt_prompt` and `delete_take_prompt`. `delete_attempt` and `delete_take` still delete unasked, and are what runs after the answer. `clear_history` also withdraws the question.
- `crates/desktop/src/app.rs` and `views_practice.rs`; `crates/desktop/src/gpui_app/mod.rs` and `views.rs`: the windows and the buttons. The four questions about deleting now share their code in each frontend.

No schema or dependency changes.

## Slices

- [x] **Asking.** Red: the attempt or take goes at once.
- [x] **The attempt named, withdrawing, and later requests.** Red: as above.
- [x] **Controls.** Red: no window appears in either frontend.
- [x] **Refactor.** One loop per frontend for the questions about deleting.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort`, temporary databases and take folders, and a database made read-only. The journeys use the real worker, analysis, database and take files.

- `controller_contracts.rs`: `deleting_an_attempt_or_its_take_asks_first`, `the_question_about_an_attempt_mentions_a_take_only_if_there_is_one`, `the_attempt_asked_about_is_the_one_deleted`, `a_change_of_singer_or_track_withdraws_the_question_about_an_attempt`, `choosing_the_same_singer_keeps_the_question_about_an_attempt`, `the_question_about_an_attempt_gives_way_to_later_requests_only`, `an_attempt_that_cannot_be_deleted_stays`, `an_attempt_that_is_not_listed_is_not_asked_about`.
- `ui_buttons.rs`: step 7 of the melody editor test, in both frontends.
- `crates/ui-test`: the scored history and take recording journeys, in both frontends.

All failed first except the last controller test, which guards against a question with no attempt in it. Step 7 and the two journeys expected one click to delete. They now expect a question, that nothing is deleted before the answer, and the same result after it.

Twenty-seven breakages were made on purpose, in the controller and in both frontends, and all were caught.

## Known limitations

- The buttons are still named only `Delete` in each row, so with several attempts they cannot be told apart by name. `Delete Take` has the attempt's number.
- A take that is playing goes on behind the question, and stops when it is deleted.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: steps 6.19 to 6.22 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 30 December 2026, so none was tried and no screenshot was taken.
