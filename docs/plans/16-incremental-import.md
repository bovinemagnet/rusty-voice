# Plan 16 — Incremental import

Status (24 December 2026): in progress on `feature/incremental-import`. Requirements: LIB-01, LIB-02, LIB-03 and the PRD's first core journey ("The library lists tracks as metadata arrives. Select one to move it ahead of the background queue"). Depends on Plans 3 and 15.

**Goal:** Tracks appear, can be opened and start their analysis while the rest of the folder is still being scanned.

**Before this plan:** nothing was listed until every file had been read. Scanning a 4-minute WAV took 0.14–0.26 s (release build, file already cached), so 1,000 of them would take minutes. Imports and song loading shared one thread, so no song could be opened during a scan.

## Approach

Chosen by the maintainer on 24 December 2026: the worker sends the scan's results in groups, and the controller saves each group in one transaction and adds only its rows to the list.

Not chosen:

- **Saving from the worker over a second database connection.** Saving is not the slow part, and a second writer could bring songs back after everything is deleted.
- **Rebuilding the list for every group.** `refresh_library` reads every melody: about 0.6 s for 1,000 analysed tracks (release build).

## Behaviour

1. New tracks appear at most every 250 ms while a scan runs, and their analysis starts at once.
2. A song can be opened while a scan runs.
3. Each group is saved whole or not at all. The files of a group that could not be saved are listed as failures, and the scan goes on.
4. If the app closes during a scan, the tracks already listed are kept. Scanning the folder again adds the rest. Closing no longer waits for the scan to finish.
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

- [ ] **Scanner and database.** Red: files are handed over one at a time and cancelling part-way stops the scan; relinked and returned files are reported; a changed file is not added twice; a failed transaction leaves nothing behind.
- [ ] **Controller.** Red: tracks appear and are queued during a scan; totals and failures cover all groups; the list matches a full refresh; a group that cannot be saved leaves nothing in the database, queue or list; two imports keep their own modes; another message is not overwritten; groups arriving after everything was deleted are ignored.
- [ ] **Worker.** Red: a song loads before a scan submitted earlier has ended; groups arrive before the end; quitting stops the scan; a cancelled import is reported when events are not being read.
- [ ] Full validation, and both UI suites with `ui_compare`.
