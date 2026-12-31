# Plan 44 — The app says when deleted notes can no longer be told

Status (31 December 2026): merged (PR #38), headless-tested only. Requirement: ANA-04. Depends on Plans 42 and 43.

**Goal:** if part of a melody's history is damaged, so that the notes deleted there are no longer known, the app asks before it uses a new analysis, and warns that merging may bring those notes back.

**Before this plan:** Plan 42 finds what was deleted before the latest analysis by going back through earlier melodies and analyses. One that could not be read counted as having no deletions, and nothing told the singer. There were two faults:

- If deletions were the only corrections left, after `Reset to Auto` and `Save Revision`, the new analysis was used without asking. (Changed in [Plan 46](46-saved-reset-forgets.md), if the reset changed the melody.)
- If other corrections made the app ask, merging brought the deleted note back without a warning.

This plan does not bring the lost knowledge back. Merging can still return a deleted note, but no longer without saying so.

## Behaviour

1. If something that is needed to tell what was deleted cannot be read, the app asks, and says that merging may bring deleted notes back. All three answers work. (Since [Plan 48](48-recover-damaged-analyses.md), the notes of an analysis can often be recovered.)
2. `Replace All with New Automatic` ends this, as nothing before it matters any longer.
3. So does `Keep My Edits + Merge New Regions` if the merged melody is the same as the new analysis. With other corrections, the app warns again at each new analysis until the singer takes a whole one.
4. After `Cancel (Keep Existing)`, the next analysis is asked about again.
5. Only the last melody made from each analysis shows what was deleted from it. Damage to the ones before it loses nothing, and adds no warning.

The warning now reads "An earlier version of it could not be read", as either a melody or an analysis may be damaged. It read "Its earlier analysis could not be read".

## Design

`removed_before` now also returns whether everything it needed could be read, and `review_melody` passes this on with what it already knew of the latest analysis. A melody that names an earlier one which is missing counts as not known either.

The search reads the notes of only the last melody of each analysis. For the others it reads which analysis they belong to and whether they were corrected.

## Components

- `crates/library/src/db.rs`: `removed_before`, `review_melody`.
- `crates/desktop/src/controller.rs`: `review_of`, `review_prompt`.

No schema, dependency or control changes.

## Slices

- [x] **Library.** Red: damaged history counts as fully known.
- [x] **Question.** Red: the new analysis is used without asking.
- [x] **Warning.** Red: the question does not mention the damage.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, and temporary databases damaged through a second connection. Only the first analysis or its last melody is damaged, so that the latest ones stay whole.

- `db_contracts.rs`: `a_melody_that_is_not_needed_may_be_damaged`, and `removals_are_read_from_earlier_melodies_as_far_as_possible`, extended.
- `controller_contracts.rs`: `deletions_before_what_cannot_be_read_are_asked_about`, `a_merge_warns_of_deletions_before_what_cannot_be_read`, `damage_before_a_whole_analysis_is_not_asked_about`.

Existing assertions changed:

- `removals_are_read_from_earlier_melodies_as_far_as_possible` expects the same deletions as before, and now also whether they are all known.
- `corrections_of_an_analysis_that_cannot_be_read_are_asked_about` and `deletions_from_an_analysis_that_cannot_be_read_are_asked_about` expect the new wording.

All of these except `damage_before_a_whole_analysis_is_not_asked_about` failed against the old behaviour as intended. That one guards against asking too often, which the old code did not do. It has been seen failing against breakages made on purpose.

All 19 breakages made on purpose were caught.

No UI journey was added, as no control changed.

## Known limitations

- What was deleted could sometimes be worked out from another copy: the first melody of an analysis usually holds the same notes. This is not tried.
- With other corrections, the warning comes back at each new analysis, even after a merge has brought the deleted note back. Only `Replace All with New Automatic` ends it, and that gives up the corrections.
- Any failure to read counts as damage, including a passing one. Further back in the history this had no effect on a question before, and now it adds the warning.
- If the analysis in use cannot be read, the app now also asks in a rare case where a merge had already covered every deleted note.
- The other limitations of Plans 42 and 43 remain, apart from the one about earlier analyses.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- The fault needs a damaged library, which the [native checklist](../testing/native-checklist.md) does not make, so it lists this under "Not covered". The new wording has not been seen in a window, and no screenshot was taken, as the Mac's screen was locked.
