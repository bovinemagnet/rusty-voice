# Plan 53 — The pitch window is taken off once

Status (1 January 2027): merged (PR #47), tested with a simulated device and made-up tones only. Requirements: AUD-03, SCO-01; PRD section 7, item 3 ("Account for … analysis window centres … exactly once"). Depends on Plans 50 and 51.

**Goal:** live pitch, and the recordings of passes, are placed in the song where they were sung.

**Before this plan:** each pitch frame already had the time of its window's centre, and the timing model then took half a window off again. Half a window is 23.2 ms at 44.1 kHz, and 21.3 ms at 48 kHz. Two things followed:

- **Live pitch was placed 21 to 23 ms too early.** [Plan 50](50-score-the-end-of-each-pass.md) had measured about 15 ms, which is this less the remainder described below.
- **Each recording of a pass ran on for half a window,** as the same model decides where a recording ends, though no pitch window is involved there. It was exactly 1,024 samples too long.

## Effect on entries

This matters most, as it changes what singers are told. Measured with a voice that enters exactly on a note, averaged over the 10 ms between frames, at five pitches from 98 to 880 Hz, at 44.1 and 48 kHz, at full speed:

| | Before | Now |
| --- | --- | --- |
| Change of note, against when it was sung | 14 to 19 ms early | 4 to 7 ms late |
| Entry, against when it was sung | 22 ms early to 4 ms late | 1 to 25 ms late |

On-time entries against a mixed song, as judged by the scoring code. Fifty at each speed:

| Speed | Before | Now | Read as late on `Advanced` now |
| --- | --- | --- | --- |
| 100% | 18 ms early to 29 ms late | 4 to 52 ms late | 2 of 50 |
| 70% | 18 ms early to 34 ms late | 3 to 57 ms late | 5 of 50 |
| 50% | 35 ms early to 47 ms late | 14 ms early to 70 ms late | 20 of 50 |

Before, none was misjudged at any level. Now none is on `Beginner` or `Standard`, whose tolerances are 120 and 80 ms. On `Advanced`, with 50 ms, some are. It is worse at slow speeds, as the early start of an analysed note is in song time, and counts for more when the song is slowed.

An entry on time now reads about 21 ms later than before. The fault had hidden two others, which are not fixed here, as no honest correction can be read from these tones:

- The analysis mostly starts its notes early, by up to 20 ms.
- The live tracker hears a low voice late, by about 25 ms at 98 Hz.

[Plan 54](54-entries-read-on-time.md) looks at both. Real voices are still needed. The tones here fade in over 25 ms, which is part of these numbers.

## Components

- `crates/transport/src/clock.rs`: the timing model no longer has a term for the pitch window.
- `crates/audio/src/engine.rs`: no longer sets it.
- `crates/pitch/src/lib.rs`: the function that gave it had no other use, and is gone.

## Slices

- [x] **Measure** live pitch and the offline analysis against known times.
- [x] **Recordings.** Red: a pass ended 1,024 samples late, and so did a song.
- [x] **Live pitch.** Red: a note that changed at 2.000 s was heard to change at 1.985 s.
- [x] Full validation, and `ui_compare`.
- [ ] Compare the pitch line with the notes on a real device.

## Tests

Test seam: the simulated audio backend, which runs the real queues and callbacks. In `timing_and_queues.rs`, limits were made tighter, as they had been wide enough to hide the fault:

- `the_recording_of_a_loop_pass_ends_where_its_singing_does`: 200 samples instead of 2,048.
- `a_song_is_scored_to_its_end_however_late_the_singing_arrives`: 200 samples instead of 2,100.
- `a_loop_pass_keeps_all_its_singing_however_late_it_arrives`: now also checks when the note changes, to 10 ms.

Corrected contracts, which had the fault written into them:

- `a_new_microphone_does_not_hold_up_a_finished_pass` expected "twice half a window" to be missing, and now expects half of one.
- `mixed_rate_monitoring_resamples_and_latency_components_propagate_once` expected the timing model to have a term for the window.
- `real_time_offsets_scale_with_speed_song_offsets_do_not` and the replays in `prd_acceptance.rs` set that term. Their limits are unchanged.

The code was then broken on purpose in 4 ways: frames that carry the start or the end of their window, half a window taken off every time, and the delay of the pitch shifter not taken off. All are caught.

## Found on the way

- **A note change is still heard about 6 ms late.** The detector reads only the first part of its window: about 1,430 of 2,048 samples for 267 Hz at 48 kHz. So what it hears is centred before the centre of the window, by 3 to 8 ms, depending on the pitch.
- The two faults of entries, above.
- In a song whose voice is alone, steady made-up tones of 98 to 220 Hz were marked as ambiguous by the analysis, and so were not judged. Whether this happens to real voices is not known.

## Known limitations

- On `Advanced`, some entries on time read as late against an analysed song, as shown above. Notes from a MIDI file, or moved by hand, do not start early, and are affected less.
- A manual offset that was set by ear to make up for this fault is now off by about 21 ms. A measured calibration is not affected.
- Saved attempts keep their scores, and saved recordings keep their length. The timing of an older attempt reads about 21 ms earlier than the same singing would now.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Step 8.12 of the [native checklist](../testing/native-checklist.md), and entries sung by real voices. No screenshot was taken, as no control changed.
