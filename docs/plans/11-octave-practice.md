# Plan 11 — P1 octave practice

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status (18 December 2026): merged to `main` (PR #5, merge commit `7ee7151`). Tasks 1–5 implemented (octave helpers and readouts in `scoring`; octave in attempt snapshots and comparisons in `library`; `octave_shift`, `target_shift` and `practice_range_fit` in the controller; egui and GPUI controls; the shared `Timeline` journey). Verified by headless and fake-backend tests only: no real-voice, listening or native-window check has been run (see the last section). Requirements: PRD section 10 P1 line ("octave practice"), section 5 ("Never wrap notes into a different octave silently") and section 6 ("Keep octave mistakes visible. A steady octave above the target is +1,200 cents"). The PRD gives P1 no requirement IDs, so this plan cites the P0 contracts that octave practice must not break: SCO-01 (scoring against the active shifted target), PRA-03 (key shift), HIS-01 (like-for-like comparison) and PRO-01/PRO-02 (comfortable range). Depends on Plans 8–10 (speed and onset timing in attempt summaries; phrase progress). The maintainer chose octave practice as the next P1 slice on 18 December 2026 and asked for implementation with design decisions taken through review rather than discussion.

**Goal:** Let a singer deliberately practise a melody one octave below or above where it is written (for example, a baritone singing a soprano line), with targets, note names, scoring and range fit following that choice, while playback stays in the chosen key.

**Architecture:** The controller keeps an `octave_shift` of −1, 0 or +1 beside the key shift. A single `target_shift = key + 12 × octave` is used wherever the singer's target is meant; the key shift alone is still sent to the audio engine and used for anything about the playback audio. Attempt history records the octave in its settings snapshot, and comparisons never mix octaves.

**Tech Stack:** Rust 1.100.1 (edition 2024); no new dependencies.

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md) sections 5, 6 and 10.

## Decisions (agent defaults taken with review, awaiting maintainer confirmation)

1. **Targets move; audio does not.** The octave changes what the singer is asked to sing, never what is played. `AudioCommand::SetSemitoneShift`, the `Key:` readout, playback-leakage detection (which compares the microphone with the playback) and preset key fields use the key shift only. Scoring, onset target names, piano-roll targets, the song overview, the accessible note list, reference tones, the vertical auto-fit and the practice-screen range fit use `target_shift`.
2. **The raw guide contour** is drawn over the target bars, so it moves with them. The singer's live trace never moves.
3. **Range:** −1, 0 or +1 octave (`MIN_OCTAVE_SHIFT`, `MAX_OCTAVE_SHIFT`). Octave errors stay visible: at +1 octave, singing as written reads −1,200 cents. Nothing folds octaves.
4. **History:** `AttemptSettingsSnapshot.octave_shift` with `#[serde(default)]`, so attempts saved earlier load at octave 0 and there is no schema change. `AttemptRecord.semitone_shift` stays the key, because `reopen_attempt` sends it to the engine. Attempts at different octaves are neither comparable (`is_comparable_to`, `matches_context`) nor in the same phrase context (`matches_phrase_context`), so Plan 10 trends and the tempo line never mix octaves. Reopening an attempt restores its octave.
5. **Changing octave mid-pass** discards the samples captured so far in that pass, so a saved pass never mixes octaves, and moves the piano-roll view by the same 12 semitones so a target sung mid-note stays in view. A playing loop restarts at the new octave; without a loop, playback carries on from where it is (restarting would seek back to 0:00), and the rest of that pass is scored at the new octave. This matches Plan 8, where a ladder step restarts only a loop.
6. **Presets** do not store the octave (that would need a table migration); applying a preset leaves the octave unchanged. Opening another track also keeps it, since the octave describes the singer's voice rather than the song. It is not saved across restarts and it is not tied to a profile, so switching singer keeps the octave too; storing it per profile is the obvious next step if wanted.
7. **Range fit at the chosen octave:** with a comfortable range saved and at least one scoreable target, the practice screen shows `Range fit: 85% of target time in your comfortable range`, evaluated at `target_shift`. With no scoreable target (for example, an unreviewed uncertain melody) the line is hidden rather than reading 0%. The library's −6…+6 key suggestion is unchanged, and no octave is ever applied automatically.
8. **Controls and copy:** buttons `Octave Down` and `Octave Up` (each disabled at its limit) and a readout `Sing: as written`, `Sing: 1 octave lower` or `Sing: 1 octave higher`. The empty attempt-history message names the octave when it is not as written (`… +0 st, 1 octave lower, and Standard.`), so history filtered by octave does not look lost.

