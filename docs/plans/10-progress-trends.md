# Plan 10 — P1 longitudinal progress

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status (18 December 2026): merged to `main` (PR #4, merge commit `afe4141`). Tasks 1–4 implemented (pure trends and readouts in `scoring`; phrase-context matching in `library`; `phrase_progress` in the controller; egui and GPUI history panels; a shared `ProgressTrend` journey). Verified by headless and fake-backend tests only: no usability, real-voice or native-window check has been run (see the last section). Requirements: PRD section 10 P1 line ("longitudinal progress") and section 6 ("Require repeated evidence for a trend", "Keep timing feedback separate from pitch"). The PRD gives P1 no requirement IDs, so this plan cites the P0 contract that progress must not break: HIS-01 (local summaries, deletion controls, like-for-like comparison). Depends on Plan 8 (playback speed in attempt settings; tempo ladder) and Plan 9 (timing in pass summaries). The maintainer chose progress trends as the next P1 slice on 18 December 2026.

**Goal:** Show a singer, for the phrase they are practising, whether their pitch and entry timing are improving across saved attempts, and how far up the tempo ladder they have got.

**Architecture:** Progress is derived on demand from the attempt history that HIS-01 already stores. Nothing new is persisted and the schema does not change. Pure functions in `scoring` take attempt summaries in chronological order and return trends; the controller selects the attempts and both frontends render one shared readout per line.

**Tech Stack:** Rust 1.100.1 (edition 2024); no new dependencies.

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md) sections 6 and 10.

## Decisions (agent defaults, awaiting maintainer confirmation)

1. **Scope is the phrase being practised.** Trends use the like-for-like group that HIS-01 already defines (`comparable_attempts`: profile, track, melody revision, phrase window, key shift, difficulty, tolerance and speed). Scores are never blended across speeds, keys, difficulties or revisions. A cross-song or calendar dashboard is out of scope.
2. **Eligible attempts:** a pitch point is a saved attempt whose summary is neither `incomplete` nor `unscored` and has an `overall_score`, which is the same rule the tempo ladder uses (`!incomplete`). A pass ended with Pause is saved as completed and scored over the whole phrase, so a partly sung pass counts as a low score, as it already does in the attempt history (pinned by `paused_partial_pass_counts_as_a_low_scoring_attempt`).
3. **Repeated evidence:** a trend needs `MIN_TREND_ATTEMPTS = 4` eligible attempts. It compares the median of the earliest half with the median of the latest half (each half `n / 2` attempts, capped at `TREND_WINDOW = 5`). The earlier half stays anchored at the first attempts ever saved for the phrase: a singer who went from 60 to 95 and has since slipped to 85 still reads as improving. With fewer attempts the readout says how many are needed and never gives a direction.
4. **Noise band:** a pitch change smaller than `PITCH_STEADY_BAND_POINTS = 5.0` overall points reads as steady; a rise of 5.0 or more is improving and a fall of 5.0 or more is declining.
5. **Timing has its own trend,** never folded into the pitch trend. Timing points are completed attempts whose timing was calibrated (not `provisional`) and observed at least one entry (`judged + missed > 0`). It uses `timing_accuracy` in percentage points with `TIMING_STEADY_BAND_POINTS = 10.0` and the same minimum and windows. Attempts saved before Plan 9 have no timing and are skipped. A loop that starts on its first note never has a judged entry (Plan 9: no scorable samples during count-in), and an uncalibrated singer never has calibrated timing; in both cases the line stays at "needs 4 … (0 so far)".
6. **Calibration and pitch:** the pitch trend mixes calibrated and uncalibrated attempts, as HIS-01 comparison already does (`is_comparable_to` ignores calibration). Only timing is limited to calibrated attempts, because uncalibrated timing is provisional (Plan 9 decision 7).
7. **Tempo reached:** because each ladder step changes the comparable group, speed gets its own line. It reports the fastest speed at which a completed pass reached the ladder's `advance_min_score` (80), over attempts that match the phrase context at any speed. With no such pass it says so. Unlike the ladder, which steps only at the end of a loop or track, it also counts a pass ended with Pause if that pass scored 80 or more over the whole phrase.
8. **Ordering by attempt, not date:** trends count attempts and show no dates, so no date parsing is added. `list_attempts` returns newest first; the controller reverses it to chronological order.
9. **Copy** (each line starts with a unique accessible prefix):
   - `Pitch trend: improving, overall 62 → 78 across 6 attempts` (steady and declining likewise; figures are the two half-medians, rounded).
   - `Pitch trend: needs 4 comparable attempts (2 so far)`.
   - `Timing trend: steady, 75% → 75% on time across 4 calibrated attempts`.
   - `Timing trend: needs 4 calibrated attempts with phrase entries (1 so far)`.
   - `Tempo reached: 90% (a pass of 80/100 or better)` or `Tempo reached: no pass of 80/100 or better yet`.

