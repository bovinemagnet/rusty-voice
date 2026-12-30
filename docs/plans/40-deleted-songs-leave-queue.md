# Plan 40 — Deleted songs leave the analysis queue

Status (30 December 2026): implemented on `fix/deleted-songs-leave-queue`, headless-tested only. Requirements: LIB-03, and deletion by track and of all data in section 8 of the PRD. Depends on Plans 3, 30 and 39.

**Goal:** a deleted song is not listed anywhere on the Library tab.

**Before this plan:** deleting a track, or everything, marked its job in the analysis queue as cancelled and left it there, with the song's title, until the app was started again. Its `Retry` could only fail, with "Track not found" and `FOREIGN KEY constraint failed`. The stored queue was already emptied.

## Behaviour

1. Deleting a track removes its job from the queue, whether it was waiting, running, done, failed or cancelled. Other tracks' jobs stay, and the next one starts.
2. `Delete All Local Data…` empties the queue, which is then not shown until something is queued again. A paused queue stays paused.
3. If a deletion fails, the job stays, and can be tried again.

`Cancel` in the queue works as before: the job stays and can be tried again, as its track is still there.

## Components

- `crates/analysis/src/queue.rs`: `AnalysisQueue::remove` and `clear`.
- `crates/desktop/src/controller.rs`: `delete_track_data` once the records are gone, and `cancel_all_background_work`, which only `delete_all_local_data` uses.

No view, schema or dependency changes.

## Slices

- [x] **Queue.** Red: `remove` and `clear` do not exist.
- [x] **One track.** Red: its job stays in each of the five states, and trying it again is an error.
- [x] **Everything.** Red: five cancelled jobs are left.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort` and temporary databases.

- `queue.rs`: `removed_jobs_are_gone_and_the_others_stay`.
- `controller_contracts.rs`: `a_deleted_track_leaves_the_queue_whatever_its_job_was`, `deleting_everything_empties_the_queue`, `late_news_of_an_analysis_does_not_bring_back_a_deleted_track`, `a_failed_deletion_keeps_the_job`.
- `ui_buttons.rs`, in both frontends: step 10 of the library test opens the queue and deletes one of three tracks; step 8 of the audio and privacy test deletes everything.

All failed first except `a_failed_deletion_keeps_the_job`, which guards what already worked. The library step passed at first with GPUI, which keeps the queue closed until it is clicked; the test now opens it. No existing assertion was changed.

Thirteen breakages were made on purpose. Twelve were caught at once. The other, not cancelling a running analysis whose deletion then fails, showed a gap in `a_failed_deletion_keeps_the_job`, which now checks that the next analysis starts, and catches it.

## Known limitations

- If deleting a track fails while it is being analysed, the analysis has already been stopped. Its job says `Cancelled`, but its row goes on saying that it is being analysed. From reading the code, `Retry` puts this right, and it was like this before.
- From reading the code, a track removed from the library file by another program while the app runs still leaves its job, marked "Track not found" or `Cancelled`.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: steps 6.26 and 9.2 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 30 December 2026, so neither was tried and no screenshot was taken.