## Global Constraints

- `scoring` stays pure; the octave helpers and readouts live there and both frontends call them.
- Audio-callback rules are unaffected: the octave never reaches the engine.
- British spelling. Unique accessible names: the key reset button is already named `0`.
- Never describe headless or fake-backend results as native or hardware validation.

## Review Focus

1. **Octave errors stay visible:** at octave +1, the written pitch scores as a miss at −1,200 cents. Scoring test.
2. **Legacy attempts** without the field load at octave 0 and stay comparable with octave-0 attempts. Library test.
3. **A mixed-octave pass is never saved.** Controller test.
4. **Playback is untouched:** changing octave sends no `SetSemitoneShift`. Controller test.
5. **The piano roll keeps targets in view** at ±1 octave (vertical auto-fit uses `target_shift`). Geometry test.

---

### Task 1: Octave helpers and readouts in `scoring`

**Files:** Create `crates/scoring/src/octave.rs`; modify `crates/scoring/src/lib.rs`.

**Interfaces (produces):** `pub const MIN_OCTAVE_SHIFT: i8 = -1; pub const MAX_OCTAVE_SHIFT: i8 = 1;` `pub fn target_shift(key_shift: i8, octave_shift: i8) -> i8`; `pub fn octave_readout(octave_shift: i8) -> String`; `pub fn range_fit_readout(fit: &ShiftEvaluation) -> String`.

- [x] Red: `target_shift_adds_twelve_per_octave` (`target_shift(2, -1) == -10`, `target_shift(-6, 1) == 6`); `octave_readout_wording` (Decision 8); `range_fit_readout_wording` (`fit_ratio` 0.854 → `Range fit: 85% of target time in your comfortable range`); `singing_as_written_at_octave_up_is_an_octave_flat` (`score_phrase` with `semitone_shift = target_shift(0, 1)` and A3 sung against an A3 note: no hit time and median bias −1,200 cents).
- [x] Green, then commit "Add octave practice helpers to the scoring crate (Plan 11 Task 1)".

### Task 2: Octave in attempt history

**Files:** `crates/library/src/db.rs`; test `crates/library/tests/db_contracts.rs`.

- [x] Red: `legacy_attempt_without_octave_loads_as_written` (remove the `octave_shift` key from the stored snapshot through `rusqlite`; loads as 0); `attempts_at_different_octaves_are_not_comparable` (`is_comparable_to`, `matches_context` and `matches_phrase_context` all separate octave 0 from −1).
- [x] Green: add `octave_shift: i8` to `AttemptSettingsSnapshot` (`#[serde(default)]`) and an `octave_shift` parameter to `matches_context` and `matches_phrase_context`. Commit "Record the practised octave in attempt history (Plan 11 Task 2)".

### Task 3: Controller

**Files:** `crates/desktop/src/controller.rs`; test `crates/desktop/tests/controller_contracts.rs`.

**Interfaces (produces):** `pub octave_shift: i8`; `pub fn set_octave_shift(&mut self, octave: i8)` (clamped); `pub fn target_shift(&self) -> i8`; `pub fn practice_range_fit(&self) -> Option<ShiftEvaluation>`.