## Global Constraints

- `scoring` stays pure and device-free; it does not depend on `library`.
- Derived only: no schema change, no new stored fields, no new dependencies.
- British spelling in all copy. Accessible labels are unique; the three prefixes must not contain `Timing:` or `Overall:`, which earlier journeys wait for.
- Never describe headless or fake-backend results as native or hardware validation.

## Review Focus

1. **The ladder empties the comparable group.** After a step-up the pitch trend restarts at "needs 4"; the tempo line must still show progress. Covered by a controller test with passes at two speeds.
2. **Deleting an attempt** changes the trend immediately (HIS-01 deletion controls). Covered by a controller test.
3. **Interrupted or unscored passes** never count towards a trend or the tempo line. Covered by scoring tests.
4. **Uncalibrated timing** never enters the timing trend. Covered by a scoring test; `calibrated_entry_timing_gives_a_timing_trend` covers a calibrated trend through the controller.
5. **A real trend in the UI**, not only the empty state: a shared journey sings four passes through rendered controls and waits for a pitch trend with a direction.

---

### Task 1: Pure progress trends and readouts in `scoring`

**Files:**
- Create: `crates/scoring/src/progress.rs`
- Modify: `crates/scoring/src/lib.rs` (module and re-exports)

**Interfaces:**
- Consumes: `PhraseScoreSummary` (`overall_score`, `incomplete`, `unscored`, `timing`), `OnsetSummary` (`timing_accuracy`, `judged`, `missed`, `provisional`), `TempoLadder::advance_min_score`.
- Produces:
  - `pub const MIN_TREND_ATTEMPTS: usize = 4; pub const TREND_WINDOW: usize = 5; pub const PITCH_STEADY_BAND_POINTS: f64 = 5.0; pub const TIMING_STEADY_BAND_POINTS: f64 = 10.0;`
  - `pub enum TrendDirection { Improving, Steady, Declining }`
  - `pub struct Trend { pub direction: TrendDirection, pub earlier: f64, pub recent: f64, pub attempts: usize }`
  - `pub enum TrendStatus { NotEnough { have: usize }, Trend(Trend) }`
  - `pub fn pitch_trend(chronological: &[&PhraseScoreSummary]) -> TrendStatus`
  - `pub fn timing_trend(chronological: &[&PhraseScoreSummary]) -> TrendStatus` (values in percentage points)
  - `pub fn fastest_passing_speed(attempts: &[(f64, &PhraseScoreSummary)], ladder: &TempoLadder) -> Option<f64>`
  - `pub fn pitch_trend_readout(&TrendStatus) -> String`, `pub fn timing_trend_readout(&TrendStatus) -> String`, `pub fn tempo_reached_readout(Option<f64>, &TempoLadder) -> String`

- [x] **Step 1: Write the failing tests** in `progress.rs`:
  - `three_attempts_are_not_enough_for_a_trend` → `NotEnough { have: 3 }`.
  - `rising_scores_read_as_improving` (60, 62, 75, 80 → earlier 61, recent 77.5, `Improving`).
  - `change_inside_noise_band_reads_as_steady` (70, 72, 74, 73 → `Steady`).
  - `falling_scores_read_as_declining`.
  - `windows_cap_at_five_attempts` (12 points: earlier uses points 0–4, recent uses 7–11).
  - `incomplete_unscored_and_missing_scores_are_skipped` (they neither count towards `have` nor move the medians).
  - `uncalibrated_timing_is_left_out_of_timing_trend`, `attempts_without_timing_or_entries_are_left_out`.
  - `timing_trend_uses_percentage_points` (accuracy 0.5 → 50.0).
  - `fastest_passing_speed_ignores_low_and_incomplete_passes` (0.7 @ 85, 0.8 @ 70, 0.9 @ 95 incomplete → `Some(0.7)`).
  - Readout tests asserting the exact copy in Decision 9.
- [x] **Step 2:** `cargo test -p rusty-voice-scoring progress` → fails (stubs return `NotEnough { have: 0 }` / `None` / empty strings).
- [x] **Step 3:** Implement. Medians reuse the median approach in `onset.rs` (sort a copy). Speeds format as whole percentages.
- [x] **Step 4:** `cargo test -p rusty-voice-scoring` passes; `cargo clippy -p rusty-voice-scoring --all-targets -- -D warnings` clean.
- [x] **Step 5:** Commit "Add phrase progress trends to the scoring crate (Plan 10 Task 1)".

### Task 2: Select attempts in the controller

