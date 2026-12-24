# Plan 18 — Stop an import

Status (24 December 2026): implemented on `feature/stop-import`, headless-tested only; no large real library or network drive tried. Requirements: LIB-01, LIB-02. Depends on Plan 16.

**Goal:** A singer who scans the wrong folder, or a very large one, can stop the scan without closing the app.

**Before this plan:** the worker could already stop between files, but only closing the app or deleting all data made it do so.

## Behaviour

1. `Stop Import` is beside `Scan Folder…` in both frontends. It is always shown, and disabled when there is nothing to stop, so the toolbar does not move during short imports.
2. It stops every import, including any waiting behind the one being scanned. An import started afterwards is not affected.
3. Tracks already listed stay, and their analysis goes on. It can be paused or cancelled in the analysis queue as before.
4. The status message reads "Stopping the import…" while the file being read is finished, then "Import stopped." with the totals. Imports stopped together are reported as one.
5. An import that ends before it can be stopped is reported as complete.

Files read in the last moment before the stop, up to 250 ms of scanning unless the app was busy, are not listed. Scanning the folder again adds them.

## Components

- `crates/desktop/src/controller.rs`: `can_stop_import`, `stop_imports` and `report_import`. A stopped import stays on the running list until the worker reports its end, so groups already sent are still saved.
- `crates/desktop/src/views_library.rs` and `crates/desktop/src/gpui_app/views.rs`: the button.

The worker is unchanged.

## Slices

- [x] **Controller.** Red: stopping sets the cancel flag, keeps what was found and reports the totals; imports stopped together are reported as one, and a later one goes on. Kept as before: an import that has already ended is reported as complete; stopping without an import changes nothing.
- [x] **Button.** Red: the button is missing. Then it stops a real scan in both frontends, and importing works again afterwards.
- [x] Full validation, and both UI suites with `ui_compare`.

## Tests

Test seams: `FakeWorkerPort` events for the controller. The button test uses the real worker and gives it one file thousands of times, which keeps the scan going but lists one track. If the scan ended first, the button would be disabled and the test would fail.

- `crates/desktop/tests/controller_contracts.rs`: `stopping_an_import_keeps_the_tracks_found_so_far`, `an_import_that_ends_before_it_can_be_stopped_is_reported_as_complete`, `imports_stopped_together_are_reported_as_one_and_a_later_one_goes_on`, `stopping_without_an_import_changes_nothing`.
- `crates/desktop/tests/ui_buttons.rs`: `egui_stop_import`, `gpui_stop_import`.

The first and third controller tests failed against empty stubs, and the egui button test failed because there was no button; the GPUI one was first run with the button in place. The other two controller tests passed at once, as they describe behaviour to keep. Eight breakages were then made on purpose, and all were caught.

Stopping a scan in the worker is covered by `a_song_loads_and_tracks_arrive_while_a_folder_is_scanned` (Plan 16).

## Known limitations

- The file being read is finished first, so stopping can take a moment with a very large file or a slow drive.
- Tracks added by mistake are deleted one at a time.

## Commands

As in [Plan 16](16-incremental-import.md#commands).

## Remaining validation

- In a native window: stop a scan of a large real folder, and one on a slow or network drive. Check the button with a screen reader.
