# UI automation and frontend comparison

The shared suite drives rendered controls and can be reused by a GPUI frontend. It does not require microphones, a display server, network access, or a personal library. Eleven user journeys cover import/transport, profile/preferences/restart, scored history, device recovery, disabled controls and text focus, overview dragging/key changes/octave practice, reanalysis/restart/review, phrase progress over four sung passes, a range warm-up sung through the simulated microphone, MIDI melody import, alignment and export through simulated file dialogues, and recording, playing and deleting takes.

## Run the egui baseline

```sh
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --locked
cargo run -p rusty-voice-desktop --features ui-test --example ui_compare --locked -- egui --output /tmp/rusty-voice-egui
```

Add `--offline` before `--` to use cached dependencies. CI runs this on Windows, macOS and Linux and uploads `ui-journeys-egui-<os>` artifacts even when scenarios fail. Each case gets a temporary database/cache and generated WAV. The comparison runner continues through all scenarios and exits nonzero if any fail. The Cargo tests expose each journey separately, plus a native-launch isolation check.

Artifacts include one JSON report per scenario and `suite.json`. Reports contain schema version, frontend, platform, elapsed duration, action log, final semantic tree, database evidence and selected intermediate checkpoints. Duration is diagnostic, not a renderer benchmark. A timeout includes the last tree. Deliberately missing or disabled controls fail; a duplicate actionable name is an error. The tree is updated incrementally and stale subtrees are pruned.

The generated harmonic guide currently requires review. The scored journey approves its note through the melody editor, replays generated PCM through the real pitch tracker, pauses through the UI, and verifies the visible score against the saved summary. It never seeds approved targets or completed scores in storage. Decode, scan, analysis, scoring and SQLite use application code; device events and playback telemetry use a responsive simulated audio port. This does not measure CPAL timing or separation accuracy.

## Plug in GPUI

`crates/ui-test` has no egui, GPUI, audio or database dependency. Implement its `UiDriver` trait in the new frontend's test adapter and call `run_scenario` for every `Scenario::ALL` entry. Reuse the fixture/environment behavior, expected labels and evidence schema. Keep framework node IDs and input types inside the adapter. Do not implement `Click` by calling controller methods: dispatch input or accessibility actions to the actual rendered control. UI actions and external simulated-device stimuli are distinct enum variants.

Expose the same accessible names for shared controls (`Low note`, `High note`, `Loop name`, `Song overview`, etc.). Resolve labels, enabled state and current bounds from the rendered tree. Resolve controls again after layout updates. Real file-picker coverage is separate: these headless journeys enter the import path via file-drop events.

## Run GPUI journeys and compare frontends

The GPUI frontend is enabled via `--features gpui` and shares the same `rusty-voice` binary (`--egui` vs `--gpui`). Its headless `GpuiDriver` runs inside GPUI's `VisualTestContext`, dispatching real mouse, keyboard, and file-drop events to layout-computed bounds of rendered GPUI elements.

```sh
cargo test -p rusty-voice-desktop --features "gpui,ui-test" --test ui_journeys --locked
cargo run -p rusty-voice-desktop --features "gpui,ui-test" --example ui_compare --locked -- egui --output /tmp/rusty-voice-egui
cargo run -p rusty-voice-desktop --features "gpui,ui-test" --example ui_compare --locked -- gpui --output /tmp/rusty-voice-gpui
cargo run -p rusty-voice-desktop --features "gpui,ui-test" --example ui_compare --locked -- compare /tmp/rusty-voice-egui/suite.json /tmp/rusty-voice-gpui/suite.json
```

The comparator requires each scenario exactly once, schema version 1, successful outcomes and evidence on both sides. It compares final and intermediate business outcomes; score tolerance is 0.01 points. Missing/failed scenarios, changed loop bounds, lost preferences, changed review state or different saved scores fail. Renderer-specific pixels/roles, elapsed times and platform strings are not parity assertions. Without `--features gpui`, requesting `gpui` from `ui_compare` or `--gpui` from `rusty-voice` exits nonzero with a feature hint rather than silently falling back.

CI's `gpui-frontend` job (added 17 December 2026; first run passed on macOS and Windows; on Linux the GPUI build and tests ran but one egui button test timed out after 30 s waiting for analysis. With `--test-threads=2` on the button suite the rerun passed; the cause, probably runner CPU contention, is not confirmed. Analysis and stem saving have been much faster in development builds since 23 December 2026, but the wait is still 30 s of wall-clock time) runs the GPUI clippy check, both test suites and the comparison above on Windows, macOS and Linux, and uploads `ui-journeys-gpui-<os>` artifacts. Run both frontends on the same revision and fixtures. Maintain separate screenshot baselines for each renderer, OS and scale; do not make egui's pixels the GPUI acceptance criterion.

## Native macOS smoke

The optional native shell runs the real eframe window with isolated storage and simulated audio. Its title/banner identify it as a test. Normal production builds do not accept this test mode.

```sh
cargo build -p rusty-voice-desktop --features ui-test --locked
swiftc -module-cache-path /tmp/rusty-voice-swift-cache scripts/ui/macos-smoke.swift -o /tmp/rusty-voice-macos-smoke
/tmp/rusty-voice-macos-smoke "$PWD/target/debug/rusty-voice"
```

This script requires a logged-in macOS desktop and Accessibility permission for the automation executable/host. It navigates native controls, saves the range, toggles reduced motion, closes the window, restarts the process and checks persistence. It creates its own marked temporary directory. Missing permissions, missing/ambiguous controls, failure to close or missing persistence produce a nonzero exit. Never treat a permission failure as a skipped passing test.

For inspection, create a disposable directory containing `.rusty-voice-ui-test`, then run `rusty-voice --ui-test-data-dir <directory>`. Unmarked directories are rejected before storage initialization. Do not use your real library directory.

For what automation cannot check, work through the [native checklist](native-checklist.md) by hand.

## Validation boundary

On 16 December 2026, the seven headless journeys passed locally on macOS. On 17 December 2026, with `--features "gpui,ui-test"` on macOS, `ui_journeys` (17 tests) and `ui_buttons` (12 tests) passed and `ui_compare compare` reported that all shared scenario outcomes match. The Swift runner compiled, but its execution was blocked by macOS Accessibility permissions. A separate native launch could not be inspected through this session's app automation surface; it is not recorded as a native pass.

Native Windows/Linux adapters, permission-dialog automation, full file-picker coverage, image baselines, release-mode frame/input latency benchmarks, GPUI runs on Windows and Linux, and native GPUI parity remain qualification work. Headless tests do not establish screen-reader usability, GPU rendering quality, hardware timing or installer behavior. See [Plan 6](../plans/06-ui-automation.md) and [Plan 5](../plans/05-gpui-review.md).
