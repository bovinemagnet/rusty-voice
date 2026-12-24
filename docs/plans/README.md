# Rusty Voice implementation plans

First reviewed 15 December 2026 against [PRD v0.1](../prd/RustyVoice-PRD.md) and commit `2ede8f1`. Status updated 17 December 2026 against `main` at `3c0cfe8` and an audit of each plan's slices against the code and tests; the open items of Plans 1–3 were checked again on 23 December 2026 ([Plan 15](15-p0-gap-closure.md)). "Implemented" below means code and automated tests exist, not that a PRD release gate has been measured.

## Findings and sequence

All workspace crates exist, including the leaf `separator` crate and the toolkit-independent `ui-test` crate. Plans 1–4 are largely implemented and tested headlessly. Their remaining code work is listed in each plan's status line. P0 release still needs hardware, corpus, accessibility, installer and usability evidence that tests cannot provide. Do not rebuild components just because their release acceptance is incomplete.

| Order | Plan | Main outcome | Status (17 December 2026) |
| --- | --- | --- | --- |
| 1 | [Component test foundations](01-component-testing.md) | Headless application tests and reproducible CI | Implemented; written fixture procedure open |
| 2 | [Audio timing and session correctness](02-audio-and-sessions.md) | Presentation-clock synchronisation and reliable attempts | Largely implemented; 256-frame route fallback, lock detection, a stricter monitoring test and exact resume after a pause open; hardware evidence open |
| 3 | [Analysis, jobs, and persistence](03-analysis-and-library.md) | Validated analysis path, responsive imports, durable revisions | Largely implemented; settings hash and part of the codec matrix open; corpus evidence open |
| 4 | [Practice UX and release qualification](04-practice-and-release.md) | Complete journeys, accessibility, packaging evidence | Journeys implemented; installers, screen readers, hardware matrix and usability open |
| Optional | [GPUI evaluation](05-gpui-review.md) | Evidence-based UI decision | Opt-in prototype built with outcome parity on macOS; first GPUI CI run (17 December 2026) passed on macOS and Windows, and on Linux built and ran but one egui button test timed out (passed on rerun with two test threads; cause not confirmed); performance and native measurements not run; egui stays default |
| Before UI comparison | [Shared UI automation](06-ui-automation.md) | Reusable egui/GPUI journeys and native smoke coverage | Implemented for both frontends; native Windows/Linux adapters open |
| With 3 | [Standalone vocal separator crate](07-vocal-separator-crate.md) | Leaf `rusty-voice-separator` crate, WAV/FLAC/MP3 front-end, opt-in ONNX backend, separation SDR evaluation | Merged (PR #1); evidence gates blocked on corpus, model and licence |
| P1 | [Speed control and progressive tempo](08-speed-control.md) | Pitch-preserving slow practice, 70% → 100% tempo ladder | Merged (PR #2), headless-tested only; listening and hardware timing checks not run |
| P1 | [Phrase onset scoring](09-onset-scoring.md) | Entry timing after rests, reported separately from pitch | Merged (PR #3), headless and synthetic-replay tested only; defaults await confirmation; real-voice and hardware timing checks not run |
| P1 | [Longitudinal progress](10-progress-trends.md) | Pitch and timing trends per phrase, tempo reached across speeds | Merged (PR #4), headless-tested only; defaults await confirmation; no usability or native-window check |
| P1 | [Octave practice](11-octave-practice.md) | Sing a melody an octave lower or higher; targets, scoring, history and range fit follow, playback does not | Merged (PR #5), headless-tested only; defaults await confirmation; no real-voice or native-window check |
| P1 | [Range warm-ups](12-range-warmups.md) | Scale warm-ups generated from the comfortable range, self-paced by held pitch | Merged (PR #6), headless-tested only; defaults await confirmation; no real-voice or native-window check |
| P1 | [MIDI melody import and export](13-midi-melody.md) | Replace a track's melody from a MIDI file, line it up at the playhead, and save a melody as MIDI | Merged (PR #7), headless-tested only; defaults await confirmation; no third-party MIDI file or native dialogue tried |
| P1 | [Local take recording](14-take-recording.md) | Optionally keep, play back and delete a recording of each scored pass | Merged (PR #8), headless-tested only; defaults await confirmation; no real microphone or output tried. As merged, `Play Take` was silent after a pause; fixed in Plan 15 |
| P0 | [P0 gap closure](15-p0-gap-closure.md) | Missing regression tests for Plans 1–3, and six defects they found | Merged (PR #9), headless-tested only |
| P0 | [Incremental import](16-incremental-import.md) | Tracks appear, open and are analysed while their folder is still being scanned | Merged (PR #10), headless-tested only; no large real folder tried |
| P0 | [Library row updates](17-library-row-updates.md) | A change to one track updates one row instead of reading the whole library | Implemented on `perf/library-list-refresh`, headless-tested only |

M0 feasibility remains open despite broad feature coverage. M1 needs measured timing on reference hardware; M2 needs held-out mixed-song validation; M3 needs usability, hardware, accessibility, and installer evidence. On 17 December 2026 the maintainer chose to start P1 with speed control (Plan 8) while those P0 gates remain unmeasured, then onset scoring (Plan 9), then longitudinal progress (Plan 10) and octave practice (Plan 11), both chosen 18 December 2026, then range-based warm-ups (Plan 12), also chosen 18 December 2026, then MIDI melody import and export (Plan 13), and local take recording (Plan 14), both from 23 December 2026. That completes the PRD's P1 list. Plans 15 and 16 return to the P0 work that needs no hardware or corpus.

## Requirement coverage and gaps

“Present” below means code was found, not release acceptance proven. File links identify the implementation to extend; function names in each plan locate the relevant paths.

| PRD scope | Present implementation | Remaining work / evidence | Plan |
| --- | --- | --- | --- |
| LIB-01/02 | [scanner and relinking](../../crates/library/src/scanner.rs), Symphonia decoding, SQLite catalogue, background import and decode | `refresh_library` still reads every melody on the UI thread at start-up, on a rescan and on profile or range changes; codec matrix covers about half the combinations | 3, 16, 17 |
| LIB-03 | [queue](../../crates/analysis/src/queue.rs), persisted jobs, bounded worker, one analysis slot, list rows that follow each job | Covered headlessly | 3, 17 |
| LIB-04, FIT-01 | Filters, range summaries, fit and key rankings, extreme-note navigation | Large-library responsiveness not measured | 3, 4 |
| ANA-01/02 | [spectral center separator](../../crates/separator/src/spectral.rs), opt-in ONNX backend, harmonic/Viterbi estimator and quality states | No held-out human vocal corpus or measured full-mix acceptance; centred instruments remain an evaluation risk | 3, 7 |
| ANA-03/04 | Raw contours, segmentation, editor, revision storage, durable pending reanalysis, transactional publication | Settings hash in derived-data keys | 3 |
| PRO-01/02 | Manual profiles, observed range, guided exercise with confirmation gating | Covered headlessly; native microphone permission flow untested | 4 |
| AUD-01/02/04 | CPAL routes, pure stream negotiation, capture lifecycle, monitoring defaults, loss events | Native permission and hot-plug tests; 256-frame fallback in route signatures | 2, 4 |
| AUD-03, PRA-01 | [timing model](../../crates/transport/src/clock.rs), callback timestamps, generation-tagged frames, seek and loop flushing | Lock detection in callbacks; `Play` after a pause may skip queued audio; measured timing on hardware | 2 |
| PRA-02/03/04 | Stem controls, pitch shifter, count-in, tones, saved loops, resampled monitoring | Real audio alignment and listening quality; stricter monitoring test | 2, 4 |
| SCO-01 | Deterministic eligibility, accuracy, coverage, coaching, discontinuity pausing | Covered headlessly; real device loss untested | 2 |
| HIS-01 | [attempt persistence](../../crates/library/src/db.rs) with settings snapshot, like-for-like comparison, reopen and delete | Covered headlessly | 2, 4 |
| Sections 3, 8–10 | Custom piano roll, reduced motion, contrast, accessible note list, cache/privacy controls, packaging templates, staged smoke check | Focus-preservation and large-label tests; built, signed installers; hardware, corpus, screen-reader and usability reports | 3, 4 |

## Validation record

24 December 2026, macOS arm64, Rust/Cargo 1.100.1, on `perf/library-list-refresh` (Plan 17): `cargo test --workspace --locked` passed **406 tests**, no failures, 1 ignored. `ui_journeys` and `ui_buttons` together passed 18 with `--features ui-test` and 37 with `--features "gpui,ui-test"`; `ui_compare compare` reported matching outcomes for all shared scenarios; fmt and clippy (default and `gpui,ui-test` features) were clean. These are headless runs with simulated audio, not native-window, microphone or hardware checks. CI has not run on this branch.

24 December 2026, macOS arm64, Rust/Cargo 1.100.1, on `feature/incremental-import` (Plan 16): `cargo test --workspace --locked` passed **400 tests**, no failures, 1 ignored. `ui_journeys` and `ui_buttons` together passed 18 with `--features ui-test` and 37 with `--features "gpui,ui-test"`; `ui_compare compare` reported matching outcomes for all shared scenarios; fmt and clippy (default and `gpui,ui-test` features) were clean. These are headless runs with simulated audio, not native-window, microphone or hardware checks. CI on PR #10 passed on Linux, macOS and Windows before its merge at `5fa0189`.

23 December 2026, macOS arm64, Rust/Cargo 1.100.1, on `feature/p0-gap-closure` (Plan 15): `cargo test --workspace --locked` passed **387 tests**, no failures, 1 ignored. `ui_journeys` and `ui_buttons` together passed 18 with `--features ui-test` and 37 with `--features "gpui,ui-test"`; `ui_compare compare` reported matching outcomes for all shared scenarios; fmt and clippy (default and `gpui,ui-test` features) were clean. These are headless runs with simulated audio, not native-window, microphone or hardware checks. CI has not run on this branch. CI on PR #8 passed on Linux, macOS and Windows before its merge at `63b4726`.

23 December 2026, macOS arm64, Rust/Cargo 1.100.1, on `feature/p1-take-recording` (Plan 14 on top of `fix/analysis-test-speed`): `cargo test --workspace --locked` passed **367 tests**, no failures, 1 ignored. `ui_journeys` passed 12 with `--features ui-test` and 25 with `--features "gpui,ui-test"`; `ui_buttons` passed 6 and 12; `ui_compare compare` reported matching outcomes for all eleven shared scenarios; fmt and clippy (default and `gpui,ui-test` features) were clean. These are headless runs with simulated audio, not native-window, microphone or hardware checks. CI has not run on this branch.

23 December 2026, macOS arm64, on `fix/analysis-test-speed`: the `ui_buttons` load sensitivity described below had two causes. Saving separated stems made one system call per sample (13.3 s for a one-minute song in a release build, 0.04 s once buffered, with an identical file), and development builds ran the analysis, pitch and separator crates unoptimised (6 s of full mix took 8.4 s, now under 1 s). At background priority (`taskpolicy -b`) the egui suite failed 3 of 6 tests in 110 s before, and passed three runs in a row in about 24 s each after. The driver's 30 s wait is still wall-clock time, so a timeout is now unlikely rather than impossible. The Linux CI timeout has not been reproduced here, so that job keeps `--test-threads=2`.

23 December 2026, macOS arm64, Rust/Cargo 1.100.1, on `feature/p1-midi-melody` (Plan 13 on top of Plans 8–12): `cargo test --workspace --locked` passed **320 tests**, no failures, 1 ignored. `ui_journeys` passed 11 with `--features ui-test` and 23 with `--features "gpui,ui-test"`; `ui_buttons` passed 6 and 12; `ui_compare compare` reported matching outcomes for all ten shared scenarios; fmt and clippy were clean. One earlier run of `ui_buttons` with `--features ui-test` failed `egui_library_all_buttons` in the driver's 30 s wait for analysis, the load sensitivity described below; the test passed alone and in the next full run. These are headless runs, not native-window or hardware checks. CI on PR #6 passed on Linux, macOS and Windows before its merge at `7175259`.

18 December 2026, macOS arm64, Rust/Cargo 1.100.1, on `feature/p1-range-warmups` (Plan 12 Tasks 1–4, on top of Plans 8–11): `cargo test --workspace --locked` passed **291 tests**, no failures, 1 ignored. The `ui-test` and `gpui` suites are not part of that run: `ui_journeys` passed 10 with `--features ui-test` and 21 with `--features "gpui,ui-test"`, `ui_buttons` passed 6 with `--features ui-test` and 12 with `--features "gpui,ui-test"`, and `ui_compare compare` reported matching outcomes for all nine shared scenarios. These are headless runs, not native-window or hardware checks. CI on PR #5 passed on Linux, macOS and Windows before its merge at `7ee7151`.

23 December 2026, macOS arm64, same branch, re-run before integration: the same pass counts, clean fmt and clippy (default and `gpui,ui-test` features), and matching `ui_compare` outcomes. One run of `ui_buttons` on a heavily loaded machine failed 3 of 6 egui tests, each timing out in the driver's fixed 30 s wait while debug-build analysis was still running; the next run passed. Running the suite at macOS background priority (`taskpolicy -b`) reproduces the same three failures on both `main` and this branch, so it is an existing load sensitivity, not a Plan 12 regression. The wait is unchanged.

15 December 2026 baseline, for comparison: 40 tests; desktop and library had no crate-local tests.

These are automated runs, not hardware timing, microphone permission, native GUI, real-vocal accuracy or installer certification.

All plans use [repository TDD guidance](../../AGENTS.md): demonstrate an expected failure, implement, then refactor. Each completed slice runs its targeted tests followed by workspace test, build, formatting, and clippy checks. Record actual commands and results; never convert an unmeasured release gate into a passing claim.
