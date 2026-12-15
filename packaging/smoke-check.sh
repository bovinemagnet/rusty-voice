#!/usr/bin/env bash
set -euo pipefail

# Clean-machine offline smoke check for Rusty Voice builds (Plan 4 Slice 6).
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

echo "[1/5] Checking release manifest and platform packaging metadata..."
test -f packaging/release-manifest.json
test -f packaging/macos/Info.plist
grep -q "NSMicrophoneUsageDescription" packaging/macos/Info.plist
test -f packaging/windows/rusty-voice.wxs
test -f packaging/linux/rusty-voice.desktop

echo "[2/5] Building workspace offline with locked dependencies..."
cargo build --workspace --locked --offline

echo "[3/5] Running deterministic workspace tests..."
cargo test --workspace --locked --offline

echo "[4/5] Assembling staged package and running compiled binary offline smoke check..."
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT
DATA_DIR="$STAGE_DIR/clean_data"

if [ "$(uname -s)" = "Darwin" ]; then
  APP_BIN="$STAGE_DIR/Rusty Voice.app/Contents/MacOS/rusty-voice"
  mkdir -p "$STAGE_DIR/Rusty Voice.app/Contents/MacOS"
  cp target/debug/rusty-voice "$APP_BIN"
  cp packaging/macos/Info.plist "$STAGE_DIR/Rusty Voice.app/Contents/Info.plist"
  "$APP_BIN" --smoke-check-offline "$DATA_DIR"
else
  mkdir -p "$STAGE_DIR/bin" "$STAGE_DIR/share/applications"
  cp target/debug/rusty-voice "$STAGE_DIR/bin/rusty-voice"
  cp packaging/linux/rusty-voice.desktop "$STAGE_DIR/share/applications/rusty-voice.desktop"
  "$STAGE_DIR/bin/rusty-voice" --smoke-check-offline "$DATA_DIR"
fi
test -f "$DATA_DIR/library.sqlite"

echo "[5/5] Verifying eval_corpus refuses missing corpus manifest..."
if cargo run -p rusty-voice-fixtures --example eval_corpus --locked --offline -- /nonexistent/manifest.json >/dev/null 2>&1; then
  echo "ERROR: eval_corpus unexpectedly succeeded on missing manifest!" >&2
  exit 1
fi

echo "Smoke check passed (automated checks only; native installer/signing/hardware/a11y/corpus gates remain separate)."
