# Plan 47 — An analysis that cannot be read is not taken for an empty one

Status (31 December 2026): merged (PR #41), headless-tested only. Requirement: ANA-04. Depends on Plans 13, 21, 43 and 46.

**Goal:** a melody whose analysis cannot be read keeps its corrections, and is still known to have them, whatever the singer clicks.

**Before this plan:** the melody editor always needed the notes that the analysis found. If the analysis could not be read, it was given a stand-in: no notes when a track was opened, or the attempt's own melody after `Reopen`. That led to three faults:

- `Reset to Auto` emptied the melody. Plan 43 recorded this as a limitation.
- The emptied melody, once saved, counted as uncorrected. So did one whose last note was deleted by hand.
- After `Reopen` and `Save Revision`, the attempt's melody counted as uncorrected, corrections and all.

In the last two, the next analysis replaced the melody without asking. For a saved reset this was tried on the version before Plan 46 too, with the same result.

It also worked the other way. From reading the code, a melody without corrections counted as corrected once it was opened and saved unchanged, so the app asked about it for nothing.

## Behaviour

If the analysis of a melody cannot be read (since [Plan 48](48-recover-damaged-analyses.md), only if its notes cannot be recovered either):

1. `Reset to Auto` is disabled. A line under the buttons says why, and what to do: "This melody cannot be reset, as its analysis could not be read. Analyse the track again to get automatic notes."
2. The melody counts as corrected when it is saved, so the next analysis is asked about.
3. An uncorrected melody is an exception. It has just what its analysis found, so it can be changed and reset, and is replaced unasked if nothing was changed.

After a new analysis is used, whether merged or not, the reset works again. Damage that happens while the track is open changes nothing until it is opened again or an attempt is reopened, as the notes are still in memory. An analysis that found no notes can be gone back to as before.

## Design

The editor now holds the automatic notes only if they are known. All else follows from that: with none, there is nothing to reset to, and no melody equals them. The two places that open a melody from the library share one function that decides this.

## Components

- `crates/analysis/src/revision.rs`: `MelodyEditor::without_analysis`, `can_reset`.
- `crates/desktop/src/controller.rs`: `melody_editor`, `reset_unavailable_reason`.
- `views_practice.rs` and `gpui_app/views.rs`: the disabled button and the line.

No schema or dependency changes.

## Slices

- [x] **Reset.** Red: the melody is emptied.
- [x] **Melody emptied by hand, and `Reopen`.** Red: the app does not ask.
- [x] **Button and line, in both frontends.** Red: no line is shown.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, and temporary databases damaged through a second connection.

- `controller_contracts.rs`: `a_melody_whose_analysis_cannot_be_read_is_not_reset`, `a_melody_emptied_without_its_analysis_is_asked_about`, `a_reopened_melody_saved_without_its_analysis_is_still_corrected`, `an_uncorrected_melody_stands_in_for_its_analysis`, `a_known_analysis_can_be_gone_back_to`, `a_track_without_a_melody_has_nothing_to_reset`, `an_earlier_melody_does_not_stand_in_for_a_later_analysis`.
- `ui_buttons.rs`: `unreadable_analysis`, in both frontends. Like `damaged_attempt_and_preset` (Plan 37) and `unreadable_melody` (Plan 43), it damages the library file through SQLite, as no control can do that. All else goes through rendered controls.

The first four controller tests and the UI test failed against the old behaviour as intended. The third first failed only for want of the explanation, and its checks were reordered to see that the app did not ask. The next two guard behaviour that was already right, and passed. The last was added after the change. No existing assertion was changed.

Of 15 breakages made on purpose, 14 were caught. The other one takes the notes of an uncorrected melody even if its analysis can be read. That changes nothing: a melody is only saved as uncorrected if its notes equal those of its analysis. `a_track_without_a_melody_has_nothing_to_reset` has not been seen failing.

## Known limitations

- The notes that a damaged analysis found are often still in the first melody saved with it, and could be read from there. Then the melody could be reset, and deletions told. This was not tried. (Done in [Plan 48](48-recover-damaged-analyses.md).)
- An attempt may have been sung to an earlier, uncorrected analysis. If the one in use cannot be read, that melody counts as corrected once it is reopened and saved, and the app asks about it.
- A melody that was already saved as uncorrected by one of these faults stays so.
- The other limitations of Plan 43 remain.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- The disabled button and the line, and how the line wraps in the narrow column, have not been seen in a native window, and no screenshot was taken, as the Mac's screen was locked. They need a damaged library, so the [native checklist](../testing/native-checklist.md) lists them under "Not covered".
