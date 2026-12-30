# Plan 35 — Attempts and presets that cannot be read

Status (30 December 2026): merged (PR #29), headless-tested only. Requirements: HIS-01, PRO-01, PRA-04. Depends on Plans 32 and 33.

**Goal:** when attempts or presets cannot be read, the app says so and does not offer another singer's or track's presets instead.

**Before this plan:** when the singer changed and the new singer's attempts or presets could not be read, there was no error. The previous singer's presets stayed on screen and could be loaded, and the attempts panel looked empty. One damaged row was enough. Opening a track had a similar fault: it gave an error, but kept the previous track's presets, and changed the key to that of one of them.

The controller also kept the previous attempts, but the attempts panel lists only those of the active singer and the open track, so these were not shown. They are now dropped as well.

## Behaviour

1. When the active singer changes or a track is opened, the lists of attempts and presets are emptied before the new ones are read.
2. If one of them cannot be read, it stays empty and an error says which. The other is still shown.
3. Choosing the profile that is already active reads the lists again. If that fails, they stay as they were, with an error.
4. Nothing is deleted: once the history can be read, choosing the profile or opening the track shows it again.

## Components

- `crates/desktop/src/controller.rs`: `load_history` and `clear_history`, used by `switch_profile` (and so by adding and deleting a profile) and by opening a track. `delete_all_local_data` uses `clear_history` for what it did before.

The lists read again after saving a preset, or saving or deleting an attempt, are the same singer's for the same track, so they still stay as they were if that fails.

No view, schema or dependency changes.

## Slices

- [x] **Changing singer.** Red: the controller keeps the previous singer's list, and gives no error.
- [x] **Choosing the same singer.** Red: no error.
- [x] **Opening a track.** Red: the controller keeps the previous track's list, and takes the key from its preset.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort`, and temporary databases in which a second connection damages one attempt or one preset.

- `controller_contracts.rs`: `a_singer_whose_history_cannot_be_read_is_not_shown_the_last_ones`, `a_singers_own_history_stays_when_it_cannot_be_read_again`, `a_track_whose_history_cannot_be_read_is_not_shown_the_last_ones`, `deleting_everything_forgets_the_history_shown`.

The first three failed first. The last guards what already worked. No existing test was changed. (Since [Plan 37](37-one-damaged-attempt.md), the first three rename a column on the disk, as one damaged row no longer makes a list unreadable.)

Sixteen breakages were made on purpose. Two survived at first. One, keeping the lists when everything is deleted, led to the last test and is now caught. The other empties the lists on a change of singer only if a track is open. It makes no difference that can be seen: the lists are used only with a track open, and opening one empties them.

Adding a profile is not tested with a failed read, as a new profile has nothing to damage. It uses the same code.

## Known limitations

- One damaged attempt hides all of that singer's attempts for the track, and the same goes for presets. (Fixed in [Plan 37](37-one-damaged-attempt.md): only the damaged one is left out.) The app offers no way to repair or remove it other than deleting the profile, the track's data or everything.
- If both lists cannot be read, only the error about the attempts is shown.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- None by hand: the fault needs a damaged database, which the native checklist does not make.
