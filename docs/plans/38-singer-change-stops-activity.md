# Plan 38 — A change of singer stops what the last one left running

Status (30 December 2026): merged (PR #32), headless-tested only. Requirements: PRO-01, PRO-02, HIS-01. Depends on Plans 12, 14, 31 and 32.

**Goal:** the next singer does not go on with, hear or save something of the last one's.

**Before this plan:** a guided range exercise and a warm-up went on when another profile was chosen, added, or made active by deleting one. So did a recording, except after deleting a profile, which deletes its recordings. A range that the exercise had found for one singer could then be confirmed as the next one's, and was saved in that profile. The pitch line stayed on the piano roll, and a singer without a saved range was offered the last one's notes. Plans 31 and 32 recorded these as limitations, except that the range could be saved.

## Behaviour

When another singer becomes active:

1. A recording stops, and one that is still being read does not start.
2. The guided range exercise and the warm-up end, with what they had found or matched. On the Profile tab the microphone is released. On the Practice tab it stays on.
3. The pitch line is cleared. The song plays on, and the line starts again with the next singer.
4. The `Low note` and `High note` boxes show the singer's saved range, or A2 and C4, as after a fresh start.

Choosing the profile that is already active, or asking about deleting one, changes none of this.

## Components

- `crates/desktop/src/controller.rs`: `stop_singers_activity`, called by `switch_profile` when the singer changes, and so by adding a profile and deleting the active one.

No view, schema or dependency changes.

## Slices

- [x] **Recording.** Red: it plays on, and one being read starts after the change.
- [x] **Exercise and warm-up.** Red: both go on, the microphone stays on, and the range is saved for another singer.
- [x] **Pitch line and boxes.** Red: both are still the last singer's.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeAudioPort`, `FakeWorkerPort`, temporary databases and take folders.

- `controller_contracts.rs`: `changing_singer_stops_a_recording`, `changing_singer_ends_the_range_exercise`, `changing_singer_ends_the_warmup`, `changing_singer_clears_the_pitch_line`, `a_singer_without_a_range_is_not_offered_the_last_ones`, `changing_singer_keeps_the_microphone_on_for_practice`. All but the last choose, add and delete a profile, and check first that the same singer keeps everything.
- `ui_buttons.rs`: step 4 of the profile test, in both frontends.

All failed first except `changing_singer_keeps_the_microphone_on_for_practice`, which guards what already worked. No existing test was changed.

Seventeen breakages were made on purpose, and all were caught. One had to be rewritten first, as it changed nothing.

## Known limitations

- **After `Delete All Local Data…`** the profiles stay on screen, with their names and ranges, although they are deleted. Attempts and presets then cannot be saved (`FOREIGN KEY constraint failed`) until a range is saved, which also writes the deleted profile back, or a profile is added. From reading the code, starting the app again helps too, and a running exercise goes on after the deletion. Found while working on this plan, and left for a plan of its own. (Fixed in [Plan 39](39-fresh-singer-after-deleting-all.md).)
- A reference note that is sounding when the singer changes is heard to its end, at most one second.
- `Easy starting note` keeps its text. Key, octave, difficulty, speed and loop stay as they are too.
- Pitch frames of the last singer that are still on their way when the singer changes count towards the next one's observed range, but not the comfortable one.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: steps 6.23 to 6.25 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 30 December 2026, so none was tried and no screenshot was taken.
