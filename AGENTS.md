# Repository Guidelines

## Project Structure & Module Organization

Rusty Voice is a planned local-first desktop singing practice application for Windows, macOS, and Linux. The repository currently contains:

- `README..md`: minimal project introduction; note the double dot in the filename.
- `docs/prd/RustyVoice-PRD.md`: product requirements, proposed architecture, acceptance checks, and delivery milestones.

No source tree, tests, assets, or Cargo workspace exists yet. The PRD proposes components named `desktop`, `library`, `audio`, `analysis`, `pitch`, `transport`, `scoring`, and `fixtures`. Use these responsibility boundaries when introducing code; keep scoring independent of UI and audio devices.

## Build, Test, and Development Commands

There are currently no runnable build, test, or development commands. Once a Cargo workspace is introduced, establish and document these standard checks:

- `cargo build --workspace`: compile workspace crates.
- `cargo test --workspace`: run unit, integration, and documentation tests.
- `cargo fmt --all -- --check`: check Rust formatting.
- `cargo clippy --workspace --all-targets -- -D warnings`: reject lint warnings.

Document the actual desktop launch command when its executable target exists.

## Coding Style & Naming Conventions

For new Rust code, use standard rustfmt formatting with four-space indentation. Use `snake_case` for modules and functions, `PascalCase` for types, and `SCREAMING_SNAKE_CASE` for constants. Give timestamps explicit units and sample rates. Keep Markdown concise and preserve requirement IDs such as `AUD-03` when referencing acceptance criteria.

## Testing Guidelines

No test framework configuration or coverage threshold exists yet. Use Rust's built-in tests for deterministic logic, with descriptive names such as `silence_produces_no_pitch`. Place unit tests beside implementation and integration tests in each crate's `tests/` directory.

Cover the PRD's mandatory regressions: pitch conversion, duration-weighted fit, silence, seek/loop resets, and device loss. Use rights-cleared audio fixtures. Treat performance and accuracy gates as proposed targets until measured on documented hardware.

## Commit & Pull Request Guidelines

History contains one commit, `Add initial content to README.md`; no formal convention is established. Use short, imperative commit subjects. PRs should explain the change, reference relevant requirements or issues, and report validation and limitations. Include screenshots for UI changes and hardware details for audio measurements.

## Audio & Privacy Constraints

Keep allocations, blocking locks, file access, logging, and inference outside audio callbacks. Preserve original music files, process audio locally, and retain summary metrics rather than raw microphone recordings by default.
