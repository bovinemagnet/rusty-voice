# Plan 9 — P1 phrase onset scoring

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status (18 December 2026): merged to `main` (PR #3, merge commit `78b489b`). Tasks 1–4 implemented (pure onset scoring and shared readout in `scoring`; timing stored in pass summaries and attempt history; controller, egui and GPUI display). Verified by headless, fake-backend and synthetic replay tests only: no real-voice, hardware timing or native-window check has been run (see the last section). Requirements: PRD section 4 P1 line ("phrase onset scoring") and section 6 ("Keep timing feedback separate from pitch", "Require repeated evidence for a trend"). The PRD gives P1 no requirement IDs, so this plan cites the P0 contracts that onset scoring must not break: SCO-01 (eligible, voiced and hit time; the overall pitch score), AUD-03 (calibrated timing), PRA-01 (generation flushing through seek and loop), HIS-01 (attempt history and like-for-like comparison). Depends on Plan 8 (song-time sample durations at reduced speed). The maintainer chose onset scoring as the next P1 slice on 17 December 2026 and asked for implementation without a design discussion.

**Goal:** Tell the singer whether they came in on time at the start of each sung phrase entry, as separate timing feedback that never changes the pitch score.

**Architecture:** A pure function in `scoring` reads the same target notes and calibrated singer samples that pitch scoring reads. It finds phrase entries (notes after a rest), looks for the first stable voicing around each entry, and reports the offset in real milliseconds. The controller attaches the result to the pass summary, which the attempt history already stores.

**Tech Stack:** Rust 1.100.1 (edition 2024); no new dependencies.

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md) sections 4 (P1), 6 and 7.

## Why a separate function

`score_phrase` removes the first and last `min(60 ms, 15%)` of each note (`trimmed_note_window`) because pitch is unstable there, and onsets live in exactly that region. Onset scoring therefore reads the untrimmed notes and leaves `score_phrase`, `ScoringConfig` and `detect_playback_leakage` unchanged.

## Decisions (agent defaults, awaiting maintainer confirmation)

