# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

@AGENTS.md

The guidelines above (TDD, test seams, audio-callback and privacy rules, commit style) apply in full. This file adds commands and architecture that span several files.

## Commands

The toolchain is pinned in `rust-toolchain.toml` (1.100.1, edition 2024). CI (`.github/workflows/ci.yml`) runs on Linux, macOS and Windows with `--locked`: fmt, then clippy `-D warnings`, then build, then test, then an offline smoke check of the packaged binary.

```bash
cargo test -p rusty-voice-scoring                       # one crate
cargo test -p rusty-voice-scoring silence_produces       # filter by test name
cargo test -p rusty-voice-library --test db_contracts    # one integration test file
cargo test -p rusty-voice-fixtures --test prd_acceptance # cross-crate PRD replay regressions

# Shared UI journeys sit behind the `ui-test` feature. Neither `cargo test --workspace` nor CI runs them.
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys
cargo run -p rusty-voice-desktop --features ui-test --example ui_compare -- egui --output <artifact-dir>

# Hardware-only tests are #[ignore]d; they need real audio devices.
cargo test -p rusty-voice-audio -- --ignored --nocapture

# Offline smoke check: creates/validates SQLite schema and stem cache, no window or audio.
cargo run -p rusty-voice-desktop --bin rusty-voice -- --smoke-check-offline <data-dir>

# Native window against isolated storage with simulated audio (ui-test builds only).
cargo run -p rusty-voice-desktop --features ui-test --bin rusty-voice -- --ui-test-data-dir <dir>

# macOS accessibility smoke against a real window; see the header of scripts/ui/macos-smoke.swift.

# Held-out corpus evaluation for analysis release gates.
cargo run --release -p rusty-voice-fixtures --example eval_corpus -- <manifest.json> --check-gates
```

On Linux, building needs the ALSA/GTK/xkbcommon/X11/Wayland dev packages listed in the CI workflow.

## Architecture

The dependencies form a strict layering. Lower crates never depend on higher ones:

- `scoring`, `pitch`: pure, deterministic and device-free. `scoring` holds pitch maths, range fit, profiles and phrase scoring. Both the desktop app and the offline fixtures reuse it unchanged.
- `transport`: playback timeline, clock and drift model (`clock.rs`), calibration, pitch shift and resampling. It has no CPAL dependency.
- `analysis`: offline separation (the `VocalSeparator` trait), melody tracking, segmentation, revisions and the analysis queue.
- `library`: Symphonia decoding, scanning, SQLite (`db.rs`, schema version `CURRENT_SCHEMA_VERSION`), the disposable stem cache, queries and attempt history.
- `audio`: the only crate that touches CPAL. `engine.rs` runs the real-time streams, with callbacks limited to preallocated `rtrb` rings and atomics. `negotiation.rs` keeps stream-config selection pure so it can be tested without hardware. Output frames carry generation tags so that seeks and loops flush stale capture and pitch data.
- `desktop` (bin `rusty-voice`, lib `rusty_voice_desktop`): the egui/eframe shell.
- `fixtures`: synthetic WAV generators, simulated delayed or drifting capture, PRD acceptance replays, and corpus-evaluation tooling.
- `ui-test`: toolkit-independent user-journey scenarios (`Scenario`, `UiDriver`, `run_scenario`).

### Desktop: controller and ports

- `AppController` (`controller.rs`) holds all application state and actions and is framework-independent. `RustyVoiceApp` (`app.rs`) is a thin egui wrapper. The `views_*.rs` files render state and call controller methods. `piano_roll.rs` contains pure geometry.
- External effects are injected through traits in `ports.rs`: `AudioPort` (real: `audio::AudioEngine`), `WorkerPort` (real: `worker::BackgroundWorker`) and `ClockPort` (`SystemClock`/`DeterministicClock`). Each has a matching `Fake*` implementation. Tests build the controller with `AppController::new_with_ports(...)` and an in-memory or temp `LibraryDb`. `new_default()` is for production only: it opens the user's data dir (`dirs::data_local_dir()/rusty-voice`), real audio and a real worker.
- Background work (import scan, decode, analysis) runs on bounded worker threads. Results come back as `WorkerEvent`s, which `poll_background_events()` drains once per frame. The UI thread must never decode or analyse synchronously.

### UI automation contract (`ui_testing.rs`, `crates/ui-test`, Plan 6)

UI journeys must act through rendered controls, found by accessible name via `EguiDriver`. They must never call controller methods directly. Only external inputs may be simulated, such as fixture audio and device or permission failures. Decoding, analysis and SQLite stay real. SQLite is read only to check outcomes, never to seed them. Scenario code must not import egui, because a future GPUI driver will reuse it. When a frontend, display or permission is unavailable, report it as blocked, never as a pass. Duplicate accessible labels should fail.

## Plans and evidence

`docs/plans/` holds sequenced work packages 01–06. Each one names requirement IDs, test seams and red/green/refactor slices; read the relevant plan before working in its area. `docs/prd/RustyVoice-PRD.md` defines the requirement IDs and release gates. Synthetic tests and fakes cannot certify latency, vocal accuracy, native accessibility or installer behaviour (see `packaging/README.md`). Never describe a headless pass as native or hardware validation.
