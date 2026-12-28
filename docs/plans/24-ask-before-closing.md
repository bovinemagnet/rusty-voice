# Plan 24 — Ask before closing drops melody edits

Status (28 December 2026): merged (PR #18), headless-tested only. Requirement: ANA-04. Depends on Plan 23.

**Goal:** Closing the window never drops unsaved melody edits until the singer has chosen.

**Before this plan:** the window closed at once. Plan 23 recorded this as a limitation.

**On macOS this covers the window's close button only.** Quitting with Cmd+Q, from the menu or from the Dock still dropped the edits unasked; see [Quitting on macOS](#quitting-on-macos). (Added in [Plan 25](25-ask-before-quitting-macos.md).)

## Behaviour

1. Closing the window with unsaved edits shows the window from Plan 23: "Save them before closing the app?" The app stays open.
2. `Save Edits` saves a revision, then closes. If it cannot be saved, the app stays open and so does the question.
3. `Discard Edits` closes. The saved melody is unchanged. `Keep Editing` drops the request.
4. With nothing unsaved, the window closes at once, as before.
5. The app never refuses to close without showing the question, as it could then not be closed at all.
6. If the edits are saved or undone behind the window, the question goes but the app stays open. Closing by itself would look like a crash.
7. A track that finishes loading does not replace the question. Opening one afterwards does.
8. A minimised window is brought back, so that the question can be seen.

## Components

- `crates/desktop/src/controller.rs`: `AfterEdits::Close`, `request_close` and `close_confirmed`.
- `crates/desktop/src/app.rs`: `handle_close`, called from `eframe::App::logic`. eframe does not call `ui` while the window is minimised, so a close from the taskbar would otherwise go unasked.
- `crates/desktop/src/gpui_app/mod.rs`: `on_window_should_close`, registered with the view so that every window has it.
- `crates/desktop/src/ui_testing.rs` and `gpui_app/ui_driver.rs`: the drivers can ask their window to close. The egui driver now runs the app through `eframe::App::logic` and `ui`, using a frame constructor that eframe provides for tests but does not document.

No schema or dependency changes.

## Slices

- [x] **Controller.** Red: a request to close is never refused.
- [x] **Windows.** Red: no question appears in either frontend.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, temporary databases, an SQLite trigger that refuses one write, and a simulated close request in each driver. The controls test uses the real worker, analysis and database.

- `controller_contracts.rs`: `closing_asks_before_dropping_unsaved_edits`, `closing_goes_ahead_when_there_is_nothing_to_ask`, `edits_that_cannot_be_saved_keep_the_app_open`, `edits_settled_behind_the_question_do_not_close_the_app`, `a_track_that_finishes_loading_leaves_the_question_about_closing`.
- `ui_buttons.rs`: `egui_closing_with_unsaved_edits` and `gpui_closing_with_unsaved_edits`.

All failed first except `closing_goes_ahead_when_there_is_nothing_to_ask` and `edits_settled_behind_the_question_do_not_close_the_app`, which passed while nothing was ever refused. Breaking the code they cover makes each fail.

Sixteen breakages were made on purpose, and all were caught.

## Quitting on macOS

Cmd+Q, `Quit` in the menu and the Dock all send `terminate:` to the application. It can be refused only by an application delegate with `applicationShouldTerminate:`, and neither winit 0.30.13 nor GPUI 0.3.0 has one.

A throwaway program added that method to winit's delegate at run time. Two quits were refused and a third went ahead; without it, the first one ended the program. This shows only that it can be done: the program had no window, sent `terminate:` to itself, and used neither eframe nor this app. GPUI has another delegate, which was not tried.

It was not done in this plan. It would be the first `unsafe` code in the app itself, would need a direct dependency on `objc2` on macOS, and could only be tested by hand.

## Known limitations

- Quitting on macOS, as above. (Fixed in [Plan 25](25-ask-before-quitting-macos.md).) Ending the process, logging out and shutting down were not looked into, and should be taken to drop the edits.
- With GPUI on macOS, closing the window should not quit the app, which would stay in the Dock without a window. That is GPUI's default according to its source; it was not observed, and was so before this plan. (Changed in [Plan 25](25-ask-before-quitting-macos.md).)
- `Delete Track Data` on the open track still drops unsaved edits with the rest of its data, without asking. (Fixed in [Plan 29](29-ask-before-deleting.md).)
- If a track was loading when the window was closed, `Keep Editing` leaves the present track open. It has to be opened again.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- In a native window: that each system honours the refusal, that a minimised window comes back (above all from the Windows taskbar), and that the window closes after an answer. No headless test reaches these. A scripted try of the egui window on macOS was blocked on 28 December 2026, because the screen was locked: the window opened, but its controls could not be reached. See the [native checklist](../testing/native-checklist.md).
