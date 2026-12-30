# Plan 26 — Keep deleted notes deleted when merging

Status (28 December 2026): merged (PR #20), headless-tested only. Requirement: ANA-04. Depends on Plans 21 and 22.

**Goal:** After a new analysis, `Keep My Edits + Merge New Regions` does not bring back what the singer removed.

**Before this plan:** the merge kept changed and added notes only. A deleted note came back if the new analysis found it, and the window said so only when deletions were the only corrections. Plan 21 recorded this as a limitation.

## Behaviour

1. **What was removed** is the time where the analysis behind the melody has a note and the melody has none. Deleting a note removes its time. So does shortening or moving one, or importing a MIDI melody that is silent there.
2. **A merge leaves out a new note** if more than half of it lies in removed time, whatever its pitch. Corrected notes already keep new ones out by time alone. One that only touches removed time, or lies mostly beside it, is added.
3. **The window says how many** new notes a merge leaves out for this reason. `Replace All with New Automatic` still uses them all.
4. **It lasts.** The merged melody lacks notes that the new analysis has, so the next merge sees the same removal. It works for melodies saved before this plan too.
5. A merged melody with something left out counts as corrected, so the next analysis of that track asks again. Before, a melody whose only corrections were deletions was asked about once.

## Design

The removal is worked out, not stored: each saved melody names its analysis, which is kept. So there is no schema change.

Notes are compared by time, not by ID. Every analysis numbers its notes from 1, so the singer's own note can have the ID of one that was left out, which would then look as if it were still there.

## Components

- `crates/analysis/src/revision.rs`: `removed_spans` and `mostly_in`; `ReanalysisReview::prepare` takes the notes of the earlier analysis too, and reports `left_out_count`.
- `crates/library/src/db.rs`: `get_analysis_notes`, used by `publish_pending_reanalysis`.
- `crates/desktop/src/controller.rs`: `review_of` and `review_prompt`.

No schema, dependency or control changes.

## Slices

- [x] **Merge.** Red: removed notes come back, at once or after a second merge.
- [x] **Window.** Red: it says that merging may bring notes back, and does not count any.
- [x] **Controls.** Red: the note is back in the editor, in both frontends.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort` and temporary databases. The controls test uses the real worker, analysis and database.

- `revision.rs`: `merging_leaves_out_notes_where_one_was_deleted`, `merging_leaves_out_notes_where_one_was_shortened_moved_or_replaced`, `a_deleted_note_stays_deleted_through_later_merges`.
- `controller_contracts.rs`: `a_merge_adds_new_notes_beside_a_deleted_one`, `a_deleted_note_is_asked_about_and_stays_deleted`.
- `ui_buttons.rs`: step 11 of the melody editor test, in both frontends.

All failed first.

One test changed what it expects. `a_deleted_note_is_asked_about_too` recorded the old behaviour: the note came back, the window warned of it, and the next analysis did not ask. It is now `a_deleted_note_is_asked_about_and_stays_deleted`.

Fifteen breakages were made on purpose, and all were caught.

## Known limitations

- If an analysis finds nothing where a note was deleted, the merged melody no longer shows that anything was removed there. A later analysis that finds the note again brings it back. (Fixed in [Plan 42](42-missed-deletions.md).)
- A better note found where one was deleted is left out too. The window counts it, but does not show it.
- When one merge keeps a short corrected note instead of a longer new one, the rest of the longer note counts as removed in the next merge.
- As before, the numbers in the window are counted when it appears, and do not follow later edits.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Section 5 of the [native checklist](../testing/native-checklist.md), in both frontends.
