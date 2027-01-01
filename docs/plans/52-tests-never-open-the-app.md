# Plan 52 — No test opens the real app

Status (1 January 2027): implemented on `fix/test-opens-the-real-app`. Requirements: none of the PRD's directly; the rule in `AGENTS.md` that tests run without windows or personal files. Depends on Plan 5.

**Goal:** no test can open the app on the real library, whatever was built before it.

**Before this plan:** `gpui_flag_without_gpui_feature_fails_fast_with_clear_message` started `target/debug/rusty-voice --gpui`, and expected a build without GPUI to refuse. If a build with the `gpui` feature had replaced that program while the tests ran, the app opened instead, on the real library, and the test waited for ever. This happened during [Plan 51](51-score-a-song-to-its-end.md). The library was upgraded from schema 2 to 3, and nothing in it was lost.

## Behaviour

1. A build without GPUI refuses `--gpui` while it reads its arguments, before anything starts. It still prints why, and ends with exit code 2.
2. It now also refuses `--gpui` together with `--smoke-check-offline`, where it ignored `--gpui` before. `--gpui --help` still prints the help.
3. In a build with `ui-test` but without GPUI, `--gpui --ui-test-data-dir` gets the same message, which names both features. Without `ui-test`, that feature is still asked for first.

## Components

- `crates/desktop/src/cli.rs`: `parse_cli_args` is told whether the build has GPUI, as it already was for `ui-test`.
- `crates/desktop/src/main.rs`: passes this on. Its two later refusals could no longer be reached, and are gone.

## Slices

- [x] **Reproduce**, with a throwaway home folder and target folder, and a limit of 15 s: the app opened, hung, and made a library.
- [x] **Refuse in the parser.** Red: `--gpui` was accepted without GPUI.
- [x] **Test the real program safely.** Red: `--gpui --smoke-check-offline <temporary folder>` was not refused.
- [x] **Repeat the reproduction:** the test fails within 2 s, says why, opens nothing and makes no library.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: the argument parser, and the compiled program, run only with arguments that end it.


- `cli.rs`: `refuses_gpui_in_a_build_without_it`, without starting a program.
- `cli_dispatch.rs`: the test above now adds `--smoke-check-offline` and a temporary folder. These arguments end the program in every build, so it cannot open the app. It also looks for the refusal itself, as the hint `--features gpui` is in the help text too.

The other tests that start the program end it in every build too: `--help`, `--egui --gpui`, and `--smoke-check-offline` with a temporary folder (`plan4_journeys.rs`).

The code was then broken on purpose in 2 ways: `main` always claiming to have GPUI, and a parser that does not refuse. Both are caught.

## Known limitations

- If a build with other features replaces the program while the tests run, this test still fails, though at once and harmlessly. Give such builds their own `CARGO_TARGET_DIR`.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- None on hardware. No screenshot was taken, as no control changed.
