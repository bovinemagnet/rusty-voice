# Plan 28 — Report every finished loop pass

Status (29 December 2026): merged (PR #22), tested with a simulated device only. Requirements: PRA-01, PRA-04, SCO-01; PRD section 7 ("Store each loop pass separately"). Depends on Plans 2 and 27.

**Goal:** every loop pass sung to its end is scored, whatever the loop's length.

**Before this plan:** the song is rendered in blocks of 512 samples, and the end of a pass is reported by marking the pass's last sample. A pass that ended exactly with a block was only noticed at the start of the next one, when its last sample was already queued without the mark. Plan 27 found this.

**Measured** on a simulated 48 kHz output, over 16 passes of each loop, started with `Play` at the loop's start. "Can be scored" means the app was also in the right pass when the report came:

| Song | Loop | Reported before | Could be scored before | Both, now |
| --- | --- | --- | --- | --- |
| 48 kHz | 1 s | 12 | 9 | 16 |
| 48 kHz | 2 s | 8 | 1 | 16 |
| 48 kHz | 4 s | 0 | 0 | 16 |
| 48 kHz | 8 s, the length the loop button gives | 0 | 0 | 16 |
| 48 kHz, half speed | 25,600 samples | 0 | 0 | 16 |
| 48 kHz | 48,001 samples | 16 | 16 | 16 |
| 44.1 kHz | 1 s | 16 | 16 | 16 |

Each missed report cost the next pass too: the worker still named the old pass, so the app ignored what was sung in the next one and did not score it when it ended.

The first pass was lost in the same way when a loop was set behind the song while it played, for instance by dragging over a part already heard.

## Behaviour

1. A pass is reported once, after its last sample was heard and its last singing has arrived, wherever it ends in a render block.
2. If a loop is set behind the song while it plays, or the song is moved past the loop, the song jumps back to the loop's start, as before. What is sung from there on counts for the first pass. The part sung before the jump is not a pass, and is not scored.
3. What is heard does not change.
4. The speed ladder now judges these passes like any other. Before, it could not step on after them.

## Components

- `crates/transport/src/engine.rs`: `render_block` goes back to the loop's start in the block that ends the pass, after that block's sound is finished. `loop_split_frame` may now equal the block's length. It is 0 only for a jump.
- `crates/audio/src/engine.rs`: `process_presentation_events` follows the generation being heard, unless a finished pass is still waiting for its last singing.

The callbacks, the queue and the desktop app are unchanged.

## Slices

- [x] **Measure**, and keep a fingerprint of the rendered sound.
- [x] **Ends with a block.** Red: the transport reports the end at sample 0 of the next block; none of four passes is reported.
- [x] **A loop set behind the song.** Red: the first pass is reported while the app is still in the generation before it.
- [x] Full validation, and `ui_compare`.
- [ ] Sing a loop on a real device.

## Tests

Test seams: the transport on its own, and the simulated audio backend, which runs the real queues and callbacks.

- `transport/src/engine.rs`: `a_pass_ending_with_a_block_is_reported_by_that_block` (blocks of one sample, so that every pass ends with one), `a_pass_ending_with_a_block_sounds_the_same_to_its_end`, `the_first_of_several_ends_in_a_block_is_reported`.
- `timing_and_queues.rs`: `every_finished_loop_pass_is_reported_whatever_its_length` (nine loops, four passes each), `the_first_pass_of_a_loop_set_behind_the_song_is_scored`. The replay keeps pitch frames as the app does, and checks that each pass keeps nearly all of its own.

The first test of the transport and both of `timing_and_queues.rs` failed first. The other two guard behaviour that was right before. No existing assertion changed. The rendered sound was the same, bit for bit, before and after the fix, in 90 combinations of rate, speed, key and loop length.

Thirteen breakages were made on purpose, and all are caught. Five survived on the way: two led to better tests, two showed conditions that did nothing, which were removed, and one showed a check lost while a test was rewritten, which was put back.

The replay stands in for the app. No test runs the real worker and the real app together through a loop.

## Known limitations

- If a loop is shorter than the wait for its last singing, a pass that ends during that wait is not reported. The wait is the calibrated delay plus the app's own, and was at most 0.35 s until [Plan 50](50-score-the-end-of-each-pass.md). Without a calibrated delay, loops down to 50 ms lost nothing. (Neither frontend can make a loop this short: see [Plan 49](49-loops-end-with-the-song.md).)
- The last part of each pass, as long as that wait, is not scored. [Plan 50](50-score-the-end-of-each-pass.md) fixes this, and takes away the limit of 0.35 s.
- Of several ends within one block of 512 samples (about 11 ms), only the first is reported.
- When a loop is set while the song plays inside it, the rest of that first round counts as a pass, as before.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Steps 8.7 and 8.8 of the [native checklist](../testing/native-checklist.md).
