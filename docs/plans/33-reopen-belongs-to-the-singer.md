# Plan 33 — A waiting `Reopen` belongs to the singer who asked

Status (29 December 2026): merged (PR #27), headless-tested only. Requirements: PRO-01, HIS-01. Depends on Plans 23 and 32.

**Goal:** changing the profile while `Reopen` waits for an answer does not reopen the previous singer's attempt.

**Before this plan:** `Reopen` asks first if the melody has unsaved edits. In egui the profile can be chosen or added behind that window. Answering then reopened the previous singer's attempt for the new one, with its score, melody and settings. Saving or undoing the edits behind the window did the same with no answer given.

## Behaviour

1. When the active singer changes, a waiting `Reopen` is dropped and its window closes.
2. The unsaved edits stay as they are, still unsaved.
3. Choosing the profile that is already active changes nothing.
4. Questions about opening another track, closing the app, or deleting a track or profile stay, as they are not about the singer's attempts.

Going back to the first singer does not bring the question back: `Reopen` has to be clicked again.

## Components

- `crates/desktop/src/controller.rs`: `switch_profile`, which adding and deleting a profile also use.

No view, schema or dependency changes.

## Slices

- [x] **The question goes with the singer.** Red: it stays, and the attempt is reopened after `Discard Edits`, `Save Edits` or an undo.
- [x] **The other questions stay.** A characterisation test, which passed before the change.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort` and temporary databases.

- `controller_contracts.rs`: `changing_singer_withdraws_the_attempt_to_reopen`, `changing_singer_keeps_the_other_questions`.

No existing test was changed. Nine breakages were made on purpose, and all were caught.

## Known limitations

- If the presets cannot be read from the database when the singer changes, the previous singer's stay on screen (see [Plan 32](32-new-profile-starts-empty.md#known-limitations)). This first said that the previous singer's attempts could then be reopened or deleted, which was wrong: the attempts panel lists only the active singer's. (Fixed in [Plan 35](35-unreadable-history.md).)

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: step 6.16 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 29 December 2026, so it was not tried and no screenshot was taken.
