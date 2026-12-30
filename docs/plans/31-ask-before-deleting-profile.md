# Plan 31 — Ask before deleting a profile

Status (29 December 2026): merged (PR #25), headless-tested only. Requirements: PRO-01, HIS-01; PRD section 8 (deletion by profile). Depends on Plans 14, 23 and 30.

**Goal:** no single click deletes a singer's ranges, attempts and takes.

**Before this plan:** `Delete Active Profile` deleted the profile at once, with everything saved for it in every track, and nothing could bring it back.

## Behaviour

1. `Delete Active Profile` shows a window, "Delete This Profile?". It names the profile and says what is deleted, that this cannot be undone, and that tracks and their melodies are kept.
2. `Delete Profile` deletes. `Keep Profile` drops the request.
3. The question keeps to the profile that was active when it was asked. In egui another can be chosen or added behind the window: the one named is deleted, and the other stays active.
4. Asking does not end a pass being sung. Deleting the active profile does, as before.
5. It is one of the questions of Plans 23 and 30: one is shown at a time, the latest request replaces an earlier one, a review waits behind it, and a track that was already loading does not replace it.
6. After the deletion, the open track shows the next singer's attempts and presets. Before, until the profile was switched or the track opened again, it kept showing the deleted singer's presets, and the next singer's attempts were missing. (Corrected on 30 December 2026: this said that the deleted singer's attempts were shown too. The attempts panel lists only the active singer's.)

## Components

- `crates/desktop/src/controller.rs`: `AfterEdits::DeleteProfile`, `request_delete_profile`, `delete_profile_prompt` and `delete_profile`, which replaces `delete_active_profile` and now uses `switch_profile`.
- `crates/desktop/src/app.rs` and `views_profile.rs`; `crates/desktop/src/gpui_app/mod.rs` and `views.rs`: the window and the button.

No schema or dependency changes.

## Slices

- [x] **Asking.** Red: the profile goes at once.
- [x] **The profile named, and later requests.** Red: as above.
- [x] **The next singer's attempts and presets.** Red: none are loaded.
- [x] **Controls.** Red: no window appears in either frontend.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, `FakeAudioPort`, temporary databases, and a database made read-only. The controls test uses the real database.

- `controller_contracts.rs`: `deleting_a_profile_asks_first`, `the_profile_asked_about_is_the_one_deleted`, `asking_about_a_profile_does_not_end_the_pass`, `a_profile_that_cannot_be_deleted_stays`, `the_question_about_a_profile_gives_way_to_later_requests_only`.
- `ui_buttons.rs`: step 1 of the profile test, in both frontends.

All failed first. No assertion was changed. Step 1 now answers the window, and two older controller tests delete the profile through the question. Nineteen breakages were made on purpose, and all were caught; one had to be rewritten first, as it changed nothing in the case tested.

## Known limitations

- `Add Profile` has the fault of behaviour 6: with a track open, the new singer is shown the previous singer's presets until the profile is switched or the track opened again. (Fixed in [Plan 32](32-new-profile-starts-empty.md), and corrected as above.)
- A guided range exercise that is running goes on for the next singer. From reading the code, switching profiles does the same. (Fixed in [Plan 38](38-singer-change-stops-activity.md).)
- Deleting one attempt or one take still does not ask. (Fixed in [Plan 36](36-ask-before-deleting-attempt.md).)

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: steps 6.12 to 6.14 of the [native checklist](../testing/native-checklist.md). The Mac's screen was locked on 29 December 2026, so none was tried and no screenshot was taken.
