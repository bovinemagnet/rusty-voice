# Plan 37 — One damaged attempt or preset does not hide the others

Status (30 December 2026): merged (PR #31), headless-tested only. Requirements: HIS-01, PRA-04. Depends on Plan 35.

**Goal:** a saved attempt or preset that cannot be read is left out and mentioned, and the rest are listed.

**Before this plan:** the first damaged row ended the read. One damaged attempt hid every attempt of that singer for the track, and gave an error at each new pass, which was saved but not listed. The same went for presets. Plan 35 recorded this as a limitation.

## Behaviour

1. Attempts and presets that can be read are listed, in the same order as before.
2. If any cannot be read, a line says how many: "Could not read 2 saved attempts for this track." It stands in the panel of attempts, or beside the presets, also when nothing else is listed there.
3. The line is about the singer and the track, not the phrase and settings on screen: a damaged attempt cannot say which it belongs to.
4. It is not an error message, which would come back after every pass. It goes when the singer or track changes, or when the attempts can be read again.
5. Passes, deletions and new presets work as usual beside damaged ones.
6. Nothing damaged is deleted or changed. A damaged attempt keeps its take.
7. When the library itself cannot be read, that is still an error, as in Plan 35.

A row counts as damaged when a column has the wrong type, or when an attempt's summary or settings are not valid. An unknown difficulty is still read as Standard, as before.

## Components

- `crates/library/src/db.rs`: `list_attempts` and `list_presets` also return how many rows could not be read. `leave_out_damaged` tells a damaged row from a failed query.
- `crates/desktop/src/controller.rs`: the two counts, kept wherever the lists are read; `unreadable_attempts_readout` and `unreadable_presets_readout`.
- `crates/desktop/src/views_practice.rs` and `crates/desktop/src/gpui_app/views.rs`: the two lines.

No schema or dependency changes.

## Slices

- [x] **Reading.** Red: one damaged row fails the read.
- [x] **Controller.** Red: the damaged attempt is still listed from before, or a new pass is not listed, and nothing says so.
- [x] **Controls.** Red: no line appears in either frontend.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: temporary databases in which a second connection damages rows, `FakeWorkerPort` and `FakeAudioPort`. The controls test changes the library file behind the running app, as a fault from outside it, and then starts the app again. This is an exception to the rule that UI tests only read the database. It is in `ui_buttons.rs`; the shared journeys keep to the rule.

- `db_contracts.rs`: `a_damaged_row_is_left_out_and_counted` (every column that can be damaged alone), `a_failed_query_is_not_taken_for_damaged_rows`.
- `controller_contracts.rs`: `a_damaged_attempt_or_preset_hides_only_itself`, `practice_goes_on_with_damaged_attempts_and_presets`, `the_count_of_damaged_attempts_is_not_carried_over`.
- `ui_buttons.rs`: `damaged_attempt_and_preset`, in both frontends.

All failed first except `a_failed_query_is_not_taken_for_damaged_rows`, which guards what already worked.

**Changed tests:** three tests of Plan 35 damaged one row to make a whole list unreadable. That no longer does so, so they now rename a column on the disk. What they expect is the same.

Eighteen breakages were made on purpose, in the library, the controller and both frontends, and all were caught.

## Known limitations

- A damaged attempt or preset cannot be repaired or removed alone in the app. Deleting the profile, the track's data or everything removes it. (Removing: fixed in [Plan 41](41-delete-damaged-attempts.md).)
- Opening a track takes the key and difficulty from the newest preset that can be read, which may be an older one than before the damage.
- Damaged attempts are missing from the progress lines too.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- None by hand: the fault needs a damaged database, which the native checklist does not make. How the lines look in a real window has not been seen, and no screenshot was taken, as the Mac's screen was locked.