- [x] Red:
  - `octave_down_scores_a_sung_octave_below` (A2 sung at octave −1 scores ≥ 90 and the attempt's snapshot records −1).
  - `changing_octave_sends_nothing_to_the_engine`.
  - `changing_octave_mid_pass_discards_the_mixed_pass` (frames at octave 0, octave change during playback with no loop, then Pause: no attempt saved, and no `RestartPhrase`, which would seek to 0:00); `changing_octave_in_a_playing_loop_restarts_the_phrase`.
  - `interrupted_pass_keeps_the_octave_it_was_sung_at` (a dropout saves the pass at once, as an incomplete attempt at the old octave; a later octave change adds nothing).
  - `reopening_attempt_restores_its_octave`; `applying_a_preset_keeps_the_octave`.
  - `progress_does_not_mix_octaves` (four passes at octave 0, then octave −1: `phrase_progress().pitch == NotEnough { have: 0 }` and no tempo reached).
  - `practice_range_fit_follows_the_octave` (an A2–C4 range: A3 note fits at octave 0 and at −1, not at +1).
- [x] Green, then commit "Practise at a chosen octave in the controller (Plan 11 Task 3)".

### Task 4: Both frontends and journey

**Files:** `views_practice.rs`, `gpui_app/views.rs`, `piano_roll.rs` (unit test only), `crates/ui-test/src/lib.rs` (`Timeline` journey).

- [x] Red: the `Timeline` journey clicks `Octave Down`, waits for `Sing: 1 octave lower` and for the note list entry `Note #1 A2`, then changes key with ArrowUp and waits for `Note #1 A#2`; saving the loop still keeps its boundaries. A piano-roll unit test checks that `update_vertical_scale_for_rest` brings an octave-lowered target into view.
- [x] Green on egui and GPUI; `ui_compare compare` matches. Commit "Show octave practice in both frontends (Plan 11 Task 4)".

### Task 5: Documentation and validation record

- [x] Update this status, `docs/plans/README.md` (P1 row, unplanned list, validation record). Commit "Record Plan 11 validation".

Red steps seen: all five octave tests in `scoring` failed against stubs; the library tests failed to compile before `octave_shift` existed; with stub controller methods, five of the seven controller tests failed. `applying_a_preset_keeps_the_octave` and `progress_does_not_mix_octaves` passed against the stubs, because Task 2 had already threaded the octave into comparisons and presets never touch it; they stay as characterisation tests. Removing the sample discard from `set_octave_shift` makes `changing_octave_mid_pass_discards_the_mixed_pass` fail. The extended `Timeline` journey failed on egui and then on GPUI (no `Octave Down` control) before each view change. The vertical-reframe test passed on first run and pins the existing geometry at a −12 target shift.

Second review: `set_octave_shift` no longer clears pass faults, because every fault (device loss, stream discontinuity) finalises its pass at once and a new generation clears them, so that line could not change any outcome; `interrupted_pass_keeps_the_octave_it_was_sung_at` pins the behaviour and passed on first run.

Review follow-ups (after Task 5): `changing_octave_mid_pass_discards_the_mixed_pass` now asserts no restart without a loop, and with `octave_change_moves_the_piano_roll_with_the_targets` and `range_fit_is_hidden_when_no_target_is_scoreable` it failed before the fix. `changing_octave_in_a_playing_loop_restarts_the_phrase` and `opening_a_track_keeps_the_octave` passed on first run and pin existing behaviour. The new `octave_context_suffix` test failed against a stub. The `Timeline` journey now also clicks `Octave Up` (`Note #1 A4`) and waits for the octave in the empty-history message; replacing the suffix with an empty string in the egui view makes it fail.

## Commands

As Plan 10: workspace tests, fmt, clippy (default and `gpui,ui-test`), `ui_journeys` and `ui_buttons` with `ui-test` and `gpui,ui-test`, and `ui_compare`.

## Remaining validation

- Whether singers find a fixed ±1 octave enough (for example, children or very wide ranges) needs usability sessions.
- Pitch-tracker accuracy for a low male voice singing a line written for a high voice has not been measured on real vocals.
- No native-window screenshot or screen-reader check of the new controls.
- No UI journey renders the `Range fit:` line (the `Timeline` journey has no saved range); its copy and visibility are covered by `scoring` and controller tests only.
