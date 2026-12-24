# Plan 17 — Update one row when one track changes

Status (24 December 2026): implemented on `perf/library-list-refresh`, headless-tested only; no large real library tried. Requirements: LIB-02, LIB-03, LIB-04, ANA-04. Depends on Plan 16.

**Goal:** The work done on the UI thread when one track changes does not grow with the library.

**Before this plan:** when an analysis finished, failed, was cancelled or was left for review, `refresh_library` read every track and every melody again. So did rating, relinking or deleting a track, saving its melody and accepting its reanalysis.

## Measured

Release build, macOS arm64, 1,000 analysed tracks with 300 notes each. The time is that of the `poll_background_events` call in which one analysis ends, with fake audio and worker ports (two runs of ten).

| | Median | Slowest |
| --- | --- | --- |
| Before | 123–139 ms | 163 ms |
| After | 0.6–0.7 ms | 0.8 ms |

Plan 16 gave 0.6 s for `refresh_library`. Running the same program again gave 115–155 ms, so that figure was too high; the cause is not known.

## Approach

`refresh_track` reads one track and its melody again and replaces its row. Titles do not change here, so the order stays the same. A track no longer in the database loses its row. A track that is not listed, because the library could not be read earlier, causes a full refresh.

The full refresh also used to correct other rows: queuing, retrying and starting a job wrote the new status to the database only, and the list showed it once any analysis ended. `set_track_status` now does both at once.

Not chosen: keeping every melody in memory. It would also make profile changes quick, but it is not needed for this goal.

## Components

`crates/desktop/src/controller.rs` only: `refresh_track`, `list_item` (shared with `refresh_library`) and `set_track_status`.

## Behaviour

1. The list looks the same after an analysis ends, or after an action on one track, as after a full refresh.
2. The status filter follows a job as soon as it is queued, retried or started. Before, it could lag until another analysis ended.

## Slices

- [x] Red: finishing, failing or cancelling an analysis reads no other melody; the list matches a full refresh after every job event.
- [x] Kept as before: the row while a reanalysis waits for review; a row missing from the list or the database is put right.
- [x] Red: rating, relinking or deleting a track, saving its melody and accepting its reanalysis read no other melody.
- [x] Full validation, and both UI suites with `ui_compare`.

## Tests

Test seams: `FakeWorkerPort` events and a temporary database. Another track's melody is damaged through a second connection, so that reading it is reported as an error. No test depends on timing.

`crates/desktop/tests/controller_contracts.rs`: `finishing_an_analysis_reads_no_other_melody`, `the_list_follows_every_job_of_every_track`, `a_reanalysis_waiting_for_review_leaves_the_list_current`, `a_job_ending_puts_right_a_row_missing_from_the_list_or_the_database`, `changing_one_track_reads_no_other_melody`, `the_list_follows_every_change_to_one_track`.

The first two failed before the change: the first on the damaged melody, the second because a started job was not shown. The next two passed at once, as they describe behaviour to keep. `changing_one_track_reads_no_other_melody` failed for all five actions, and `the_list_follows_every_change_to_one_track` passed at once. Sixteen breakages were then made on purpose, and all were caught.

## Known limitations

- Rescanning, changing the profile or its range, and starting the app still read every melody. Except for rescanning, they need every melody to work out range or fit.

## Commands

As in [Plan 16](16-incremental-import.md#commands).

## Remaining validation

- In a native window: import a large real folder and use the list while analyses end.
