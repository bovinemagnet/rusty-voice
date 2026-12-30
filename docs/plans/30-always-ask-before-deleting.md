# Plan 30 — Always ask before deleting a track's data

Status (29 December 2026): merged (PR #24), headless-tested only. Requirements: HIS-01, ANA-04; PRD section 8 (deletion by track). Depends on Plans 14, 23 and 29.

**Goal:** no single click deletes a track's saved melody, attempts and takes.

**Before this plan:** `Delete Track Data` asked only when the open track had unsaved melody edits (Plan 29). Otherwise one click deleted the track with everything saved for it, in every profile, and nothing could bring it back.

## Behaviour

1. `Delete Track Data` always shows a window, "Delete This Track?". It names the track, says what is deleted, that this cannot be undone, and that the music file is kept.
2. `Delete Track` deletes. `Keep Track` drops the request. These replace Plan 29's `Delete Anyway` and `Keep Editing`, which made no sense with nothing unsaved.
3. If the track is open and has unsaved melody edits, the window also says that they go. This follows the editor, which can still be used behind the window in egui.
4. Saving or undoing those edits no longer withdraws the question, as it did in Plan 29. The track still stays until the singer answers.
5. Asking to delete any track replaces a question already on screen, such as one about opening another. As in Plan 29, opening a track afterwards replaces the question, and so does reopening an attempt or closing the app when that has its own question. A track that was already loading does not replace it. With nothing unsaved, that track opens behind the window.
6. `Delete All Local Data…` withdraws the question.
7. Deleting a track also withdraws a review of its new analysis, and shows the next one waiting. Before, the review stayed, and accepting it could only fail. A review waits behind this question, so this would now be easier to meet.

## Components

- `crates/desktop/src/controller.rs`: `request_delete_track`, `delete_prompt`, `delete_track_data`, `delete_all_local_data`, and the settling of questions in `poll_background_events`.
- `crates/desktop/src/app.rs` and `crates/desktop/src/gpui_app/mod.rs`: the window's title and answers.

No schema or dependency changes. The text is built from what is in memory, as it is drawn every frame, so it gives no counts.

## Slices

- [x] **Every deletion.** Red: the track goes at once.
- [x] **Settled edits, and a track that was loading.** Red: the old wording; the track goes at once.
- [x] **Reviews.** Red: the review of the deleted track stays.
- [x] **Controls.** Red: no window appears in either frontend.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort` and temporary databases. The controls tests use the real worker, analysis and database.

- `controller_contracts.rs`: `a_track_without_unsaved_edits_is_asked_about_too`, `a_track_that_was_loading_opens_behind_the_question_about_deleting`, `deleting_everything_withdraws_the_question_about_deleting`, `deleting_a_track_withdraws_its_review_and_shows_the_next`.
- `ui_buttons.rs`: step 10 of the library test and step 12 of the melody editor test, in both frontends.

All failed first except `deleting_everything_withdraws_the_question_about_deleting`, which guards what already worked.

Assertions corrected, because the contract changed:

- `a_track_without_unsaved_edits_is_deleted_at_once` is now `a_track_without_unsaved_edits_is_asked_about_too`.
- `edits_settled_behind_the_question_do_not_delete_the_track` expects the question to stay without its sentence about edits, where it expected no question. It still expects the track to stay.
- `deleting_the_open_track_asks_before_dropping_unsaved_edits` and steps 10 and 12 expect the new wording and answers.

Twenty-two breakages were made on purpose. One survived at first: deleting a track could swap the review of another on screen. The review test now covers that, and all are caught.

## Known limitations

- The window does not say how many attempts and takes there are.
- Deleting one attempt, one take or a profile still does not ask. (Fixed in [Plan 31](31-ask-before-deleting-profile.md) for profiles and [Plan 36](36-ask-before-deleting-attempt.md) for the others.)
- Deleting the open track while it plays sends no pause to the audio engine. The Practice tab then shows no `Pause` button, though the space bar still works there. This is older than this plan, and was seen with simulated audio only. (Fixed in [Plan 34](34-stop-a-deleted-track.md).)

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: steps 6.8 to 6.11 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 29 December 2026, so none was tried and no screenshot was taken.
