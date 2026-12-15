# Rusty Voice implementation plans

Reviewed 15 December 2026 against [PRD v0.1](../prd/RustyVoice-PRD.md) and the implementation now recorded in commit `2ede8f1` (`Add initial Rusty Voice workspace, crates, and PRD`). These are proposed work packages, not completed implementations.

## Findings and sequence

All eight proposed crates exist, with roughly 13,000 lines of Rust. The remaining work is primarily correctness, integration, test coverage, and measured release qualification. Do not rebuild components just because their release acceptance is incomplete.

| Order | Plan | Main outcome | Dependencies |
| --- | --- | --- | --- |
| 1 | [Component test foundations](01-component-testing.md) | Headless application tests and reproducible CI | None |
| 2 | [Audio timing and session correctness](02-audio-and-sessions.md) | Presentation-clock synchronization and reliable attempts | Test seams from 1 |
| 3 | [Analysis, jobs, and persistence](03-analysis-and-library.md) | Validated analysis path, responsive imports, durable revisions | Test seams from 1; corpus work can start immediately |
| 4 | [Practice UX and release qualification](04-practice-and-release.md) | Complete journeys, accessibility, packaging evidence | 2 and 3 for release sign-off |
| Optional | [GPUI evaluation](05-gpui-review.md) | Evidence-based UI decision | Shared controller from 1; does not block correctness fixes |
| Before UI comparison | [Shared UI automation](06-ui-automation.md) | Reusable egui/GPUI journeys and native smoke coverage | Controller/ports from 1; acceptance gate for 5 |
| With 3 | [Standalone vocal separator crate](07-vocal-separator-crate.md) | Leaf `rusty-voice-separator` crate, WAV/FLAC/MP3 front-end, opt-in ONNX backend, separation SDR evaluation | None; feeds Plan 3 slice 1 backend selection |

M0 feasibility remains open despite broad feature coverage. M1 needs real timing integration; M2 needs held-out mixed-song validation; M3 needs usability, hardware, accessibility, and installer evidence. P1 speed control, recordings, MIDI, onset scoring, and progress trends remain deferred until P0 gates pass.

## Requirement coverage and gaps

“Present” below means code was found, not release acceptance proven. File links identify the implementation to extend; function names in each plan locate the relevant paths.

| PRD scope | Present implementation | Remaining work / evidence | Plan |
| --- | --- | --- | --- |
| LIB-01/02 | [scanner and relinking](../../crates/library/src/scanner.rs), Symphonia decoding, SQLite catalogue | UI performs imports and playback decoding synchronously; walker errors are flattened away; full codec matrix unverified | 3 |
| LIB-03 | [queue](../../crates/analysis/src/queue.rs), persisted jobs, worker | Single worker versus two claimed jobs; unbounded channels; cancellation checked around whole analysis; restart/failure/deletion races need tests | 3 |
| LIB-04, FIT-01 | Filters, range summaries, fit and key rankings, extreme-note navigation | Large-library responsiveness and UI withholding/refresh contracts need integration tests | 1, 3, 4 |
| ANA-01/02 | [spectral center separator](../../crates/analysis/src/separator.rs), harmonic/Viterbi estimator and quality states | No held-out human vocal corpus or measured full-mix acceptance; centered instruments remain an important evaluation risk | 3 |
| ANA-03/04 | Raw contours, segmentation, editor, revision storage | Reanalysis review loses new result metadata; transactional publication and restartable review missing | 3 |
| PRO-01/02 | Manual profiles, observed range, guided exercise and confirmation UI | Headless lifecycle tests; verify reference tones cannot confirm the singer's boundary | 1, 4 |
| AUD-01/02/04 | CPAL routes, capture lifecycle, monitoring defaults, loss events | Native permission/hot-plug tests; explicit stream negotiation; hardware-independent adapter tests | 2, 4 |
| AUD-03, PRA-01 | [timing model](../../crates/transport/src/clock.rs), calibration, generation IDs | Callbacks ignore timestamps; worker render position drives timing; raw sample queues lack generation metadata and seek flushing | 2 |
| PRA-02/03/04 | Stem controls, pitch shifter, count-in, tones, saved loops | Real audio alignment/quality, mixed-rate monitoring, score exclusion and end-to-end replay coverage | 2, 4 |
| SCO-01 | Deterministic eligibility, accuracy, coverage, coaching | Desktop pass lifecycle, discontinuity handling, and silence versus unavailable input need tests | 2 |
| HIS-01 | [attempt persistence](../../crates/library/src/db.rs), history panel | Full preset/calibration snapshot; comparison currently filters only shift/difficulty; reopen/delete individual attempts | 2, 4 |
| Sections 3, 8–10 | Custom piano roll, reduced motion, contrast toggle, cache/privacy controls, synthetic fixtures | Semantic keyboard access, scalable labels, responsive I/O, migrations, release CI/installers, hardware/corpus/usability reports | 1, 3, 4 |

## Baseline validation

`cargo test --workspace --locked --offline` passed: **40 tests**, no failures, on macOS 27.2.1 arm64, Rust/Cargo 1.100.1. Breakdown: analysis 6, audio 3, pitch 4, scoring 15, transport 9, cross-crate fixtures 3. Desktop and library have zero crate-local tests; library behavior is partially covered by fixture integration tests. Documentation tests contain no tests.

This was a local automated baseline, not a hardware timing, microphone permission, GUI, real-vocal accuracy, or cross-platform certification run. Build/fmt/clippy and release measurements are prescribed below but were not all run for this documentation change.

All plans use [repository TDD guidance](../../AGENTS.md): demonstrate an expected failure, implement, then refactor. Each completed slice runs its targeted tests followed by workspace test, build, formatting, and clippy checks. Record actual commands and results; never convert an unmeasured release gate into a passing claim.
