# Plan 27 — Resume a stopped song from what was heard

Status (28 December 2026): merged (PR #21), tested with a simulated device only. Requirements: PRA-01, AUD-04. Depends on Plans 2, 8 and 15.

**Goal:** `Play` after a pause goes on with the next sample, and skips nothing.

**Before this plan:** the song is rendered into an output queue ahead of the device. Stopping discarded the queue but left the song where the rendering had got to. Plan 15 saw this in the code, but did not measure it.

**Measured:** with the app's queue length at 48 kHz, 9,216 samples (**192 ms**) were skipped, after a pause and after each of the other four ways of stopping. This is the queue of the real engine with a simulated device, not a measurement on hardware. If a song was stopped in its last 192 ms, `Play` gave nothing at all.

## Behaviour

1. After `Pause`, a change of output, a lost device, a capture overrun or a calibration, `Play` goes on with the sample after the last one heard.
2. The same holds during the count-in, when the song is already queued behind the clicks, and just before the end of the song.
3. A loop goes on in the pass that was being heard. If it was heard exactly to its end, it goes on from its start.
4. **Slowed or in another key:** the pitch shifter holds back 1,536 samples (32 ms at 48 kHz), which it forgets when the song stops. The song goes back by that much too, so the position shown steps back by up to 32 ms on a pause. `Play` then starts with the shifter's usual 32 ms of silence.
5. Stopping again, or before anything was heard, does not move the song.

## Components

- `crates/audio/src/engine.rs`: `stop_where_heard`, used by all five ways of stopping; `start_from_transport_position`, which replaces the same lines after `Play`, a seek, a restart, a speed change and a new song; `presented_until_sec` and `started_from_sec`.

The output and input callbacks, the queue length, the transport and the desktop app are unchanged.

## Slices

- [x] **Measure.** Red: 9,216 samples are skipped after each of the five stops.
- [x] **Edges.** Red: the end of the song, the count-in, loops, stopping twice, and audio held back by the pitch shifter.
- [x] Full validation, and `ui_compare`.
- [ ] Listen on a real device.

## Tests

Test seam: the simulated audio backend, which runs the real queues and callbacks. Every sample of the source carries its own number, so a test reads which ones were heard.

- `timing_and_queues.rs`: `a_stopped_song_goes_on_with_the_next_sample` (all five stops, with 48 and 44.1 kHz songs on a 48 kHz output), `a_song_stopped_just_before_its_end_still_plays_the_rest`, `stopping_again_or_after_a_seek_does_not_move_the_song`, `a_song_stopped_in_the_count_in_starts_where_it_would_have`, `a_stopped_loop_goes_on_in_the_same_pass`, `slowed_song_audio_held_back_by_the_pitch_shifter_is_heard_after_a_pause`.

All of these failed first. `a_song_stopped_where_a_disabled_loop_ends_goes_on_past_it` was added afterwards. No existing assertion changed. Nineteen breakages were made on purpose. Fifteen were caught at first; checks added to two tests, and the test added afterwards, now catch the other four.

The slowed case shows that a sound held back by the shifter is heard after the pause. It does not show that the join is seamless.

## Known limitations

- An output block being played at the moment of the pause may be reported too late, and is then heard again. That is one device buffer, often 5 to 10 ms.
- A speed change goes on from the heard position, as before, but does not allow for what the pitch shifter holds back.
- **Found on the way: some finished loop passes are not reported.** (Fixed in [Plan 28](28-report-every-loop-pass.md).) A pass is missed when it ends exactly on a render block of 512 samples. In a throwaway test on a 48 kHz output, 16 passes of each loop gave the same counts on `main` and here:

  | Song | Loop | Passes reported |
  | --- | --- | --- |
  | 48 kHz | 1 s | 12 of 16 |
  | 48 kHz | 1.5 s | 14 of 16 |
  | 48 kHz | 2 s | 8 of 16 |
  | 48 kHz | 4 s | none of 16 |
  | 48 kHz | 100,000 samples | 15 of 16 |
  | 44.1 kHz | 1 s and 2 s | 16 of 16 |

  A pass that is not reported is not scored. From reading the app's code, what is sung in the next pass is ignored too; that was not tested.
- Without stream timestamps from the device, the timing model gets one less exact reading at each stop. Its effect was not measured.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Steps 8.5 and 8.6 of the [native checklist](../testing/native-checklist.md).