**Files:**
- Modify: `crates/library/src/db.rs` (`AttemptRecord::matches_phrase_context`; `matches_context` calls it and adds the speed check)
- Modify: `crates/desktop/src/controller.rs`
- Test: `crates/library/tests/db_contracts.rs`, `crates/desktop/tests/controller_contracts.rs`

**Interfaces:**
- Produces: `AttemptRecord::matches_phrase_context(&self, profile_id, track_id, melody_revision_id, semitone_shift, difficulty, phrase_window_sec) -> bool`; `pub struct PhraseProgress { pub pitch: TrendStatus, pub timing: TrendStatus, pub tempo_reached: Option<f64>, pub any_attempts: bool }` in `scoring::progress`; `AppController::phrase_progress(&self) -> PhraseProgress`.

- [x] **Step 1: Write the failing tests:**
  - `db_contracts`: `phrase_context_match_ignores_speed_only` (same phrase at 0.7 matches the phrase context but not the 1.0 context; a different key does not match either).
  - `controller_contracts`: `four_sung_passes_give_a_pitch_trend`, `deleting_an_attempt_drops_the_trend_below_the_minimum`, `tempo_reached_survives_a_ladder_step` (a passing pass at 0.7 then the ladder at 0.8: pitch trend `NotEnough { have: 0 }`, tempo reached 0.7).
- [x] **Step 2:** Run them → fail to compile or fail.
- [x] **Step 3:** Implement. `phrase_progress` reverses `track_attempts` to chronological order, uses `comparable_attempts` for pitch and timing, and `matches_phrase_context` for the tempo line.
- [x] **Step 4:** `cargo test -p rusty-voice-library --test db_contracts` and `cargo test -p rusty-voice-desktop --test controller_contracts` pass.
- [x] **Step 5:** Commit "Select phrase attempts for progress trends (Plan 10 Task 2)".

### Task 3: Show progress in both frontends

**Files:**
- Modify: `crates/desktop/src/views_practice.rs`, `crates/desktop/src/gpui_app/views.rs` (history panel; render before the empty-history early return)
- Modify: `crates/ui-test/src/lib.rs` (new `Scenario::ProgressTrend`, added to `ALL`)
- Modify: `crates/desktop/tests/ui_journeys.rs` (egui and GPUI test functions)

- [x] **Step 1: Write the failing journey:** `ProgressTrend` opens the fixture, approves and saves the melody (as `ScoredHistory`), then four times clicks Play, sings, clicks Pause and waits for the new history row (`#n: Overall`); before the fourth pass it expects `Pitch trend: needs 4 comparable attempts`. It then waits for `Pitch trend: steady`, `Timing trend:` and `Tempo reached: 100%`, and checks that evidence reports four attempts. It reads no SQLite to seed anything.
- [x] **Step 2:** `cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys progress_trend` → fails (no `Pitch trend:` text).
- [x] **Step 3:** Render the three readout lines as labels in both history panels.
- [x] **Step 4:** Journeys pass for `ui-test` and `gpui,ui-test`; `ui_compare compare` reports matching outcomes.
- [x] **Step 5:** Commit "Show phrase progress in both frontends (Plan 10 Task 3)".

### Task 4: Documentation and validation record

- [x] Update this plan's status, `docs/plans/README.md` (P1 row; remove progress trends from the unplanned list; validation record with measured test counts).
- [x] Commit "Record Plan 10 validation".

After review, characterisation tests were added for a paused partial pass, a calibrated timing trend through the controller and the exact band boundary; they passed on first run, and changing `>=` to `>` in the band check makes the boundary test fail. Red steps seen: 15 of 16 `progress` tests failed against stubs (the label-collision guard passes on empty strings by design); the library and controller tests failed to compile before `matches_phrase_context` and `phrase_progress` existed; the `ProgressTrend` journey timed out waiting for `Pitch trend:` on egui and then on GPUI before each view change.

The journey reaches a steady trend (four passes of 100/100), not an improving one: the simulated singer sings the same take each time, so direction changes are covered by the `scoring` and controller tests only.

## Commands

```bash
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p rusty-voice-desktop --features gpui,ui-test --all-targets -- -D warnings
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --locked
cargo test -p rusty-voice-desktop --features gpui,ui-test --test ui_journeys --locked
cargo run -p rusty-voice-desktop --features ui-test --example ui_compare -- compare
```

## Remaining validation

- Whether four attempts and a five-point band match how singers feel progress needs usability sessions with real singers.
- Real-voice score spread between passes (the noise band) has not been measured.
- No native-window screenshot or screen-reader check of the new lines.
- With two or more saved attempts, each history row has its own `Reopen` and `Delete` buttons with the same accessible names. This predates Plan 10; the new journey does not act on those buttons, but a screen reader cannot tell the rows' buttons apart.
