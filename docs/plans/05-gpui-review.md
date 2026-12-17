# GPUI assessment and optional TDD trial

Decision proposed 15 December 2026: **keep egui/eframe for the current implementation; evaluate GPUI with a small comparative trial before any migration.** GPUI is a credible alternative for a polished custom desktop interface, but there is no measurement showing it is better for Rusty Voice today.

## Current application cost

The workspace uses egui/eframe 0.36. Its desktop already contains the library, practice, profile and audio screens, custom piano roll, overview, editor and keyboard shortcuts. Since the initial review, orchestration has moved into `AppController` with injectable ports, and background import/decode work is present. Reuse those boundaries. A framework change would rewrite the view layer, not improve vocal extraction, audio timestamps, calibration or score correctness.

The existing PRD proposes evaluating egui custom painting. Preserve that baseline while extracting the framework-independent controller in Plan 1. No UI dependency change is made by this review.

## Current upstream evidence

Sources checked during this review; use the exact release's documentation when implementing, since latest pages can change.

| Criterion | egui/eframe baseline | GPUI assessment |
| --- | --- | --- |
| Desktop coverage | eframe lists Windows, macOS and Linux support ([upstream](https://github.com/emilk/egui)) | Current installation docs cover all three, with Xcode/Metal tools, MSVC/SDK, and Linux backend packages; Windows/Linux absence is not a valid current objection ([installation](https://gpui.rs/docs/installation/)) |
| Custom piano roll | Existing painter-based implementation; GPU rendering is available through egui integrations | GPU rendering and custom elements make it a plausible fit for a dense timeline; upstream performance claims are not Rusty Voice benchmarks ([API overview](https://docs.rs/gpui/latest/gpui/)) |
| State and background work | Needs controller extraction and bounded worker integration | Entity/view state and explicit notifications may help organize updates; migrating still requires the same audio-safe message boundaries ([API overview](https://docs.rs/gpui/latest/gpui/)) |
| TDD | `egui_kittest` supports semantic interaction and optional image snapshots; select a release compatible with 0.36 ([testing](https://docs.rs/egui_kittest/latest/egui_kittest/)) | Test contexts simulate input, actions, asynchronous work and clock advancement without desktop windows; this is a meaningful capability, not exclusive proof of superiority ([testing](https://gpui.rs/docs/concepts/testing/)) |
| Accessibility | Existing custom canvas needs semantic controls and native validation | AccessKit adapters cover macOS, Windows and Linux; custom elements still require roles, actions and focus behavior. Platform screen-reader testing remains necessary ([accessibility](https://gpui.rs/docs/app/accessibility/)) |
| Maintenance | Existing code and dependencies are already integrated | Pre-1.0 APIs can break; keep `gpui`/`gpui_platform` versions compatible and review release migration notes ([versioning](https://gpui.rs/docs/reference/versioning/)) |
| Licensing/assets | Upstream egui lists MIT/Apache-2.0 | GPUI lists Apache-2.0; bundled fonts/example artwork have separate notices. Review the chosen dependency/asset set ([licence section](https://docs.rs/gpui/latest/gpui/)) |

GPUI's likely benefits are structured view state, flexible styling, explicit action/focus handling and a capable test scheduler. These are engineering opportunities, not demonstrated wins for this app. Costs include porting every screen/custom element, replacing interaction tests, learning a new lifecycle, qualifying native input/accessibility again, and maintaining new platform build dependencies. Keep audio and scoring entirely outside either UI runtime.

## Bounded comparative trial

**Automation prerequisite:** implement [Plan 6](06-ui-automation.md) for egui first. The GPUI trial must implement its `UiDriver` contract and run the same scenarios through rendered controls. Automatic testability is the highest-priority gate: do not accept a GPUI prototype based only on screenshots, controller tests, or speed. Compare semantic outcomes across renderers and keep separate visual baselines. Native-window evidence is reported separately from headless tests.

Status (17 December 2026): prototype built, decision not made. An opt-in GPUI frontend (`--features gpui`, `rusty-voice --gpui`, `gpui` 0.3.0) implements the [Plan 6](06-ui-automation.md) `UiDriver`. The shared journeys and the `ui_buttons` suite pass on both frontends with matching outcomes, verified locally on macOS. CI's `gpui-frontend` job first ran on 17 December 2026 (PR #2): it passed on macOS and Windows. On Linux the GPUI build and tests ran, but `egui_library_all_buttons` timed out after 30 s waiting for analysis. With the button suite limited to two test threads in that job, the rerun passed on all three systems; the cause (probably CPU contention on the runner) is not confirmed, and `ui_journeys` keeps the same 30 s wait without a thread limit. Steps 3 and 4 are not done: no frame-time, input-latency, CPU, memory, package-size or 10,000-track measurements, and no native platform or screen-reader tests. The decision gate below is therefore unmet and egui stays the default. Requirements: PRA-01/04, AUD-02/04, section 3 accessibility and section 9 responsiveness. Dependency: Plan 1 controller and reproducible replay feed. Budget proposal: five engineering days; stop with a written result if platform setup or missing APIs consume the budget.

1. **Red:** shared controller tests assert seek generation resets, loop actions, no stale trace, and no capture in passive screens. **Green:** build a separate GPUI prototype using the same controller and fake/replay audio port. Pin official upstream versions and record the lockfile; do not mix community forks into the comparison unnoticed. **Refactor:** keep entities focused on presentation.
2. **Red:** GPUI harness tests exercise keyboard note selection, reference-tone/retry actions, focus restoration, reduced-motion state and asynchronous progress. **Green:** implement one representative practice screen with piano roll, ruler, live trace, overview/A–B handles, device-loss banner and phrase summary. **Refactor:** share geometry and domain transforms with the egui baseline.
3. Run identical release-mode replays on both UIs: same song, viewport, note/trace count, fonts/scale, progress load and display hardware. Include a 10,000-track library list as a stress case; this is a proposed test load, not a PRD requirement. Measure p50/p95/p99 frame times, input-to-paint latency, idle CPU, peak memory, startup and build/package size. Report audio underruns separately.
4. Test Windows, macOS and Linux (Wayland and X11 where supported), DPI changes, file dialogs/drop, keyboard focus and VoiceOver/Narrator/Orca. GPUI's simulated-input harness cannot certify native input or screen-reader behavior.

Commands: shared `cargo test -p rusty-voice-desktop` contracts plus the prototype's `cargo test -p <prototype-package>` once its name exists; enable GPUI `test-support` for its tests. Run workspace checks for shared changes. Record exact prototype commands and dependency versions with results.

## Decision gate and migration order

Adopt GPUI only if it meets all P0 interaction/accessibility/platform checks and demonstrates an agreed practical benefit. Proposed comparison threshold: at least 20% lower p95 frame time on the dense timeline where the egui baseline misses its 16.7 ms frame budget, or completion of a documented accessibility/interaction blocker that cannot reasonably be fixed in egui. No worse audio stability; explain CPU/memory regressions. These are proposed trial criteria, not existing product requirements or measured results.

If both meet the needs, retain egui because it avoids a view rewrite. If GPUI wins, record an architecture decision, port the practice screen first, then library/profile/audio/editor flows, and run the same contract and native tests before switching the default executable. Keep the egui baseline available until parity; remove it only after acceptance. Do not let the optional trial delay audio correctness or mixed-song feasibility work.
