# Plan 6 — Shared UI journeys and frontend comparison

Status (17 December 2026): shared contract, seven journeys on both egui and GPUI, outcome comparator, egui CI reports, a GPUI CI job (first run 17 December 2026: macOS and Windows passed; Linux ran, with one egui button test timing out; it passed on rerun with two test threads, cause not confirmed) and an opt-in native macOS smoke runner implemented. Native execution is blocked locally by Accessibility permission; Windows/Linux native adapters and visual/performance qualification remain open. See [runnable commands and coverage](../testing/ui-automation.md). Requirements: LIB-01/02, PRO-01, AUD-02/04, PRA-01–04, SCO-01, HIS-01, PRD section 3. Depends on Plan 1's injectable controller; provides the automated acceptance gate for Plan 5. Automatic testing is the first migration criterion.

## Contract

Write user journeys once against a toolkit-independent `UiDriver`. Drivers activate controls by accessible name, enter text, send keys, drop fixture files, wait for visible conditions, and restart with the same isolated data directory. The egui adapter must drive the actual view handlers. A future GPUI adapter implements the same interface; it must not call controller methods to simulate a click. Scenario code must not import egui or GPUI.

Separate UI actions from the test environment. The environment may supply fixture audio, simulated permission/device failures and deterministic capture. SQLite and source-file hashes are independent outcome checks. It must not inject completed scores, bypass Save/Import handlers, or write expected results into the database. Keep the current controller tests as lower-level coverage.

## Test layers

| Layer | Execution and purpose |
| --- | --- |
| UI journeys | Headless rendering and real input/accessibility dispatch; real decoding, analysis and SQLite; repeatable audio-port simulation. Fast mandatory CI for each frontend. |
| Native smoke | Launch a real window with isolated data and simulated audio; automate visible controls through OS accessibility. Proves native adapter/window integration. |
| Visual/performance | Capture equivalent checkpoints; maintain separate reviewed screenshots per toolkit/platform. Compare semantic outcomes across toolkits, not exact pixels. Measure release builds on the same hardware. |
| Hardware qualification | Real CPAL routes, microphones and loopback; stays separate from simulated UI tests. |

Existing `egui::Context::run_ui` tests are a useful starting point. [egui_kittest 0.36](https://docs.rs/egui_kittest/0.36.0/egui_kittest/) supports semantic actions and optional snapshots; use either that version-compatible harness or the existing AccessKit event approach. [GPUI testing](https://gpui.rs/docs/concepts/testing/) supports simulated input and controlled executor time. Neither certifies native input. Native adapters should use [macOS XCUIAutomation](https://developer.apple.com/documentation/XCUIAutomation), [Windows UI Automation](https://learn.microsoft.com/en-us/windows/desktop/WinAuto/uiauto-uiautomationoverview), and [Linux AT-SPI](https://gnome.pages.gitlab.gnome.org/at-spi2-core/devel-docs/atspi-python-stack.html). Verify adapter/toolchain support on each runner; missing permissions or a display must be reported as blocked, never as a pass.

## TDD implementation slices

1. **Red:** shared scenarios fail against an egui driver when a required accessible control is absent. **Green:** implement semantic lookup, input dispatch, bounded waits and diagnostic artifacts. **Refactor:** keep toolkit types and IDs inside drivers; merge incremental accessibility-tree updates rather than assuming each frame contains a full tree. Duplicate labels must fail unless explicitly scoped.
2. **Red:** import a generated rights-cleared WAV through the UI, open practice, play/pause, alter key, recover denied input, and verify the emitted commands and visible state. **Green:** use production scan/decode/analysis/persistence with a responsive simulated audio service; add missing semantic labels. **Refactor:** move fixture/environment setup out of scenarios. Input actions must fail for hidden/disabled/missing controls.
3. **Red:** set profile range, save preferences, sing a deterministic pass, reopen and delete its attempt, and restart without losing saved state. **Green:** drive all application actions through the rendered UI; inspect SQLite only for outcome assertions. **Refactor:** share the scenario suite with GPUI using the same expected results and tolerances. Add pointer hit-testing and keyboard-focus cases so accessible activation is not the only input path tested.
4. **Red:** native launch must refuse an absent isolated data directory/test configuration, and a missing accessible control must fail the native smoke run. **Green:** add an explicit test build/launch mode that uses the real UI and isolated storage, never opens audio hardware, and provides controllable replay inputs. Add a native smoke driver on the current platform; other platforms require their own executed evidence. **Refactor:** share selectors/scenario vocabulary without adding test-only UI controls to production screens.
5. **Red:** a broken UI action must produce a failing CI job and useful artifacts. **Green:** execute the egui suite on each PR, add GPUI as a required matrix member when available, and publish results with frontend/version, scenario IDs, durations, final semantic state and failures. **Refactor:** add independent screenshot baselines and native-runner jobs as their adapters are qualified. No automatic baseline acceptance or retries that conceal an initial failure.

## Required comparison scenarios

| Scenario | Assertions |
| --- | --- |
| Import and practice | Isolated-vocal import via drop/picker, track appears, opens, transport works, original bytes unchanged |
| Profile and preferences | Named range fields accept A2–C4, save succeeds without capture, reduced motion/contrast survive restart |
| Scored attempt | Replay PCM through pitch tracking, pause/finish saves one summary, visible accuracy/coverage agree with saved result |
| History | Reopen restores phrase/reference/settings; delete removes only the selected attempt |
| Recovery | Denied mic permits playback, Retry requests capture; device loss pauses and leaves monitoring off |
| Input parity | Pointer, keyboard and accessibility actions have the same effects; text editing does not trigger transport shortcuts |
| Timeline | Seek/loop clears stale trace, key shifts preserve loop bounds; overview drag is separately exercised |
| Reanalysis | Edit/reanalyse/review/restart preserves corrections and old attempt references |

A missing GPUI frontend is reported as unavailable, never counted as passing. Start with the egui baseline and require the shared practice subset before accepting the Plan 5 prototype; require the complete implemented suite before migration. Record remaining scenario gaps explicitly.

## Isolation, waits, and artifacts

Use one temporary data directory per case; restart deliberately reuses only that directory. Fixtures are generated locally. No tests touch the user's catalogue or request microphone permission. Simulated audio must be visibly identified in native test launches. Native test support is opt-in at build/launch time.

Use semantic condition waits with a finite deadline/frame budget. Record the last tree, action log and error on timeout. Resolve controls afresh after layout changes. Normalize only unstable IDs/timestamps for comparisons; never normalize score, revision, loop, disabled-state or focus differences. Screenshot tests need fixed viewport, font scale and paused/replay time; retain separate baselines for different renderers. Performance tests must use real elapsed time and record OS/GPU/CPU/build settings.

## Commands and acceptance

Document actual runnable commands with the implementation. Run targeted UI journeys, then workspace test/build/fmt/clippy. Native smoke results must identify platform, permission/display availability and simulated-versus-hardware audio. A headless success cannot be described as a native end-to-end pass.

Done means: egui journeys pass through real rendered controls; a second driver can reuse scenarios without importing the first toolkit; deliberate missing/disabled controls fail; isolated restart/persistence works; CI archives useful failures; supported native adapters have executed evidence. GPUI migration additionally requires identical semantic outcomes and reviewed native/visual evidence. Real vocal accuracy, hardware timing, OS permission dialogs, installer qualification and screen-reader usability remain separate release gates.
