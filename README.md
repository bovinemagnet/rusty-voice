# Rusty Voice

Local-first desktop singing practice application for Windows, macOS, and Linux built in Rust.

## Workspace Architecture

- `crates/scoring` (`rusty-voice-scoring`): Deterministic pitch math (`m = 69 + 12 * log2(f / 440)`), duration-weighted range fit & key recommendations (`-6..=+6` semitones), guided range exercise state machine, phrase scoring (`H/V`, `V/E`, `100*H/E`), and evidence-based coaching prompts. Zero UI or audio device dependencies.
- `crates/pitch` (`rusty-voice-pitch`): Low-latency monophonic YIN pitch tracker (`60–1,200 Hz`, zero hot-path allocations, explicit low-voice G2/A2 support, silence/unvoiced suppression, clipping detection).
- `crates/transport` (`rusty-voice-transport`): Sample-accurate playback engine, device clock drift model & calibration signature invalidation, audible chirp loopback calibration, duration-preserving phase-vocoder pitch shifter (`±6` to `±12` semitones, bit-exact bypass at `0`), A–B loops, 2-second count-in, reference tones, stem mixing, and `44.1 kHz <-> 48 kHz` resampling.
- `crates/separator` (`rusty-voice-separator`): Standalone vocal separation with no dependency on other workspace crates: a fallible, cancellable, progress-reporting `VocalSeparator` trait; the default deterministic pure-Rust spectral centre-channel backend (`spectral-center-v1`); a model-agnostic segment engine (resampling, normalisation, overlapping segments, exact-length output); a WAV/FLAC/MP3 `files` front-end with the `separate` CLI; an opt-in `onnx` feature that runs a local HTDemucs ONNX export described by a manifest (licence, provenance, SHA-256-pinned weights, absolute ONNX Runtime library path; nothing downloaded, telemetry off); and `eval_separation` for SDR evaluation against an aligned-vocal corpus. Run `cargo run -p rusty-voice-separator --example separate -- <input> <out-dir>`, or with a model `cargo run -p rusty-voice-separator --features onnx --example separate -- --model <manifest.json> <input> <out-dir>`; evaluate with `cargo run --release -p rusty-voice-separator [--features onnx] --example eval_separation -- <corpus.json> [--model <manifest.json>]`.
- `crates/analysis` (`rusty-voice-analysis`): Re-exports the `VocalSeparator` API, multi-candidate harmonic + Viterbi lead melody tracker, ambiguity/harmony detection, vibrato-aware note segmentation preserving raw 10 ms contours separately, undo/redo melody revisions & reanalysis review, and resumable priority analysis queue.
- `crates/library` (`rusty-voice-library`): Read-only FLAC, MP3 (CBR/VBR), and PCM WAV decoding via Symphonia, recursive Unicode folder scanning with per-file error reporting, SHA-256 content tracking & relinking, local SQLite persistence (`rusqlite`), disposable stem cache with byte budget, search/filter, and path-redacted diagnostic export.
- `crates/audio` (`rusty-voice-audio`): CPAL device discovery & independent input/channel/output routing, lock-free preallocated `rtrb` ring buffers (zero allocations/locks/I/O inside callbacks), on-demand microphone lifecycle, opt-in monitoring (off by default), and device-loss recovery.
- `crates/desktop` (`rusty-voice`): Native desktop UI supporting both the default `eframe`/`egui` frontend (`--egui`) and an opt-in `gpui` frontend (`--features gpui -- --gpui`) over a shared controller, ports, and pure piano-roll geometry (horizontal scrolling piano roll with playhead at 30%, sticky pitch ruler, comfortable-range shading, striped uncertain targets, reduced-motion & high-contrast modes, whole-song overview with draggable A–B loops, inline melody editor, library browser, profile range setup, and audio calibration).
- `crates/fixtures` (`rusty-voice-fixtures`): Deterministic offline audio fixture generators, simulated delayed capture replay, and end-to-end PRD acceptance regression tests.

## Build, Test, and Lint Commands

```bash
cargo build --workspace
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

## Launch Desktop App

UI-driven journeys and frontend comparison commands are documented in
[UI automation](docs/testing/ui-automation.md). The shared suite covers both
the default `egui` frontend and the opt-in `gpui` frontend. The window title
indicates the active renderer: `Rusty Voice (egui)` or `Rusty Voice (GPUI)`.

### egui mode (default)

```bash
cargo run
# or explicitly:
cargo run -- --egui
```

### GPUI mode

Because the repository root `Cargo.toml` is a virtual workspace, pass
`-p rusty-voice-desktop` alongside `--features gpui`:

```bash
cargo run -p rusty-voice-desktop --features gpui -- --gpui
```

### Release builds (recommended for real-time audio/DSP)

```bash
# egui
cargo run --release -- --egui

# GPUI
cargo run --release -p rusty-voice-desktop --features gpui -- --gpui
```

### Dual-mode binary

Building with `--features gpui` compiles both frontends into the single
`rusty-voice` executable so you can switch at launch with `--egui` or `--gpui`:

```bash
cargo build --release -p rusty-voice-desktop --features gpui

./target/release/rusty-voice --egui
./target/release/rusty-voice --gpui
```

### Additional CLI flags

- `--help` / `-h`: print available options.
- `--smoke-check-offline [DIR]`: initialize SQLite schema and stem cache headlessly without opening a window, then exit.
- `--ui-test-data-dir <DIR>`: launch an isolated native test window with simulated audio (requires `--features ui-test`, or `--features "gpui,ui-test"` with `--gpui`, and a `.rusty-voice-ui-test` marker file inside `<DIR>`).
