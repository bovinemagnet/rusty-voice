# Plan 22 — Give every note in a merged melody its own ID

Status (25 December 2026): implemented on `fix/merged-note-ids`, headless-tested only. Requirement: ANA-04. Depends on Plans 3 and 21.

**Goal:** An edit changes the note it was meant for.

**Before this plan:** the melody editor finds a note by its ID and takes the first match. Every analysis numbers its notes from 1, and `Keep My Edits + Merge New Regions` put the corrected notes beside the new ones without checking for repeats. Editing one note could then change, exclude or delete another. The shared ID was saved with the melody.

## Behaviour

1. In a merged melody no two notes share an ID. The new notes keep theirs, so they still equal the analysis; a corrected note that has the same one gets another.
2. A melody saved with shared IDs is given separate ones when it is read, the same ones each time. The stored revision is not rewritten, and the track does not look unsaved.
3. The selected note is cleared when another melody takes its place: after an analysis, a merge or replacement, on opening a track, and on reopening an attempt. Its ID may mean another note there. MIDI import already did this.

Edits already made to the wrong note cannot be found or undone.

## Components

- `crates/analysis/src/revision.rs`: `separate_note_ids`, used by `ReanalysisReview::prepare`.
- `crates/library/src/db.rs`: `read_notes`, used by both reads of a stored revision.
- `crates/desktop/src/controller.rs`: clears the selection where the open melody is replaced.

No schema, dependency or control changes. Scores and attempts only record note IDs, and never look a note up by one.

## Slices

- [x] **Merge.** Red: merged notes share an ID; an edit changes the wrong note.
- [x] **Stored melodies.** Red: a melody saved with shared IDs is read with them.
- [x] **Selection.** Red: the selection survives a new melody.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort` and temporary or in-memory databases.

- `revision.rs`: `merged_notes_never_share_an_id`.
- `db_contracts.rs`: `a_melody_saved_with_shared_note_ids_is_read_with_separate_ones`.
- `controller_contracts.rs`: `editing_a_note_after_a_merge_leaves_the_others_alone`, `deleting_the_kept_notes_leaves_the_analysis_uncorrected`, `replacing_the_melody_clears_the_selected_note`, and an assertion in `reopening_attempt_restores_its_speed`.

All failed first. The first version renumbered the new notes instead, so a melody with every kept note deleted still counted as corrected; the `deleting_the_kept_notes` test failed on it. Nine breakages were made on purpose, and all were caught.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: editing a melody after a merge.
