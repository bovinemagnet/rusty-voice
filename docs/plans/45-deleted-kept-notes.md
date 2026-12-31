# Plan 45 — A note deleted after a merge stays deleted

Status (31 December 2026): merged (PR #39), headless-tested only. Requirement: ANA-04. Depends on Plans 21, 26, 42 and 44.

**Goal:** a melody note that the singer corrected, kept in a merge and then deleted does not come back with a later analysis.

**Before this plan:** what was removed is worked out from the notes that analyses found (Plans 26 and 42). If the analysis in use found nothing where the corrected note was, deleting that note left no trace. Plan 42 recorded this as a limitation. There were three faults when a later analysis found the note again:

- If other corrections were left, merging brought the note back, and the window did not count it as left out.
- If it was the only correction, the new analysis was used without asking.
- If the deletion was not saved yet, and nothing else was corrected, the app asked about the saved melody instead of the one on screen. Merging then brought the corrected note back.

## Behaviour

1. A corrected note that an analysis had once found is remembered as removed when it is deleted, through any number of merges.
2. This holds whether or not the deletion is saved.
3. A corrected note that is still there is kept, as before, and leaves nothing out.
4. A note that the singer added where no analysis had found one is not remembered when it is deleted. This was already so before a merge, and now stays so after one.
5. `Replace All with New Automatic` still forgets everything removed before it.

`Reset to Auto` followed by `Save Revision` now counts as deleting the corrected notes that a merge kept, as it leaves the same melody behind. So the next analysis is asked about, where it used to be used at once. An unsaved reset changes nothing: the app still asks about the saved corrections (Plan 21). (The saved one was changed in [Plan 46](46-saved-reset-forgets.md).)

## Design

`removed_before` goes back through the earlier melodies. It now carries forward not only the time that was removed, but also the time where the singer had corrected a note that had been found. As long as the corrected note is there, its time does not count as removed. Once it is gone, it does. Nothing more is stored or read.

For an unsaved melody that equals the analysis in use, the editor knows whether that came from a reset or from deleting notes.

## Components

- `crates/analysis/src/revision.rs`: `is_correction`, taken out of `ReanalysisReview::prepare` so that both use one rule.
- `crates/library/src/db.rs`: `removed_before`.
- `crates/desktop/src/controller.rs`: `unsaved_corrections`, `review_of`.

No schema, dependency or control changes.

## Slices

- [x] **Saved deletion.** Red: the note is not counted, or the app does not ask.
- [x] **Unsaved deletion.** Red: the app asks about the saved melody.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort` and temporary databases.

- `controller_contracts.rs`: `a_kept_note_deleted_later_stays_deleted`, `a_saved_reset_after_a_merge_is_asked_about`, `a_kept_note_that_is_still_there_leaves_nothing_out`, `an_added_note_deleted_after_a_merge_is_not_remembered`, `corrections_dropped_on_screen_are_not_lost_unasked`.

The first two failed against the old behaviour as intended. The first failed again, for the unsaved deletion, once the saved one worked. The other three guard against remembering too much, and passed against the old behaviour. No existing assertion was changed.

Of 17 breakages made on purpose, 14 were caught, and each new test was seen failing against at least one. The other three change nothing:

- Two leave out the excluded or the approved mark when telling whether a note was corrected. Every edit that sets one also marks the note as edited or added.
- One counts a corrected note that is still there as removed. A new note that overlaps a corrected one is left out before that is looked at.

No UI journey was added. The controls are unchanged, and the journeys use the real analysis, which finds the same notes each time.

## Known limitations

- A corrected note that was moved to a time where no analysis had found one is not remembered there when it is deleted. Its old place is.
- If an unsaved deletion of the only corrected note is undone and then redone, the app takes it for a reset, and asks about the saved melody. (Fixed in [Plan 46](46-saved-reset-forgets.md).)
- The app cannot tell a saved reset from deleting each corrected note, so it asks after both. After a reset, it asks at every later analysis until `Replace All with New Automatic`, saying that the track has deleted notes, even if each analysis finds the note again at slightly different times. Nothing is lost by either answer then. This was tried once, and has no test. (Fixed in [Plan 46](46-saved-reset-forgets.md).)
- The other limitations of Plans 26, 42 and 44 remain, apart from the one about notes kept by a merge.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- The [native checklist](../testing/native-checklist.md) cannot make an analysis miss a note, so it lists this under "Not covered". No screenshot was taken, as nothing on screen changed and the Mac's screen was locked.
