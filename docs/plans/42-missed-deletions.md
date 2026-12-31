# Plan 42 — Deleted notes stay deleted after an analysis that misses them

Status (30 December 2026): merged (PR #36), headless-tested only. Requirement: ANA-04. Depends on Plans 21 and 26.

**Goal:** a melody note that the singer deleted does not come back because one analysis found nothing there and a later one found the note again.

**Before this plan:** Plan 26 worked out what was removed from the latest analysis alone, and recorded this as a limitation. There were two faults:

- After merging an analysis that found nothing there, the melody was the same as the analysis. It counted as uncorrected, so the next analysis replaced it, and brought the note back, without asking.
- If other corrections made the app ask, the merge still added the deleted note, and the window did not count it as left out.

Analysing a song again in the same way gives the same notes, so this needs a change between the two analyses, such as another input mode or a new version of the app.

## Behaviour

1. What was removed stays removed through any number of analyses that find nothing there.
2. The next analysis of such a track asks first, even if deletions are the only corrections. The window counts the new notes that merging leaves out, as before.
3. A note that is there now, the singer's own or one that a merge added, ends the removal for the time it covers.
4. `Replace All with New Automatic` forgets what was removed. `Save Revision` without a change does not, and neither does saving after `Reset to Auto`, which only goes back to the latest analysis. (The reset was changed in [Plan 46](46-saved-reset-forgets.md).)

So a track with a remembered removal asks after every new analysis until the singer takes a whole one.

## Design

As in Plan 26, the removal is worked out, not stored, and there is no schema change. Each saved melody names the one it was made from. The app follows these back to the last melody of each earlier analysis, and carries what was removed there forward.

A merge that found nothing new and `Replace All` would leave the same melody behind. They are told apart by its mark as corrected, which a merge now also sets if it carries a removal. The first melody of an analysis without that mark ends the search.

An earlier melody or analysis that cannot be read is passed over rather than reported: a failed review would let the new analysis replace every correction (see the limitations).

## Components

- `crates/analysis/src/revision.rs`: `removed_spans` also takes what was removed before; `ReanalysisReview::prepare` too, and reports `merge_has_corrections`.
- `crates/library/src/db.rs`: `removed_before`, used by `publish_pending_reanalysis`.
- `crates/desktop/src/controller.rs`: `review_of`, for saved and unsaved melodies.

No schema, dependency or control changes.

## Slices

- [x] **Merge.** Red: what was removed earlier is not used or reported.
- [x] **Earlier melodies.** Red: nothing is found in them.
- [x] **Question and merge.** Red: the app does not ask, or does not count the note.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, and temporary databases, one of them damaged through a second connection.

- `revision.rs`: `what_was_removed_earlier_stays_removed`, `a_merge_uses_and_reports_what_was_removed_earlier`.
- `db_contracts.rs`: `removals_are_read_from_earlier_melodies_as_far_as_possible`.
- `controller_contracts.rs`: `a_deleted_note_stays_deleted_after_analyses_that_miss_it`, `a_missed_deletion_is_remembered_beside_other_corrections`, `a_note_put_back_or_replaced_is_not_left_out_later`, `deleting_a_note_added_over_a_deleted_one_keeps_both_away`.

The first five were run against functions that ignored earlier removals, and failed as intended. The last two passed when they were written, and have been seen failing only against breakages made on purpose. The first of them guards against remembering too much. No existing assertion was changed.

All 21 breakages made on purpose were caught, one of them only after `deleting_a_note_added_over_a_deleted_one_keeps_both_away` was added for it.

No UI journey was added. The controls are unchanged, and the journeys use the real analysis, which finds the same notes each time.

## Known limitations

- A melody that lost its removal before this plan, by merging an analysis that found nothing there with no other corrections, cannot be told from one that was replaced. It is not helped. One with other corrections is.
- A note kept by a merge and deleted afterwards is not remembered if the analysis then in use has nothing there. A later analysis that finds it brings it back. (Fixed in [Plan 45](45-deleted-kept-notes.md).)
- The other limitations of Plan 26 remain, and what they remove by mistake is now remembered for longer.
- Each earlier analysis merged since the last whole one is read again for every review, on the UI thread. This has not been measured with a real song. (Measured on 31 December 2026 with a made-up song of 5 minutes, in an optimised build on an Apple M4 Pro: 7 ms with one analysis, 23 ms with three merged in a row, 77 ms with ten.)
- Found while reading the code, and not changed here: if the latest saved melody or its analysis cannot be read when a new analysis finishes, that analysis is used without asking, and the corrections are no longer in use. (Fixed in [Plan 43](43-unreadable-melodies.md).)

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- The [native checklist](../testing/native-checklist.md) cannot make an analysis miss a note, so it lists this under "Not covered". The window itself is in its section 5. No screenshot was taken, as nothing on screen changed and the Mac's screen was locked on 30 December 2026.
