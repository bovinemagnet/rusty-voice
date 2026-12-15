# Repository Guidelines

## Project Structure & Module Organization

Rusty Voice is a local-first desktop singing practice application in development for Windows, macOS, and Linux. The repository currently contains:

- `README..md`: minimal project introduction; note the double dot in the filename.
- `docs/prd/RustyVoice-PRD.md`: product requirements, proposed architecture, acceptance checks, and delivery milestones.
- `README.md`: workspace overview and launch instructions.
- `crates/`: the `desktop`, `library`, `audio`, `analysis`, `separator`, `pitch`, `transport`, `scoring`, and `fixtures` workspace members.
- `docs/plans/README.md`: implementation gap review, sequenced TDD plans, and GPUI assessment.

Preserve these responsibility boundaries when introducing code; keep scoring independent of UI and audio devices. The desktop currently uses egui/eframe. Existing implementations and synthetic tests do not establish that PRD release gates have been met.

## Build, Test, and Development Commands

Run these standard checks from the workspace root:

- `cargo build --workspace`: compile workspace crates.
- `cargo test --workspace`: run unit, integration, and documentation tests.
- `cargo fmt --all -- --check`: check Rust formatting.
- `cargo clippy --workspace --all-targets -- -D warnings`: reject lint warnings.

Launch with `cargo run -p rusty-voice-desktop --bin rusty-voice`; add `--release` for DSP performance measurements. Use `--locked` in CI. Offline checks may use `--offline` when dependencies are cached.

## Coding Style & Naming Conventions

For new Rust code, use standard rustfmt formatting with four-space indentation. Use `snake_case` for modules and functions, `PascalCase` for types, and `SCREAMING_SNAKE_CASE` for constants. Give timestamps explicit units and sample rates. Keep Markdown concise and preserve requirement IDs such as `AUD-03` when referencing acceptance criteria.

## Testing Guidelines

Use test-driven development for new behavior and bug fixes: write a focused behavioral test, run it and observe the intended failure (red), implement the smallest correct change (green), then refactor with tests passing. For existing code, add characterization tests before changing boundaries and a failing regression test for each defect. Documentation-only changes do not need executable tests.

Use Rust's built-in tests for deterministic logic, with descriptive names such as `silence_produces_no_pitch`. Place unit tests beside implementation and integration tests in each crate's `tests/` directory. Keep cross-crate replay acceptance tests in `crates/fixtures/tests/`. No coverage percentage is mandated; cover observable contracts, boundaries, failure paths, and state transitions rather than mirroring implementation.

Inject clocks, device events, analysis workers, and storage boundaries so component tests run without microphones, windows, network access, or personal files. Use temporary SQLite databases and directories for persistence/restart tests, deterministic executors or explicit events instead of sleeps, and rights-cleared fixtures with provenance. Test real adapters separately; mocks cannot establish audio latency, model accuracy, native accessibility, or installer behavior.

Every implementation plan must name requirement IDs, affected components, dependencies, test seams, red/green/refactor steps, acceptance tests, commands, and remaining hardware or corpus validation. PRs report the initial regression failure and final checks, including skipped or blocked validation. Do not weaken an assertion or fixture to make a regression pass without explaining the corrected contract.

For UI changes, run `cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --locked`. Reuse the toolkit-independent scenarios in `crates/ui-test` for new frontends; actions must traverse rendered controls rather than calling controller methods. Keep native-window and headless results distinct. See `docs/testing/ui-automation.md` for comparison reports and native smoke requirements.

Cover the PRD's mandatory regressions: pitch conversion, duration-weighted fit, silence, seek/loop resets, and device loss. Use rights-cleared audio fixtures. Treat performance and accuracy gates as proposed targets until measured on documented hardware.

## Commit & Pull Request Guidelines

Use short, imperative commit subjects. PRs should explain the change, reference relevant requirements or issues, and report validation and limitations. Include screenshots for UI changes and hardware details for audio measurements.

## Audio & Privacy Constraints

Keep allocations, blocking locks, file access, logging, and inference outside audio callbacks. Preserve original music files, process audio locally, and retain summary metrics rather than raw microphone recordings by default.
