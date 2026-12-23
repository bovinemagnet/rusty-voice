# Plan 1 — Testable components and baseline CI

Status (23 December 2026): implemented. Slices 1–4 have tests: `crates/desktop/tests/controller_contracts.rs` (headless import → play → loop → saved summary, stale generations, listen-only, failed writes keep the last good state, semantic accessibility), the device-loss replay in `crates/fixtures/tests/prd_acceptance.rs`, and three-OS CI on the pinned toolchain. Slice 3 uses a custom AccessKit harness rather than `egui_kittest`. Schema migration is tested since [Plan 15](15-p0-gap-closure.md). Open: a written fixture-generation procedure. Requirements: all P0 integration contracts, especially LIB-03, AUD-02/04, PRA-01, SCO-01, HIS-01. Dependency: none.

## Scope and seams

Keep existing scoring, pitch, transport, analysis, and library crate boundaries. Extract a plain Rust application controller from `desktop/src/app.rs`; do not create a parallel domain model for each UI toolkit. Inject an audio command/event port, worker port, clock/ID source, and repository boundary. Use real temporary SQLite for persistence contracts and fakes only where device/worker scheduling must be controlled. Separate window creation from controller construction so tests never open the default microphone or a user's database.

Current fixture tests exercise useful library/domain paths, but they do not drive the desktop event loop or actual CPAL buffers. The simulated device-loss test starts `AudioEngine`; replace that dependency with an explicit device-event seam for deterministic default CI, retaining actual-device tests as opt-in validation.

## TDD slices

1. **Red:** characterize import → ready → open → play → loop → saved summary using explicit events. Add failing regressions for stale generations, listen-only persistence, and UI construction requiring hardware. **Green:** extract only the controller and ports needed by those cases. **Refactor:** views render state and dispatch commands; no direct decoding or audio stream creation.
2. **Red:** a repository write failure must produce an actionable error and preserve the last good state. **Green:** replace swallowed persistence results in affected workflows. **Refactor:** share error presentation without hiding failed writes behind empty lists.
3. **Red:** interaction tests assert keyboard focus, retry commands, and accessible names on essential controls. **Green:** add a version-compatible egui test harness and semantic view state. **Refactor:** keep geometry transforms pure and reserve image snapshots for layout regressions.
4. Add Windows, macOS, and Linux CI with locked dependencies, required native build packages, and separate deterministic versus device/manual jobs. Freeze the Rust toolchain and document reproducible fixture generation. CI failures must not silently skip acceptance tests.

## Component test matrix

| Component | Behavioral tests to add or strengthen |
| --- | --- |
| scoring | Boundary trimming, zero denominators, malformed/overlapping samples, octave errors, recommendation thresholds and ties |
| pitch | Window timestamps, gap resets, clipping, low voices; real-voice accuracy belongs to Plan 3 |
| transport | Actual consumed frames versus queued frames, discontinuities and partial blocks, mixed rates |
| audio | Negotiation, permission errors, callbacks, overflow, disconnect and reconnect via fake adapters |
| analysis | Job state transitions, cancellation, quality classification and revision acceptance |
| library | Transactions, migrations, reopen after failure, cache invalidation and deletion isolation |
| desktop | Controller transitions, focus/actions, timeline geometry and accessible summaries |
| fixtures | Cross-crate replay with jitter, drift, non-vocal spans and separate loop generations |

Run `cargo test -p rusty-voice-desktop`, `cargo test -p rusty-voice-library`, and `cargo test -p rusty-voice-fixtures --test prd_acceptance`, then the four workspace checks in AGENTS.md. Acceptance: deterministic tests work without a desktop session, network, real audio devices, or personal files; each changed behavior has an observed red test and green result. Native accessibility and hardware remain separate release gates.
