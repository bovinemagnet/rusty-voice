# Plan 43 — Corrections that cannot be read are not replaced unasked

Status (30 December 2026): merged (PR #37), headless-tested only. Requirement: ANA-04. Depends on Plans 3, 21 and 42.

**Goal:** a new analysis never takes the place of the singer's corrections without asking, even when the saved melody, or the analysis it was made from, cannot be read.

**Before this plan:** reading either one could fail, and the app took that as "no corrections". There were four faults:

- The new analysis was used without asking. The corrections stayed in the library file but were no longer in use.
- An analysis already waiting for an answer was not asked about after a restart.
- If only the earlier analysis was damaged, `Save Revision` did nothing and gave no message once the track had been opened again.
- Stopping an analysis of such a track left it listed as being analysed.

## Behaviour

1. **The saved melody cannot be read.** The app asks, and says why. `Replace All with New Automatic` uses the new analysis, and `Cancel (Keep Existing)` leaves everything as it was. `Keep My Edits + Merge New Regions` is not shown, as there is nothing to merge.
2. **Only the earlier analysis cannot be read.** The corrections themselves can be, so all three answers work. Which notes were deleted cannot be told, and the window says that merging may bring them back. (Since [Plan 48](48-recover-damaged-analyses.md), only if they cannot be recovered.)
3. The question comes again after a restart, until it is answered.
4. A melody that can be read and has no corrections is still replaced without asking.
5. A track whose analysis cannot be read is listed as `needs_review` once a job ends without replacing it.

## Design

`review_of` no longer returns an error that a caller could overlook. It returns nothing to ask, corrections to compare, or a melody that cannot be read.

The window and the merge now compare melodies through one function, `review_melody`, so that they cannot disagree. Replacing a melody reads only its ID, so damage does not stop it.

## Components

- `crates/library/src/db.rs`: `review_melody`, `publish_pending_reanalysis`, `restore_track_analysis_status`.
- `crates/desktop/src/controller.rs`: `MelodyReview`, `review_of`, `review_prompt`, `review_can_merge`; an opened melody names its own analysis when that cannot be read.
- `crates/desktop/src/app.rs`, `crates/desktop/src/gpui_app/mod.rs`: the merge button is shown only when merging is possible.

No schema or dependency changes.

## Slices

- [x] **Unreadable melody.** Red: it is replaced without asking.
- [x] **Unreadable analysis.** Red: the same, `Save Revision` does nothing, and the track stays listed as being analysed.
- [x] **Window.** Red: see Tests.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, and temporary databases damaged through a second connection. Damage is tried with the track open, opened afterwards and not open.

- `controller_contracts.rs`: `a_melody_that_cannot_be_read_is_not_replaced_unasked`, `a_melody_that_cannot_be_read_can_be_replaced`, `corrections_of_an_analysis_that_cannot_be_read_are_asked_about`, `deletions_from_an_analysis_that_cannot_be_read_are_asked_about`, `a_melody_whose_analysis_cannot_be_read_can_still_be_saved`, `a_track_whose_analysis_cannot_be_read_is_not_left_analysing`, `an_uncorrected_melody_is_replaced_unasked_without_its_analysis`, `a_covered_deletion_is_not_asked_about`, `saving_the_open_melody_makes_it_readable_again`.
- `db_contracts.rs`: `a_published_melody_names_the_one_it_replaces`.
- `ui_buttons.rs`: `unreadable_melody`, in both frontends. It damages the library file as Plan 37 describes.

Five of the controller tests failed against the old behaviour as intended. The other six did not fail against it: two passed there, and four were first run after the change. `a_melody_that_cannot_be_read_can_be_replaced` has since been given a check that the question came first, and it, `a_covered_deletion_is_not_asked_about`, `a_published_melody_names_the_one_it_replaces` and `unreadable_melody` have been seen failing against breakages made on purpose. `an_uncorrected_melody_is_replaced_unasked_without_its_analysis` and `saving_the_open_melody_makes_it_readable_again` have not been seen failing. They record behaviour that was already right. No existing assertion was changed.

Of 27 breakages made on purpose, 26 were caught, two of them only after `a_covered_deletion_is_not_asked_about` and `a_published_melody_names_the_one_it_replaces` were added for them. The last one reads the old analysis of an uncorrected melody, which costs time but gives the same answer.

## Known limitations

- What was removed before an earlier analysis (Plan 42) is still forgotten if that analysis, or the melody made from it, cannot be read. Merging then brings the note back and the window does not warn of it. If that removal was the only correction left, after `Reset to Auto` and `Save Revision`, the new analysis is used without asking. Both were tried once, and have no test. (Since [Plan 44](44-unreadable-history.md) the app asks and warns in both cases. The note is still forgotten.)
- If the damaged melody is still open, the corrections on screen are whole, but the window cannot merge them, and `Replace All with New Automatic` drops them. `Cancel (Keep Existing)` and then `Save Revision` stores them again.
- A review of unsaved edits now reads the old analysis from the library file rather than from memory. As in Plan 42, the time this takes has not been measured with a real song.
- A damaged melody cannot be repaired, and earlier saved versions of it are not offered.
- The app asks about a melody that cannot be read even if it had no corrections, as it does not look further.
- Any failure to read counts as damage, including a passing one. `Cancel (Keep Existing)` then discards the new analysis, as it always does.
- If a melody becomes unreadable while its question is on screen, `Keep My Edits + Merge New Regions` is still shown. It reports an error and the question stays.
- With an unreadable analysis, `Reset to Auto` empties the melody, as there is nothing to go back to. `Undo` brings it back. (Fixed in [Plan 47](47-reset-without-an-analysis.md).)
- A waiting analysis that cannot itself be read is still not asked about. The corrections stay in use.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- The fault needs a damaged library, which the [native checklist](../testing/native-checklist.md) does not make, so it lists this under "Not covered". How the window looks without its first button has not been seen, and no screenshot was taken, as the Mac's screen was locked on 30 December 2026.
