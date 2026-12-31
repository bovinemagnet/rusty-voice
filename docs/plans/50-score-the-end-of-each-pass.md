# Plan 50 — Every loop pass keeps its last singing

Status (31 December 2026): merged (PR #44), tested with a simulated device only. Requirements: PRA-01, AUD-03, SCO-01; PRD section 7 ("Store each loop pass separately"). Depends on Plans 14, 28 and 49.

**Goal:** a loop pass is scored, and recorded, from its first note to its last.

**Before this plan:** each microphone sample was marked with the pass being heard when it was captured. Singing arrives later than the sound it follows, so the end of each pass arrived while the next one was heard, was marked as that one, and was dropped. The pitch window was also emptied twice at each wrap, which cost the start of the next pass. [Plan 49](49-loops-end-with-the-song.md) found this.

**Measured** on a simulated device with buffers of 256 frames, over 12 passes of a loop, with a singer whose voice arrives late by the delay set. A pitch frame comes every 10 ms, so a pass of 0.8 s has 80. The table gives the fewest that any pass after the first kept:

| Loop | Delay | Before | Now |
| --- | --- | --- | --- |
| 0.8 s | 0 ms | 74 | 80 |
| 0.8 s | 150 ms | 58 | 80 |
| 0.8 s | 300 ms | 43 | 80 |
| 0.8 s | 500 ms | 26 | 80 |
| 0.4 s | 0 ms | 34 | 40 |
| 0.4 s | 150 ms | 18 | 40 |
| 0.4 s | 300 ms | 3 | 40 |

## Behaviour

1. What is sung belongs to the pass it was sung to, whenever it arrives.
2. A finished pass is reported when the first pitch frame of the next pass arrives, and before that frame. The wait has no upper limit any more: it follows from the delay.
3. The recording of a pass ends where its singing does. No sample is lost between two recordings, or in both.
4. If the microphone is changed during the wait, the finished pass is reported without waiting longer.
5. What is heard does not change. Seeking, stopping and changing the speed still discard what is on its way.

**A wrap is no longer a flush of the microphone.** PRD section 7 asks to flush old buffers on a seek or a loop, and to ignore late results. For a loop, that threw away the end of the pass it was meant to protect, so late singing now goes to its own pass instead. PRA-01 still holds: no singing or score of one pass counts for the next. The one thing they share is the pitch window at the wrap: for about 0.02 s on each side it hears both, as at any change of note. Seeks still flush.

## Components

- `crates/audio/src/engine.rs`, in the audio worker. When the end of a pass is heard, the timing model stays on the timeline of that pass. Frames up to the loop's end belong to it. The first frame past the end reports the pass, and moves the model to the next one. The mark on a sample now only tells what is older than the last flush.
- The pitch tracker starts afresh only after a gap in the audio. A wrap is none, as the singer goes on.

The callbacks, the queues, the events and the desktop app are unchanged.

## Slices

- [x] **Pitch.** Red: with no delay, the second pass starts 0.02 s late.
- [x] **Recordings.** Red: with no delay, 1,280 samples are missing between two recordings.
- [x] **A new microphone.** Red, on the first version of the fix: the finished pass is not reported.
- [x] Full validation, and `ui_compare`.
- [ ] Sing a loop on a real device.

## Tests

Test seam: the simulated audio backend, which runs the real queues and callbacks. The singer follows the loop with one note in its first half and another in its second, so a frame in the wrong pass or at the wrong time has the wrong note.

- `timing_and_queues.rs`: `a_loop_pass_keeps_all_its_singing_however_late_it_arrives` (delays up to 0.5 s, a slower speed, a microphone at 44.1 kHz, buffers of 2,048 frames, devices without timestamps), `the_recording_of_a_loop_pass_ends_where_its_singing_does`, `a_new_microphone_does_not_hold_up_a_finished_pass`. The first two failed first, as intended. The third failed on the first version of the fix.
- Added after the breakages below: `a_loop_shorter_than_the_delay_still_gives_whole_passes`, and `samples_from_before_a_seek_that_arrive_after_it_are_dropped`, which guards behaviour that was right before.

The first of these is the loop's part of the seek and loop reset regression: it checks the note of every frame, on both sides of each wrap.

Corrected contracts. The first two set the mark on the samples by hand, and expected it to decide the pass, which was the fault:

- `mid_block_loop_boundary_emits_distinct_generation_events_and_splits_input_runs` lost its second half and the end of its name. Its first half, on the output callback, is unchanged.
- `each_loop_pass_records_only_its_own_samples` is replaced by the new test of recordings, which plays a real loop.
- `assert_all_scored`, used by the tests of Plans 28 and 49, allowed 0.15 s of each pass to be missing. It now allows 0.02 s, and 0.05 s for the first pass.

Breakages were made on purpose in several rounds, and the 16 of the last round are all caught. Some survived on the way. Four showed code that made no difference, which was taken out or made simpler. The others showed gaps in the tests: the simulated worker now also runs between the two callbacks, as the real one does, and the two tests named last were added.

## Found on the way

Both were measured on the simulated device, and are not fixed here.

- **The end of a song that is not looped is not scored.** Of a song of 3 s, the last 0.24 s was not, and 0.44 s with a delay of 200 ms. The app is told that the song has stopped when its last sound is queued, about 0.2 s before it is heard. [Plan 51](51-score-a-song-to-its-end.md) fixes this.
- **Live pitch may be placed about 0.015 s early.** A note that changed at 2.000 s was seen to change between 1.965 and 2.005 s. The centre of the pitch window, 0.021 s, seems to be taken off twice: the tracker already names the centre of the window, and the timing model takes it off again. This needs its own look, as it bears on entry timing.

## Known limitations

- If the wait for the last singing is longer than the loop, only about every second pass is reported. Those are whole. The singing of the pass between is placed before the start of the loop, where it does not count. This needs a delay of about 0.35 s for a loop of 0.4 s. Before, all were reported, with nothing left in them to score.
- With a negative manual offset and no measured delay, the start of each pass is still missed, as it was before: 0.05 s with -50 ms, and 0.15 s with -150 ms. A few frames are then placed past the end of the loop, where they do not count.
- Passes saved by earlier versions keep their scores, which leave out the end.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Step 8.10 of the [native checklist](../testing/native-checklist.md). No screenshot was taken, as no control changed.
