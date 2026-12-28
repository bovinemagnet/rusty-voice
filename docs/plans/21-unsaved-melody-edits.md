# Plan 21 — Ask before replacing unsaved melody edits

Status (25 December 2026): merged (PR #15), headless-tested only. Requirements: ANA-04, HIS-01; PRD section 8. Depends on Plans 3, 13 and 20.

**Goal:** A finished analysis never replaces melody corrections, saved or not, until the singer has chosen.

**Before this plan:** the app asked only when the *saved* melody had corrections. An analysis that ended while the open melody had unsaved ones replaced them at once. Plan 13 recorded this as a limitation, and `Analyse Again` (Plan 20) made it more likely.

## Behaviour

1. When an analysis ends for the open track and its melody has unsaved corrections, the review window appears, as it does for saved ones. Until it is answered, the melody on screen stays, and any edits made meanwhile count too.
2. `Keep My Edits + Merge New Regions` merges the melody on screen. It saves that melody first, as an earlier revision. If it cannot be saved, nothing changes and the question stays.
3. `Replace All with New Automatic` drops the unsaved corrections.
4. `Cancel (Keep Existing)` drops the new analysis. The corrections stay on screen, still unsaved.
5. A waiting analysis is used without asking once the corrections it waited for are gone: the app was closed, a track was opened, or a reset was saved.

Four existing defects in the same path are fixed:

- With saved corrections and further unsaved ones, the window appeared, but keeping "my edits" merged only the saved ones.
- Deleted notes did not count as corrections, so a melody whose only corrections were deletions was replaced unasked, even when saved. The window now says that merging may bring deleted notes back.
- If a second analysis of the same track needed no answer, the window for the first stayed open and any answer failed.
- A merge that kept no corrections was still marked as corrected.

**Changed from Plan 20:** a waiting analysis whose corrections had been undone was discarded, and its track offered again. That offer covers only tracks analysed by an earlier version, so any other analysis would have been lost without a word. It is now used, as it would have been had it ended a moment later.

## Components

- `crates/desktop/src/controller.rs`: `unsaved_corrections` and `review_of` decide whether to ask, for a finished analysis and for one already waiting; `recheck_review` runs when a track is opened; `publish_reanalysis`; `review_prompt`.
- `crates/analysis/src/revision.rs`: `ReanalysisReview::prepare` counts any changed melody as corrected.
- `crates/library/src/db.rs`: `publish_pending_reanalysis` marks a merged melody as corrected only if it differs from the new analysis.

No schema, dependency or control changes.

## Slices

- [x] **Ask.** Red: an unsaved import, note or deletion is replaced unasked.
- [x] **Merge.** Red: unsaved corrections are missing from the merged melody.
- [x] **Waiting.** Red: answering one review settles another whose corrections are on screen; a waiting analysis is thrown away.
- [x] **Controls.** Red: no window appears in either frontend.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, temporary databases, and an SQLite trigger that refuses one write. The controls test uses the real worker, analysis and database.

- `controller_contracts.rs`: `finishing_an_analysis_asks_before_replacing_an_unsaved_midi_melody`, `merging_keeps_unsaved_edits`, `merging_keeps_edits_made_while_the_review_waits`, `a_merge_that_cannot_store_the_edits_changes_nothing`, `an_answer_that_cannot_be_stored_keeps_the_review`, `replacing_drops_unsaved_edits_once_chosen`, `a_deleted_note_is_asked_about_too`, `unsaved_edits_wait_their_turn_behind_another_review`, `unsaved_edits_do_not_hold_up_another_track`, `a_waiting_analysis_is_used_once_the_edits_are_gone`, `a_waiting_analysis_is_used_once_the_corrections_were_undone`, `opening_a_track_keeps_a_review_of_saved_corrections`, `a_newer_analysis_that_needs_no_answer_ends_the_review`, `an_unsaved_reset_still_asks_about_the_saved_corrections`.
- `ui_buttons.rs`: step 9 of the melody editor test, in both frontends.

Seven of these were not seen to fail first, because the old code replaced everything, they guard what already worked, or they came after the change: `merging_keeps_edits_made_while_the_review_waits`, `replacing_drops_unsaved_edits_once_chosen`, `an_answer_that_cannot_be_stored_keeps_the_review`, `a_waiting_analysis_is_used_once_the_edits_are_gone`, `opening_a_track_keeps_a_review_of_saved_corrections`, `unsaved_edits_do_not_hold_up_another_track` and `an_unsaved_reset_still_asks_about_the_saved_corrections`. The others failed first.

Two tests changed what they expect. `finishing_an_analysis_discards_an_unsaved_midi_melody` recorded the defect, and is now the first test above. `a_waiting_track_whose_corrections_were_undone_is_offered_again` recorded the Plan 20 choice changed above.

Sixteen breakages were made on purpose. Thirteen were caught at first; two tests added and one tightened for the others now catch them all.

## Known limitations

- Opening a track, or reopening a saved attempt, still discards unsaved corrections without asking. (Fixed in [Plan 23](23-ask-before-dropping-edits.md).)
- Merging does not keep deletions: a deleted note comes back if the new analysis finds it. The window says so only when deletions are the only corrections. (Fixed in [Plan 26](26-keep-deleted-notes-deleted.md).)
- After a merge, a corrected note and a new one can share an ID, so a later edit to one may change the other. This was so before this plan; a throwaway test confirmed the shared ID. (Fixed in [Plan 22](22-merged-note-ids.md).)
- The number of corrections in the window is counted when it appears, and does not follow later edits.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: editing while a queue runs, whether the editor can be reached behind the review window (GPUI covers it with a backdrop), and answering the review, with large labels and a screen reader.
