# Plan 46 — A saved reset forgets what was removed

Status (31 December 2026): implemented on `fix/no-question-after-a-saved-reset`, headless-tested only. Requirement: ANA-04. Depends on Plans 21, 26, 42, 44 and 45. It changes a rule of Plans 42, 44 and 45.

**Goal:** after `Reset to Auto` and `Save Revision`, a new analysis is used without a question about corrections that the singer has dropped.

**Before this plan:** the app remembers what the singer removed before the analysis in use (Plans 42 and 45), and a saved reset did not end that. It then asked at every later analysis, saying that the track has deleted notes, until the singer chose `Replace All with New Automatic`. This happened even if the analysis in use had found the note again, at slightly different times. Plan 45 made it more common, as corrected notes are now remembered too.

## Behaviour

1. A saved reset takes the whole analysis, as `Replace All with New Automatic` does. What was removed before it is forgotten.
2. Corrections made after the reset are asked about as usual. The question says nothing of those from before it.
3. A reset that changes no note on screen forgets nothing, now or with a later save. It shows nothing, and cannot be undone. So if deletions are all that is left, the app still asks, and `Replace All with New Automatic` ends that.
4. A reset that is not saved changes nothing: the app still asks about the saved corrections (Plan 21).
5. Undoing the reset before saving forgets nothing.
6. Deleting notes, and `Save Revision` without a change, still forget nothing.

**This changes rule 4 of Plan 42**, which said that saving after a reset does not forget what was removed, and the matching part of Plan 45. It also reverses part of Plan 44: after a saved reset that changed the melody, damage to what came before it is no longer asked about, just as after `Replace All`.

If the analysis in use had found a deleted note, a reset already brought the note back and forgot the deletion. Now it does so whether or not that analysis had missed the note. So a note that was deleted before a saved reset can come back, unasked, with a later analysis that finds it.

## Design

A melody saved after a reset names no earlier melody as its parent. `removed_before` already stops there and reports that nothing was removed, so the library crate is unchanged. Only `removed_before` reads the parent. The earlier melodies stay in the database.

The editor notes how many edits could be undone at the time of the reset. The reset stands as long as at least that many can be. This also tells a reset from a deletion that was undone and redone, which Plan 45 could not.

## Components

- `crates/analysis/src/revision.rs`: `MelodyEditor`.
- `crates/desktop/src/controller.rs`: `unsaved_corrections`.

No schema, dependency or control changes.

## Slices

- [x] **Editor.** Red: a melody made after a reset still names its parent.
- [x] **Question.** Red: the app asks after a saved reset, and counts notes left out because of what came before it.
- [x] **Redone deletion.** Red: the app asks about the saved melody.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort` and temporary databases.

- `revision.rs`: `a_reset_melody_has_no_parent`.
- `controller_contracts.rs`: `a_saved_reset_after_a_merge_is_not_asked_about`, `only_corrections_after_a_reset_are_asked_about`, `a_redone_deletion_is_not_taken_for_a_reset`, `an_undone_reset_forgets_nothing`, `damage_before_a_saved_reset_is_not_asked_about`, `a_reset_that_changes_nothing_forgets_nothing`.

The first four failed against the old behaviour as intended. `an_undone_reset_forgets_nothing` guards against forgetting too much, and passed against it. `a_reset_that_changes_nothing_forgets_nothing` does so too, and failed against a first version of this change, in which such a reset did count. `damage_before_a_saved_reset_is_not_asked_about` was added after the change and passed at once, and has been seen failing only against breakages made on purpose.

Corrected tests:

- `a_saved_reset_after_a_merge_is_asked_about` (Plan 45) expected the question that this plan removes. `a_saved_reset_after_a_merge_is_not_asked_about` replaces it.
- `a_covered_deletion_is_not_asked_about` (Plan 43) used a reset to drop the added note, which would now forget the deletion that it is about. It deletes that note instead. Its assertions are unchanged, and it passed with this setup before the change too.

All 14 breakages made on purpose were caught, and each new test was seen failing against at least one.

No UI journey was added. The controls are unchanged, and the journeys use the real analysis, which finds the same notes each time.

## Known limitations

- A melody that was reset and saved before this plan still names its parent, so the app keeps asking about it until `Replace All with New Automatic`.
- If a reset is saved, then undone and saved again, the corrections are back, but what was removed before the analysis in use stays forgotten.
- If something removed is remembered, and undoing a saved correction leaves just what the analysis found, the app now asks about the melody on screen, not the saved one. Merging then leaves out the correction that was undone. It was already so if the note was deleted instead, or if other corrections were left. This was tried once, and has no test.
- The other limitations of Plans 26, 42, 44 and 45 remain.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- The [native checklist](../testing/native-checklist.md) cannot make an analysis miss a note or find it at other times, so it lists this under "Not covered". No screenshot was taken, as nothing on screen changed and the Mac's screen was locked.
