# Plan 51 — A song is scored to its end

Status (1 January 2027): implemented on `fix/score-the-end-of-a-song`, tested with a simulated device only. Requirements: PRA-01, AUD-03, SCO-01, HIS-01. Depends on Plans 27 and 50.

**Goal:** a song that is sung to its end, without a loop, is scored to its last note and added to the history.

**Before this plan:** the app was told that a song had stopped when its last sound was queued, about 0.2 s before it was heard. [Plan 50](50-score-the-end-of-each-pass.md) found that the singing after that was not scored. The effect was larger than that:

- **At full speed, a song sung to its end was not added to the history at all.** The app finishes a pass only if the song stops within 0.15 s of its end, and it seemed to stop 0.19 s before.
- At a slower speed the pass was saved, without its end.

**Measured** with the real audio worker joined to the real controller, on a simulated device with buffers of 256 frames. The song is 3 s long, with one note from 0.2 s to its end, sung without a break:

| Speed | Delay | Before | Now |
| --- | --- | --- | --- |
| 100% | 0 ms | nothing saved | saved, 100% of the note sung |
| 100% | 200 ms | nothing saved | saved, 100% |
| 75% | 0 ms | saved, 95% | saved, 100% |
| 70% | 0 ms | saved, 95% | saved, 100% |
| 70% | 200 ms | saved, 90% | saved, 100% |

## Behaviour

1. A song plays until its end has been heard, and its last singing has arrived. Until then `Pause` is shown, and works.
2. The pass is then finished, scored and saved, with its recording if takes are recorded. Nothing sung after the end counts, or is recorded.
3. The app does not wait for singing that cannot arrive. Without a microphone, the song stops when its end is heard. If the microphone is closed or changed after that, it stops at once. If the microphone is open but delivers nothing, it stops after 1 s.
4. If microphone audio is lost during the wait, the pass is interrupted, as at any other time.
5. Playing a song that stands at its end still does nothing.

What is heard does not change.

## Components

- `crates/audio/src/engine.rs`, in the audio worker: it keeps note of an end that was rendered but not yet heard and sung to. The end is over at the first pitch frame past it. "Playing", as told to the app, now includes this time.

The callbacks, the queues, the events and the desktop app are unchanged. The app's rule of 0.15 s now holds, as the song stops at its end.

## Slices

- [x] **Measure**, with the worker and the controller joined in a scratch test.
- [x] **Score to the end.** Red: the app is told at 2.811 s that a song of 3 s has stopped.
- [x] **Do not wait for ever.** Red: without a microphone, the song stops 0.19 s before its end is heard.
- [x] **Lost audio.** Red: the pass is not interrupted.
- [x] **A song that ends exactly with a rendered block**, as at 75% speed. Red, on the first version of the fix: stopped at 2.860 s.
- [x] Full validation, and `ui_compare`.
- [ ] Sing a song to its end on a real device.

## Tests

Test seam: the simulated audio backend, which runs the real queues and callbacks.

- `timing_and_queues.rs`: `a_song_is_scored_to_its_end_however_late_the_singing_arrives` (delays from -0.1 to 0.5 s, three speeds, buffers of up to 2,048 frames), `a_song_ends_when_no_more_singing_can_arrive`, `losing_singing_after_a_song_was_heard_interrupts_it`. All failed first, as intended.
- `playing_a_song_that_is_at_its_end_does_nothing` guards behaviour that was right before.
- `controller_contracts.rs`: `a_song_sung_to_its_end_is_added_to_the_history`. The app's part was right, but had no test.

Corrected contracts:

- `a_song_stopped_just_before_its_end_still_plays_the_rest` expected the song to be reported as stopped once all of it was queued, which was the fault. It now expects it to play until it is paused, and to stop at once then. What is heard after that is checked as before.
- `a_song_played_to_its_end_can_be_looped` runs for 1 s longer, as its microphone delivers nothing.

The code was then broken on purpose in 21 ways, over several rounds. `a_song_ends_when_no_more_singing_can_arrive` now also checks that the wait of 1 s starts when the end is heard, and that changing the microphone just before then does not cut the song short, as two breakages were missed at first. It also covers an output that is lost or changed after the end was queued, when the end is never heard: the song stops at once. All 21 are caught.

## Known limitations

- Changing the speed while the last 0.2 s is heard stops the song, as before, and that pass is not scored.
- With the key or the speed changed, the pitch shifter holds back the last 0.03 s or so of a song, which is never heard. This was so before.
- In `Listen` mode, nobody sings, but a song still waits for an open microphone: for the delay, or for 1 s if it delivers nothing.
- Songs that were sung to their end before this plan, and not saved, cannot be recovered. Passes that were saved keep their scores.

## Found on the way

- **A test can open the real app on the real library.** `gpui_flag_without_gpui_feature_fails_fast_with_clear_message` in `cli_dispatch.rs` starts `target/debug/rusty-voice`. If a build with the `gpui` feature replaces that program while the workspace tests run, the app opens and the test waits for ever. This happened while this plan was checked. Until it is fixed, give builds with other features their own `CARGO_TARGET_DIR`.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Step 8.11 of the [native checklist](../testing/native-checklist.md). No screenshot was taken, as no control changed.
