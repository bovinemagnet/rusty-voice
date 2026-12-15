# Rusty Voice Packaging & Release Qualification

All platform packaging derives from [release-manifest.json](release-manifest.json).

## Platform Packaging

- **macOS (`aarch64-apple-darwin`)**: Assemble `Rusty Voice.app/Contents/MacOS/rusty-voice` with `packaging/macos/Info.plist` (includes `NSMicrophoneUsageDescription` required by CoreAudio/TCC). Public distribution requires Developer ID signing (`codesign --options runtime`) and Apple notarization (`xcrun notarytool submit`).
- **Windows (`x86_64-pc-windows-msvc`)**: Build `target/release/rusty-voice.exe` and package via WiX v4 using `packaging/windows/rusty-voice.wxs`. Public distribution requires Authenticode code signing.
- **Linux (`x86_64-unknown-linux-gnu`)**: Install `rusty-voice` alongside `packaging/linux/rusty-voice.desktop`. Runtime audio/GUI dependencies: PipeWire or ALSA (`libasound2`), GTK 3 (`libgtk-3-0`), and `libxkbcommon0`.

## Clean-Machine & Hardware Release Gates (Not Certified by Unit Tests Alone)

Before claiming P0 public release readiness, record measurements on the PRD hardware matrix (Mac mini M4, Windows x64 laptop, x86-64 Linux PipeWire/ALSA on Garuda and mainstream LTS):
1. Run `packaging/smoke-check.sh` offline on a clean user profile.
2. Verify VoiceOver (macOS), Narrator (Windows), and Orca (Linux) keyboard-only journeys, high DPI, large text, contrast, and reduced motion.
3. Measure p95 live trace latency (<=100 ms), p95 calibrated timing error across 10 minutes (<=30 ms), and a 30-minute wired session without dropouts (Bluetooth tested separately).
4. Evaluate held-out mixed-song corpus via `cargo run --release -p rusty-voice-fixtures --example eval_corpus -- <manifest.json> --check-gates` (add `--features separator-onnx` and `--separator-model <manifest.json>` to compare a model backend).
4a. Evaluate separation quality and cost per backend with `cargo run --release -p rusty-voice-separator --example eval_separation -- <corpus.json> [--model <manifest.json>]` (build with `--features onnx` for `--model`); record peak memory for a 4-minute track with `/usr/bin/time -l` (macOS) or `/usr/bin/time -v` (Linux). A missing corpus, model or asset reports blocked or failed, never pass.
5. Verify >=8/10 first-time users complete import -> sing -> retry without assistance.
