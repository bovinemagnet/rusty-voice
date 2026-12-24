# Plan 16 — Incremental import

Status (24 December 2026): merged (PR #10), headless-tested only; no large real music folder or network drive tried. Requirements: LIB-01, LIB-02, LIB-03 and the PRD's first core journey ("The library lists tracks as metadata arrives. Select one to move it ahead of the background queue"). Depends on Plans 3 and 15.

**Goal:** Tracks appear, can be opened and start their analysis while the rest of the folder is still being scanned.

**Before this plan:** nothing was listed until every file had been read. Scanning a 4-minute WAV took 0.14–0.26 s (release build, file already cached), so 1,000 of them would take minutes. Imports and song loading shared one thread, so no song could be opened during a scan.

## Approach

Chosen by the maintainer on 24 December 2026: the worker sends the scan's results in groups, and the controller saves each group in one transaction and adds only its rows to the list.

Not chosen:

- **Saving from the worker over a second database connection.** Saving is not the slow part: 1,000 tracks in groups of 20 took 47–57 ms in total and at most 3.3 ms a group (release build), and a second writer could bring songs back after everything is deleted.
- **Rebuilding the list for every group.** `refresh_library` reads every melody: about 0.12–0.17 s for 1,000 analysed tracks (release build, corrected in [Plan 17](17-library-row-updates.md)).

## Behaviour

1. New tracks appear at most every 250 ms while a scan runs, and their analysis starts at once.
2. A song can be opened while a scan runs.
3. Each group is saved whole or not at all. The files of a group that could not be saved are listed as failures, and the scan goes on.
4. If the app closes during a scan, the tracks already listed are kept. Scanning the folder again adds the rest. Closing no longer waits for the scan to finish, only for the file being read.
5. The import analysis mode is the one selected when the import started, not when it ended.
6. The status message counts the tracks added so far, unless another message has replaced it. The final totals cover the whole import.
7. A file whose contents changed is listed once more, as before, but scanning it again no longer adds further copies.

Not included: a control to stop an import, and the cost of `refresh_library` after each analysis.

## Components

- `library/src/scanner.rs`: `scan_paths(paths, cancelled, on_file)` handles each file as it is found. `on_file` may take what has been found so far; the rest is returned. `scan_and_probe_paths` wraps it. `ImportReport::updated` holds existing tracks whose path or availability changed.
- `library/src/db.rs`: `in_transaction`, and a lookup by path and content.
- `desktop/src/worker.rs`: a third thread for imports. Groups are sent without blocking; when the event channel is full, the group grows. The end of an import is always delivered.
- `desktop/src/controller.rs`: one record per running import (mode, totals, cancel flag). Events of an import that is not running are ignored.

## Slices

- [x] **Scanner and database.** Red: files are handed over one at a time and cancelling part-way stops the scan; relinked and returned files are reported; a changed file is not added twice; a failed transaction leaves nothing behind.
- [x] **Controller.** Red: tracks appear and are queued during a scan; totals and failures cover all groups; the list matches a full refresh; a group that cannot be saved leaves nothing in the database, queue or list; two imports keep their own modes; another message is not overwritten; groups arriving after everything was deleted are ignored.
- [x] **Worker.** Red: a song loads before a scan submitted earlier has ended; groups arrive before the end; quitting stops the scan; a cancelled import is reported when events are not being read.
- [x] Full validation, and both UI suites with `ui_compare`.

## Tests

Test seams: `scan_paths` takes its cancellation check and file callback as arguments; the controller runs on `FakeWorkerPort` events and a temporary database, with a trigger to make one write fail; the worker tests use the real `BackgroundWorker` and check the order of its events.

- `crates/library/tests/codec_matrix.rs`: `scanning_hands_over_files_as_they_are_found`, `importing_again_reports_returned_and_moved_tracks_and_adds_no_copies`.
- `crates/library/tests/db_contracts.rs`: `a_failed_transaction_leaves_nothing_behind`.
- `crates/desktop/tests/controller_contracts.rs`: `tracks_can_be_used_while_the_folder_is_still_scanned`, `an_import_in_groups_ends_with_the_whole_result`, `a_group_that_cannot_be_saved_is_reported_and_leaves_nothing_behind`, `each_import_keeps_the_mode_it_started_with`, `import_progress_does_not_replace_another_message`, `delete_all_stops_every_import_and_ignores_what_they_had_read`.
- `crates/desktop/tests/worker_and_revisions.rs`: `a_song_loads_and_tracks_arrive_while_a_folder_is_scanned`, `quitting_stops_a_scan`, `a_full_event_queue_loses_no_files_and_no_cancelled_import`, `closing_during_a_scan_keeps_the_tracks_found_so_far`.

The shared UI journeys import through the same path in both frontends.

## Red steps observed

- Scanner and database: the three new tests failed against stubs. The repeated copies were seen separately: scanning a changed file three times gave four rows.
- Controller: five of the six tests failed while the new event was ignored. `import_progress_does_not_replace_another_message` passed, because no count was shown yet.
- Worker: the three thread tests failed on the old worker. `quitting_stops_a_scan` failed there waiting for the first group, before it reached the quitting check; making the new worker ignore quitting shows that the check itself works. `closing_during_a_scan_keeps_the_tracks_found_so_far` was added after the code and passed at once.
- Each of these breakages was then made on purpose and caught: always replacing the message, listing in arrival order, not showing a moved file's new path, keeping part of a failed group, using the current mode instead of the import's own, losing files or a cancellation when the event queue is full, and scanning on after quitting. The mode breakage was missed at first, so that test was made stricter.

## Known limitations

- Files are handed over between files, so one very large or slow file delays those read just before it. Closing also waits for the file being read.
- Rows move as tracks arrive, because the list stays sorted.
- A file whose contents changed keeps its old entry beside the new one. Copies already added by earlier versions are not removed.
- `refresh_library` read every melody each time an analysis ended (since fixed in [Plan 17](17-library-row-updates.md)).
- There is no control to stop an import (since added in [Plan 18](18-stop-import.md)).

## Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --features rusty-voice-desktop/gpui,rusty-voice-desktop/ui-test -- -D warnings
cargo test --workspace --locked
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --test ui_buttons --locked
cargo test -p rusty-voice-desktop --features "gpui,ui-test" --test ui_journeys --test ui_buttons --locked
```

Also run `ui_compare` for both frontends and compare the reports (see `docs/testing/ui-automation.md`).

## Remaining validation

- In a native window: scan a large real music folder, open and play a song during the scan, and quit part-way.
- The same from a slow or network drive.
