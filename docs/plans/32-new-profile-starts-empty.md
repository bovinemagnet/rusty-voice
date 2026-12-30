# Plan 32 — A new profile starts empty

Status (29 December 2026): merged (PR #26), headless-tested only. Requirements: PRO-01, HIS-01. Depends on Plans 14 and 31.

**Goal:** a singer added while a track is open is not shown another singer's presets or last score.

**Before this plan:** `Add Profile` made the new singer active without reading their history again. The Practice tab went on offering the previous singer's presets. The Phrase Summary also kept the previous singer's score after any change of singer.

**Correction (30 December 2026):** this plan and PR #26 first said that the new singer was also shown the previous singer's attempts, and could delete them. That was wrong. The controller still held them, but the attempts panel lists only those of the active singer, so they could be neither seen nor deleted there. The tests check what the controller holds.

## Behaviour

1. After `Add Profile`, the open track stays open and shows no attempts or presets.
2. Those of the previous singer are kept, and are shown again when that profile is chosen.
3. Adding, choosing or deleting a profile clears the Phrase Summary if the active singer changes. The score stays in the history of the singer who sang it.

## Components

- `crates/desktop/src/controller.rs`: `add_profile` now uses `switch_profile`, which clears the last score.

No view, schema or dependency changes.

## Slices

- [x] **Attempts and presets.** Red: one of each is still shown.
- [x] **The last score.** Red: it is still shown after choosing, adding and deleting a profile.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort` and temporary databases.

- `controller_contracts.rs`: `a_new_singer_is_not_shown_the_last_ones_attempts_or_presets`, `changing_singer_clears_the_last_ones_score`.

Both failed first. No existing test was changed. Nine breakages were made on purpose, and all were caught.

## Known limitations

- The pitch line already drawn on the piano roll stays until the next pass, seek or track. (Fixed in [Plan 38](38-singer-change-stops-activity.md).)
- A recording that is playing goes on after the singer changes. (Fixed in [Plan 38](38-singer-change-stops-activity.md).)
- In egui the profile can be changed behind the question that `Reopen` asks about unsaved edits. Answering it then reopens the previous singer's attempt, and shows its score. (Fixed in [Plan 33](33-reopen-belongs-to-the-singer.md).)
- If the presets cannot be read from the database when the singer changes, the previous singer's stay on screen. No error is shown for them or for attempts. (Fixed in [Plan 35](35-unreadable-history.md).)
- A singer with no saved range is offered the previous singer's notes in the `Low note` and `High note` boxes. They are not saved until `Save Comfortable Range` is clicked. (Fixed in [Plan 38](38-singer-change-stops-activity.md).)
- A guided range exercise or a warm-up that is running goes on for the next singer. (Fixed in [Plan 38](38-singer-change-stops-activity.md).)

These come from reading the code, and most were there before this plan.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: step 6.15 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 29 December 2026, so it was not tried and no screenshot was taken.
