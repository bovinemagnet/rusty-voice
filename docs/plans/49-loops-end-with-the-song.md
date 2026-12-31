# Plan 49 — A loop ends with the song

Status (31 December 2026): merged (PR #43), headless-tested only. Requirements: PRA-01, PRA-04. Depends on Plan 28.

**Goal:** every loop goes round, also at the end of a song.

**Before this plan:** `Loop A–B` made a loop of at least 1 s, even if less was left of the song, and `Retry` could run 2 s from its start in the same way. Such a loop ran past the end of the song. The song stops at its end, so the loop never went round. Measured with a song of 1 s on a simulated device:

| Loop | Heard in 4 s |
| --- | --- |
| Ends inside the song, or with it | 4 s |
| Starts halfway through the song, ends after it | 0.5 s, then the song stops |
| Starts at the end of the song | nothing |

The last case came from one click: when a song has played to its end, the playhead stands there. After `Loop A–B`, `Play` did nothing until the loop was cleared.

## Behaviour

1. A loop that would run past the end of the song ends with the song.
2. If that leaves less than 1 s, the last 8 s are looped, or the whole of a shorter song. 8 s is the length that `Loop A–B` gives elsewhere.
3. This holds for `Loop A–B`, `Retry`, saved loops and reopened attempts, so loops saved by earlier versions work too. The song starts at the start of the loop, wherever that now is. The saved loop itself is not changed.
4. Loops that end with the song or before it stay as they are, however short.

## Components

- `crates/desktop/src/controller.rs`: `set_loop_region`, which every loop goes through, `toggle_loop`, `apply_preset` and `restore_attempt`. The length is that of the decoded song.

No schema, dependency, control or audio engine changes.

## Slices

- [x] **Measure** loops at the end of a song.
- [x] **Cut at the end.** Red: the button, `Retry` and a saved loop each send a loop that ends after the song.
- [x] **Start where the loop starts.** Red: a saved loop and a reopened attempt move the song to where the loop started before the cut.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeAudioPort`, and the simulated audio backend, which runs the real queues and callbacks.

- `controller_contracts.rs`: `the_loop_button_never_loops_past_the_end_of_the_song`, `a_song_too_short_for_the_usual_loop_is_looped_as_a_whole`, `retrying_the_last_note_loops_to_the_end_of_the_song`, `a_saved_loop_past_the_end_of_the_song_is_put_right`, `an_attempt_sung_in_a_loop_past_the_end_of_the_song_reopens_inside_it`. These failed first, as intended.
- `controller_contracts.rs`: `a_short_loop_that_ends_with_the_song_stays_as_it_was_dragged`, and `timing_and_queues.rs`: `a_loop_that_ends_with_the_song_goes_round`, `a_song_played_to_its_end_can_be_looped`. These guard behaviour that was right before.

No existing assertion changed.

Of 12 breakages made on purpose, 11 were caught. The other one removed a check for a song of unknown length. That case cannot be reached, as a loop is only set with a song open, so the check was taken out.

## Found on the way

This plan began as a look at loops shorter than 0.35 s, which Plan 28 lists as a limitation. Neither frontend can make one: a dragged loop is at least 0.4 s long, `Retry` gives at least 0.5 s, and a slower speed makes a loop last longer. On a simulated device, every pass of a loop of 0.4 s was reported with buffers of up to 1,024 frames, whatever the delay. With 2,048 frames and a delay of 340 ms or more, some were not. That is left as it is. [Plan 50](50-score-the-end-of-each-pass.md) changed both this and the next paragraph: see its table and limitations.

A reported pass is not always saved, though. A pass is only kept in the history with more than 0.25 s of singing to score. With a delay of 100 ms, a loop of 0.4 s keeps 0.23 s of each pass after the first, because of the next fault.

**The end of each pass is not scored.** This is a separate fault, fixed in [Plan 50](50-score-the-end-of-each-pass.md). The report of a finished pass waits for its last singing, but the frames that arrive meanwhile are already marked as the next pass, so the app drops them. Measured with a loop of 2 s on a simulated device, with the delay set as the manual offset:

| Delay set | Last part of each pass that is not scored |
| --- | --- |
| 0 ms | 0.05 s |
| 30 ms | 0.09 s |
| 100 ms | 0.16 s |
| 200 ms | 0.26 s |
| 300 ms | 0.35 s |

It does not depend on the length of the loop. A calibrated delay counts in the same way as a manual one.

## Known limitations

- A reopened attempt or saved loop with less than 1 s left in the song is moved to the last 8 s, so it no longer matches what was sung then.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Step 8.9 of the [native checklist](../testing/native-checklist.md). No screenshot was taken, as no control changed and the Mac's screen was locked.
