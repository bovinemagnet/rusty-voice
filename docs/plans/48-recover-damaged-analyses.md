# Plan 48 — The notes of a damaged analysis are recovered where possible

Status (31 December 2026): implemented on `fix/recover-damaged-analyses`, headless-tested only. Requirement: ANA-04. Depends on Plans 42, 43, 44 and 47.

**Goal:** if an analysis cannot be read, the app still knows which notes it found, wherever the library holds them a second time.

**Before this plan:** those notes counted as lost. `Reset to Auto` was disabled (Plan 47), and the app warned that merging a new analysis may bring deleted notes back (Plans 43 and 44).

An analysis and its first melody are saved together, and unless a merge kept corrections, that melody has just the notes that the analysis found.

## Behaviour

If an analysis cannot be read, but its first melody can, and is marked as uncorrected:

1. `Reset to Auto` works, and goes back to what the analysis found. This holds after `Reopen` too.
2. The notes deleted from it are known. A merge leaves them out, and the window counts them instead of warning.
3. The same goes for earlier analyses, for what was removed before the one in use.

Only the notes are recovered. The pitch contour, the separated stems and the quality of the analysis stay lost. The error is still shown when the track is opened, and the track is still listed as `needs_review` where Plan 43 says so.

**Not recovered:** an analysis that was put into use with `Keep My Edits + Merge New Regions` while there was something to keep, whether corrected notes or remembered deletions. Its first melody is marked as corrected. Then all is as in Plans 43, 44 and 47, except that a melody which was reset and saved since still stands in while it is in use (Plan 47).

## Design

`get_analysis_notes` falls back to the first melody saved with the analysis. The review of a new analysis, a merge and `removed_before` all use it already. Opening a track and reopening an attempt now use it too. Nothing is written to the library, and there is no schema change.

Only the first melody counts, and only if it is marked as uncorrected. A later one with that mark may have other notes, for two reasons: the faults that Plan 47 put right, and the first version of the app, in which `Replace All with New Automatic` saved the new notes under the analysis before.

Every place that ever saved a melody was looked up in the history of the code. In all versions, a first melody marked as uncorrected has the notes of its analysis.

## Components

- `crates/library/src/db.rs`: `get_analysis_notes`, `first_uncorrected_melody`.
- `crates/desktop/src/controller.rs`: `finish_open_decoded_track`, `restore_attempt`.

No schema, dependency or control changes.

## Slices

- [x] **Damage fixtures.** They now damage the first melody as well, and passed on the unchanged code.
- [x] **Library.** Red: the notes are not read.
- [x] **Question and merge, for the analysis in use and earlier ones.** Red: the app warns instead of counting.
- [x] **Reset, after opening and after `Reopen`.** Red: it is unavailable.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, and temporary databases damaged through a second connection.

- `db_contracts.rs`: `the_first_melody_has_the_notes_of_a_damaged_analysis`, `a_damaged_analysis_that_replaced_another_is_recovered_unless_corrections_were_kept`.
- `controller_contracts.rs`: `deletions_from_a_damaged_analysis_are_still_known`, `deletions_before_a_damaged_analysis_are_still_known`, `a_melody_can_be_reset_to_a_damaged_analysis`, `a_reset_melody_stands_in_for_a_damaged_analysis`.
- `ui_buttons.rs`: `unreadable_analysis` now damages the analysis first, and finds the reset enabled. Then it damages the melody too, and finds it disabled.

These failed against the old behaviour as intended, apart from two that were added after the change: `a_reset_melody_stands_in_for_a_damaged_analysis`, for what is left of the stand-in of Plan 47, and `a_damaged_analysis_that_replaced_another_is_recovered_unless_corrections_were_kept`.

Corrected tests: those of Plans 42, 43, 44 and 47 that need an analysis which cannot be read now damage its first melody too. One assertion changed. In `an_earlier_melody_does_not_stand_in_for_a_later_analysis`, the later analysis is now merged with a correction, so the reset is unavailable before the attempt is reopened as well as after.

Of 14 breakages made on purpose, 11 were caught, one of them by the UI scenario too. The other three change nothing in the result:

- One reads the melody before the analysis, and one takes the uncorrected melody in use before either. All three have the same notes.
- One looks for the first melody among those of every track. An analysis belongs to one track, so naming the track only saves time.

## Known limitations

- An analysis merged while there was something to keep cannot be recovered, as above.
- The rest of a damaged analysis cannot be recovered. Analysing the track again makes a new one.
- The other limitations of Plans 43, 44 and 47 remain.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- This needs a damaged library, so the [native checklist](../testing/native-checklist.md) lists it under "Not covered". No screenshot was taken, as no control changed and the Mac's screen was locked.
