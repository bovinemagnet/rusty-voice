# Plan 25 — Ask before quitting on macOS drops melody edits

Status (28 December 2026): implemented on `fix/ask-before-quitting-macos`. The hook is tested in a real `NSApplication`, and refuses to quit in both real apps; the question itself has not been seen in a real window. Requirement: ANA-04. Depends on Plan 24.

**Goal:** Cmd+Q, `Quit` in the menu or the Dock, and logging out never drop unsaved melody edits until the singer has chosen.

**Before this plan:** they ended the app at once. Plan 24 recorded this as a limitation.

## Behaviour

1. With unsaved edits, the quit is refused and the window is asked to close instead. That shows the question from Plan 24, with the same answers. If the app is hidden (Cmd+H) or its window minimised, it comes back into view.
2. After `Save Edits` or `Discard Edits` the app ends. If logging out or shutting down was what asked, that has been called off, and has to be started again.
3. With nothing unsaved, or no window to ask in, the app quits at once and holds nothing up.
4. If the hook cannot be added, the app says so on standard error and quits as before.
5. With GPUI on macOS, closing the window now quits the app, as it does with egui and on other systems. Otherwise a quit that asked first would leave the app in the Dock without a window.

## Components

- `crates/desktop/src/macos_quit.rs` (macOS only): `install` adds `applicationShouldTerminate:` to the class of the delegate that winit or GPUI has set. `set_asks` tells it whether there is something to ask, per thread, as the interface and AppKit share the main one.
- `crates/desktop/src/controller.rs`: `asks_before_closing`, which `request_close` now uses too.
- `crates/desktop/src/app.rs`, `gpui_app/mod.rs`: keep `set_asks` up to date. `main.rs` and `gpui_app/mod.rs`: call `install`. GPUI uses `QuitMode::LastWindowClosed`.
- `Cargo.toml`: a direct dependency on `objc2` 0.6, on macOS only. It was already used through other crates, so nothing new is downloaded.

This is the first `unsafe` code in the app itself. It is confined to `macos_quit.rs`. No schema changes.

## Slices

- [x] **Controller.** Red: nothing says whether there is something to ask.
- [x] **Hook.** Red: the delegate does not answer `applicationShouldTerminate:`.
- [x] **Frontends.** Red: neither says that there is something to ask.
- [x] Full validation, and `ui_compare`.
- [ ] A quit with unsaved edits in each real window.

## Tests

- `macos_quit.rs`: the real hook in a real `NSApplication`, with a transparent window. It checks that `terminate:` is refused and the window then closes, also when the app is hidden or the window minimised, and that a quit is allowed with nothing to ask, without a window, and after an answer. It has its own `main`, as AppKit needs the main thread, so it is not in the test counts. On other systems it does nothing.
- `controller_contracts.rs`: `quitting_waits_only_while_there_is_something_to_ask`.
- `ui_buttons.rs`: the two closing tests also check, on macOS, what the hook would be told.

All failed first. Three cases were added to `macos_quit.rs` later: a hidden app, which failed until it was dealt with, and a minimised window and one without a close button, which passed. Seventeen breakages were made on purpose, and all were caught. None covers the calls to `install` or GPUI's quit mode, which no automated test reaches.

On 28 December 2026 a script also started the test window of each frontend on macOS 27.2.1, with isolated storage, and asked it to quit with nothing unsaved. Both ended normally.

A throwaway build of both then took it that there was something to ask for a few seconds, and printed what the hook did. In both, the hook was installed, the quit was refused, the window refused to close, and the app went on running; a hidden app came back. A quit after those seconds ended the app. The screen was locked, so no control could be reached: real edits, the question on screen and its answers were not tried, nor was closing the GPUI window by its button.

## Known limitations

- With GPUI there is no menu bar, so Cmd+Q is not expected to do anything there; `Quit` in the Dock does. This was so before.
- Logging out and shutting down send the same request, but were not tried.
- Ending the process, as `Force Quit` does, still drops the edits.
- Quitting without a question on Windows and Linux, other than by closing the window, was not looked into.
- The hook relies on winit and GPUI not answering `applicationShouldTerminate:` themselves. If a later version does, the message in point 4 appears, and the app quits without asking.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands), and on macOS:

```sh
cargo test -p rusty-voice-desktop --test macos_quit --locked
```

## Remaining validation

- Section 7 of the [native checklist](../testing/native-checklist.md), in both frontends.