1. **Scope:** only phrase entries are scored: eligible notes (`NoteEvent::is_eligible`) whose previous non-excluded note ends at least `MIN_ENTRY_REST_SEC = 0.150` song seconds earlier, or that have no previous note. Slurred or held-through notes are not judged. Legato onset detection would need pitch-change detection, which mixes timing with pitch.
2. **Detection is pitch-agnostic:** an entry is the start of the first run of valid voiced samples lasting at least `MIN_VOICED_RUN_REAL_SEC = 0.030` real seconds. Singing an octave or a semitone away still gives timing feedback; pitch feedback is reported separately.
3. **Search window:** from `max(start − 0.250 × speed, previous note end)` to `min(start + 0.400 × speed, note end)` in song seconds (250 ms early to 400 ms late in real time).
4. **Unavailable, never on time:** an entry is `Unavailable` when valid samples do not cover the start of the search window (count-in, loop start, flush, device gap), or when voicing present as the window opens never stops for `MIN_ENTRY_SILENCE_REAL_SEC = 0.030` real seconds before the window closes (held through the rest; a single 10 ms tracker dropout does not end it). A previous phrase that rings into the window and then stops does not block the entry. Unavailable entries do not count toward timing accuracy; the readout reports them as `N not judged`. The first note of a loop that starts on that note is always unavailable, because no samples are scorable during count-in.
5. **Missed entries count against timing:** an entry is `NoEntry` when the window is covered but no voiced run starts in it (more than 400 ms late, later than a short note's end, or skipped). It counts as a miss: `timing_accuracy = on_time / (judged + missed)`, and the readout shows `N missed`. It has no offset, so it is not in the median.
6. **Real time:** offsets and tolerances are real seconds: `(singer_onset_song − note_start_song) / playback_speed`. Tolerance by difficulty: beginner ±120 ms, standard ±80 ms, advanced ±50 ms. Offsets are displayed rounded to 10 ms (the tracker hop).
7. **Calibration:** onsets from an uncalibrated pass are marked `provisional`, labelled "(uncalibrated)" in the score panel and the attempt-history row, and give no timing coaching, because consistent lateness without calibration is most likely device latency.
8. **Separation from pitch:** `overall_score`, the tempo ladder (`TempoLadder::next_speed`) and attempt comparability (`is_comparable_to`) never read the timing result.
9. **Coaching:** a timing prompt needs at least two entries outside tolerance in the same direction, and the median offset of judged entries must be outside tolerance in that direction: "You came in late on 3 of 4 entries, by about 120 ms. Replay at 01:14." `replay_sec` is the start of the worst entry. Entry names use the key-shifted target, like the pitch details.

## Global Constraints

- Scoring stays deterministic and device-free (`scoring` has no UI or audio dependency).
- Timestamps carry units in their names (`_sec`, `_ms`); timing-feedback time is real time, song positions are song time.
- Old attempt JSON without the timing field must still load (serde default).
- Shared UI text uses identical accessible names in egui and GPUI, and each is unique on the practice screen: the readout starts `Timing:`.

## Review Focus

1. An early entry at a loop start must not read as on time because frames before the note were never captured (Task 1, `entry_without_samples_before_the_note_is_unavailable`).
2. A singer holding a previous phrase into the entry must not read as on time (Task 1, `voicing_held_through_the_rest_is_unavailable`).
3. At 70% speed a 100 ms real-time late entry must read as 100 ms, not 70 ms (Task 1 and Task 2 replay).
4. A pass that is late everywhere but in tune must still advance the tempo ladder and keep its overall score (Task 3).
5. A single late entry, or any uncalibrated pass, must not produce a timing coaching prompt (Task 1).
6. An entry skipped or sung more than 400 ms late must lower timing accuracy, not disappear from it (Task 1, `entry_far_too_late_counts_as_missed`).

---

### Task 1: Pure onset scoring

**Files:** Create `crates/scoring/src/onset.rs`; modify `crates/scoring/src/lib.rs`.

**Interfaces:** Produces

- `pub const MIN_ENTRY_REST_SEC: f64 = 0.150`, `pub const ONSET_EARLY_WINDOW_REAL_SEC: f64 = 0.250`, `pub const ONSET_LATE_WINDOW_REAL_SEC: f64 = 0.400`, `pub const MIN_VOICED_RUN_REAL_SEC: f64 = 0.030`, `pub const MIN_ENTRY_SILENCE_REAL_SEC: f64 = 0.030`;
- `Difficulty::onset_tolerance_sec(self) -> f64` in `model.rs` (0.120 / 0.080 / 0.050);
- `OnsetConfig { difficulty: Difficulty, semitone_shift: i8, playback_speed: f64, calibrated: bool, phrase_window_sec: Option<(f64, f64)> }` (a note belongs to the phrase when its start lies in `[start, end)`);
- `OnsetVerdict { Early, OnTime, Late, NoEntry, Unavailable }`;
- `OnsetDetail { note_id: u64, target_name: String, note_start_sec: f64, offset_ms: Option<f64>, verdict: OnsetVerdict }` (`offset_ms` positive is late);
- `OnsetSummary { entries: Vec<OnsetDetail>, judged: usize, missed: usize, on_time: usize, timing_accuracy: Option<f64>, median_offset_ms: Option<f64>, provisional: bool, coaching: Option<OnsetCoaching> }`, where `judged` counts Early, OnTime and Late, `missed` counts NoEntry, and `timing_accuracy = on_time / (judged + missed)`;
- `OnsetCoaching { message: String, replay_sec: f64, direction: OnsetVerdict, occurrences: usize }`;
- `pub fn score_onsets(notes: &[NoteEvent], samples: &[SingerSample], config: OnsetConfig) -> Option<OnsetSummary>`, which returns `None` when no phrase entry is in scope;
- `pub fn timing_readout(Option<&OnsetSummary>) -> String` and `pub fn history_timing_suffix(Option<&OnsetSummary>) -> String`, shared by both frontends (Task 3).

Samples are sorted by `time_sec` inside the function; it must not assume order. Samples with `input_valid == false` break coverage and runs.

- [x] Red, in `onset.rs` tests with 10 ms samples:
  - `on_time_entry_after_rest_is_on_time` (entry 20 ms late at standard; offset 20 ms);
  - `late_entry_beyond_tolerance_is_late` (150 ms late; `Late`, offset 150);
  - `early_entry_is_early` (120 ms early at standard);
  - `difficulty_changes_the_verdict` (100 ms late is `OnTime` at beginner, `Late` at standard);
  - `offsets_are_real_time_at_seventy_percent` (singer 70 ms of song late at speed 0.7 reads 100 ms);
  - `entry_without_samples_before_the_note_is_unavailable`;
  - `voicing_held_through_the_rest_is_unavailable`;
  - `slurred_note_is_not_an_entry` (gap below 150 ms; no detail emitted);
  - `silence_through_window_is_no_entry`;
  - `brief_voiced_blip_does_not_count_as_entry` (20 ms blip before the real entry);
  - `octave_low_entry_still_gets_timing` (singer an octave below, on time);
  - `entries_outside_phrase_window_are_ignored`;
  - `uncalibrated_pass_is_provisional`;
  - `no_entries_returns_none`;
  - `single_late_entry_gives_no_coaching`;
  - `repeated_late_entries_give_coaching` (3 of 4 late; message names count, median and `Replay at`);
  - `unsorted_samples_score_the_same`.
- [x] Run `cargo test -p rusty-voice-scoring onset`; 15 failed against a stub returning `None`. A mutation dropping the coverage check first survived because the test capture opened on a voiced sample; the test now opens unvoiced 100 ms before the note, and both the coverage and held-voicing guards fail their tests when removed.
- [x] Green; run `cargo test -p rusty-voice-scoring` (42 passed); commit.
- [x] Review follow-up (after Task 3), red by compile failure first: `uncalibrated_pass_gives_no_coaching`; `entry_far_too_late_counts_as_missed` (450 ms late is `NoEntry`, accuracy 3/4, readout `· 1 missed`); `timing_readout_counts_entries_that_could_not_be_judged`; `history_suffix_marks_uncalibrated_timing`; `voicing_tail_into_short_rest_still_judges_entry` (previous phrase rings 50 ms into a 200 ms rest); `dropout_inside_held_voicing_is_not_an_entry`; `shifted_key_names_the_sung_target`. Restoring the old rule (window opening voiced is always unavailable) fails the tail test; dropping the silence threshold fails the dropout test. `cargo test -p rusty-voice-scoring`: 50 passed.

### Task 2: Summary field, history and replay acceptance

**Files:** Modify `crates/scoring/src/session.rs`; Test `crates/library/tests/db_contracts.rs`, `crates/fixtures/tests/prd_acceptance.rs`.

**Interfaces:** `PhraseScoreSummary::timing: Option<OnsetSummary>` with `#[serde(default)]`. `score_phrase` sets it to `None`; the caller fills it.

- [x] Red: `legacy_attempt_without_timing_loads_with_no_timing` (rewrites a saved summary without the key through `rusqlite`); `attempt_timing_round_trips` (saved timing survives reopening). Both failed to compile before the field existed.
- [x] Replay acceptance (`prd_acceptance.rs`): `delayed_capture_replay_reports_late_entries` uses the fixtures' simulated capture (55 ms loopback, 44.1 → 48 kHz, live YIN tracker) with a singer who enters two phrases on time and then 150 ms late, at 100% and at 70% speed. It expects every on-time entry `OnTime`, every late entry `Late` with offset 150 ± 20 ms, and the pitch overall score above 80. It passed on its first run because it exercises Task 1's function; it was not a red step. Measured offsets: on time −5/−5 ms at 100% and −9/−14 ms at 70%; late 145/145 ms at 100% and 141/136 ms at 70%. Pitch scores of the late passes were 94 and 97.
- [x] Replay guard `entry_after_short_rest_is_judged_in_replay`: a phrase sung to its end, a 200 ms rest, then an on-time entry, at 100% and 70%. It passed before and after the review follow-up: with synthetic tones the tracker's voicing does not run into the next window, so the tail rule is pinned only by the Task 1 unit test.
- [x] Green; `cargo test -p rusty-voice-library -p rusty-voice-fixtures -p rusty-voice-scoring` passed 66; commit.

### Task 3: Controller and both frontends

**Files:** Modify `crates/scoring/src/onset.rs` and `lib.rs` (shared formatters), `crates/desktop/src/controller.rs` (`finalize_pass_score`), `views_practice.rs`, `gpui_app/views.rs`, `crates/ui-test/src/lib.rs` (`ScoredHistory` journey); Test `crates/desktop/tests/controller_contracts.rs`, `ui_buttons.rs`.

**Interfaces:** `finalize_pass_score` calls `score_onsets` with the pass's difficulty, `telemetry.semitone_shift`, `telemetry.playback_speed`, `telemetry.calibrated` and loop window, and stores the result in `summary.timing` before saving (not for unscored passes). Score panel line from `timing_readout(Option<&OnsetSummary>) -> String` in `scoring` (shared so both frontends print the same text): `Timing: 3 of 4 entries on time · 1 missed · median 40 ms late · 1 not judged`, `Timing: no entries judged`, or `Timing: no phrase entries`, with ` (uncalibrated)` appended when provisional; the timing coaching message below it when present. The attempt-history row appends `history_timing_suffix` (` · Timing 75%`, plus ` (uncalibrated)` when provisional). Labels are identical on egui and GPUI.

- [x] Red controller contracts: `finished_pass_reports_late_entry_timing` (a pass sung 150 ms late saves an attempt whose `summary.timing` judges the entry `Late` at 150 ms); `late_but_in_tune_pass_still_steps_the_tempo_ladder` (Review Focus 4: overall ≥ 80, ladder steps 0.7 → 0.8). Both failed before `finalize_pass_score` filled the field.
- [x] `timing_readout_names_counts_median_and_calibration` (`scoring`) was written together with the formatter, not before it.
- [x] Red UI: the `ui_buttons` practice scenario and the shared `ScoredHistory` journey wait for a label starting `Timing:` after a scored pass. Seen failing on egui, then on GPUI with only the GPUI view change reverted. The simulated singing in these journeys starts at song time 0, so the visible line is `Timing: no entries judged` on both frontends; the judged path is covered by the controller contracts, not by the UI journeys. No UI test renders the timing coaching line or the history suffix on either frontend; their text is pinned only by the `scoring` formatter tests.
- [x] Green: `ui_buttons` 12 passed (`gpui,ui-test`, two test threads); `ui_journeys` 8 passed (`ui-test`) and 17 passed (`gpui,ui-test`); `ui_compare compare` reported matching outcomes. Commit.

### Task 4: Documentation

- [x] Update this plan's status and checkboxes, the [plans index](README.md) row and validation record, with the actual test counts. `cargo test --workspace --locked`: 227 passed, 0 failed, 1 ignored after the review follow-up; fmt and clippy clean for the default and `gpui,ui-test` features; `ui_buttons` 12, `ui_journeys` 8 and 17 passed again and `ui_compare compare` matched.

## Commands

```bash
cargo test -p rusty-voice-scoring
cargo test -p rusty-voice-library --test db_contracts
cargo test -p rusty-voice-fixtures --test prd_acceptance
cargo test -p rusty-voice-desktop --test controller_contracts
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --locked
cargo test -p rusty-voice-desktop --features "gpui,ui-test" --test ui_buttons --locked
cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
```

## Remaining hardware and listening validation

Synthetic onsets establish the arithmetic and the decision rules only. They do not establish:

- the live tracker's voicing-detection lag on real voices, especially low notes, where the analysis window is long relative to the tolerance;
- the residual calibrated timing error on reference hardware, which the ±50 ms advanced tolerance assumes is well below 50 ms;
- whether singers find entry-only feedback useful, or need legato onset feedback as well.
- how long real voices and room reverb keep the tracker voiced after a phrase ends, which decides how often entries after short rests come out `not judged`;
- the score panel in a native window: no screenshot has been taken.
