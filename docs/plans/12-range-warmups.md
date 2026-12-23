# Plan 12 — P1 warm-ups generated from personal range

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status (23 December 2026): merged to `main` (PR #6, merge commit `7175259`). Tasks 1–4 implemented (generator, state machine and readouts in `scoring`; warm-up actions, tone gating and microphone lifecycle in the controller; egui and GPUI controls; the shared `Warmup` journey with a new `SingNote` microphone stimulus). Verified by headless and fake-backend tests only: no real-voice, listening or native-window check has been run (see the last section). Requirements: PRD section 10 P1 line ("warm-ups generated from personal range"). The PRD gives P1 no requirement IDs, so this plan cites the P0 contracts a warm-up must not break: PRO-01 (the comfortable range is stored separately and never expanded by singing), PRO-02 (reference notes guide the singer; the singer can stop or skip at any point), PRA-04 (reference tones never contribute to scores) and AUD-02 (the microphone is active only where capture is needed). Depends on the profile range (Plan 2) and the guided range exercise it sits beside (Plan 4). The maintainer chose range warm-ups as the next P1 slice on 18 December 2026; design decisions were taken through review rather than discussion and await the maintainer's confirmation.

**Goal:** From the active singer's saved comfortable range, generate a short scale warm-up that climbs a semitone at a time, play each repetition's starting note, and move on as the singer holds each note in tune, so a singer can warm up inside their own range before practising a song.

**Architecture:** A pure generator and state machine in `scoring/src/warmup.rs` turns a `VocalRange` into ordered steps and tracks progress from live pitch frames. The controller drives it the same way it drives the guided range exercise: reference tones through `AudioCommand::TriggerReferenceTone`, pitch from `AudioEvent::PitchFrame`, and capture through `sync_mic_lifecycle`. Nothing is persisted.

**Tech Stack:** Rust 1.100.1 (edition 2024); no new dependencies.

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md) sections 4 (PRO-01, PRO-02, PRA-04, AUD-02) and 10.

## Decisions (agent defaults taken with review, awaiting maintainer confirmation)

1. **Where it lives:** a `Range Warm-up` group on the Profile tab, below the guided range exercise. It is not a practice track: no transport, loops, attempts or history.
2. **One pattern:** the five-note scale up and down, `0, 2, 4, 5, 7, 5, 4, 2, 0` semitones above a root (nine notes per repetition).
3. **Roots:** the comfortable range is rounded inward to whole semitones (`ceil(low)`, `floor(high)`). The first root is the rounded low note, and each repetition raises the root by one semitone while `root + 7` still fits under the rounded high note. Ascending only. A2–C4 gives roots A2 to F3: nine repetitions, 81 notes.
4. **Too narrow or missing range:** with no saved comfortable range, or one narrower than 7 semitones after rounding, `Start Warm-up` is disabled and a line explains why. Exactly 7 semitones gives one repetition. The pattern never shrinks or folds octaves.
5. **Advancing:** self-paced, not timed. A note counts as matched after `WARMUP_HOLD_SEC = 0.5` s of continuous pitch within `STABILITY_TOLERANCE_CENTS` (±50 cents, shared with the range exercise), measured in real time from frame durations. An out-of-tune or unvoiced frame resets the hold. No gap is needed between notes because consecutive targets always differ by at least a semitone.
6. **Reference tones:** the root sounds for 1.0 s when the warm-up starts and for 0.75 s at the start of each later repetition (the durations the range exercise uses at its start and between notes). `Replay Warm-up Note` sounds the current target for 1.0 s. Frames arriving while a reference tone plays never count (PRA-04).
7. **Controls and copy:** `Start Warm-up`, `Replay Warm-up Note`, `Skip Warm-up Note`, `Stop Warm-up`. While running: `Warm-up: sing D3 (repetition 2 of 9, note 3 of 9)` and a hold readout. After finishing or stopping: `Warm-up: 70 of 81 notes matched, 11 skipped`. Labels are distinct from the range exercise's `Skip / Switch Direction` and `Stop Exercise`.
8. **One exercise at a time:** starting the warm-up stops a running range exercise, and starting the range exercise stops a running warm-up.
9. **Nothing saved:** no schema change, attempt or profile write. The comfortable range is never changed by a warm-up (PRO-01). Pitch observed while warming up still feeds the profile's separate observed range, as all microphone frames already do.
10. **Leaving the tab:** the warm-up stays where it is, capture stops off the Profile tab (unless that tab needs the microphone itself) and resumes on return, and the warm-up only listens on the Profile tab, so singing along to a song never advances it or sounds its tones (tested). **Device loss, profile switch and profile or data deletion** are left as for the range exercise, which none of them stops: frames simply stop after device loss, and a profile switch keeps the steps generated at start. These three cases are not separately tested.

## Global Constraints

- `scoring` stays pure; the generator, state machine and readouts live there and both frontends call them.
- No audio-callback changes: warm-ups use the existing reference-tone command and pitch frames.
- British spelling. Unique accessible names on the Profile tab.
- Never describe headless or fake-backend results as native or hardware validation.

## Review Focus

1. **Reference tone gating:** frames during a reference tone never advance the warm-up. Controller test.
2. **Comfortable range untouched** after a full warm-up. Controller test.
3. **Microphone lifecycle:** capture starts with the warm-up on the Profile tab and stops when it is stopped or finished. Controller test.
4. **Range boundary:** a span of exactly 7 semitones gives one repetition; 6 gives none; fractional ends round inward. Scoring test.
5. **Held previous note:** still holding the previous target never matches the next one. Scoring test.

---

### Task 1: Warm-up generator, state and readouts in `scoring`

**Files:** Create `crates/scoring/src/warmup.rs`; modify `crates/scoring/src/lib.rs`.

**Interfaces (produces):**
- `pub const WARMUP_PATTERN: [i8; 9]`, `pub const WARMUP_SPAN_SEMITONES: i8 = 7`, `pub const WARMUP_HOLD_SEC: f64 = 0.5`.
- `pub struct WarmupStep { pub repetition: usize, pub note_in_pattern: usize, pub target_midi: f64 }` (both indices from 0).
- `pub fn warmup_steps(range: VocalRange) -> Vec<WarmupStep>`.
- `pub enum WarmupEvent { NoteMatched, Finished }`.
- `pub struct WarmupState` with `pub active: bool`, `pub hold_sec: f64`, `pub matched: usize`, `pub skipped: usize`; `pub fn start(range: VocalRange) -> Option<Self>` (`None` when no step fits); `current_step(&self) -> Option<&WarmupStep>`; `starts_repetition(&self) -> bool` (current step is a repetition's first note); `total_notes(&self) -> usize`; `total_repetitions(&self) -> usize`; `feed_pitch(&mut self, measured_hz: Option<f64>, dt_sec: f64) -> Option<WarmupEvent>`; `skip(&mut self) -> Option<WarmupEvent>`; `stop(&mut self)`.
- `pub fn warmup_prompt(state: &WarmupState) -> String`, `pub fn warmup_summary(state: &WarmupState) -> String`, `pub fn warmup_unavailable_reason(range: Option<VocalRange>) -> Option<String>` (`Save a comfortable range to generate a warm-up.` / `Your comfortable range is narrower than a fifth, so no warm-up fits.`).

- [x] Red: `a2_to_c4_gives_nine_repetitions_from_a2_to_f3` (81 steps; first A2, ninth step A2, tenth B♭2/A#2 root; last root F3); `span_of_exactly_a_fifth_gives_one_repetition`; `span_under_a_fifth_gives_no_steps_and_a_reason`; `fractional_range_rounds_inward`; `holding_in_tune_for_half_a_second_matches_the_note`; `out_of_tune_frame_resets_the_hold`; `holding_the_previous_note_never_matches_the_next`; `skip_counts_and_advances`; `last_note_finishes_and_deactivates`; `prompt_and_summary_wording`.
- [x] Green, then commit "Generate warm-ups from the comfortable range (Plan 12 Task 1)".

### Task 2: Controller

**Files:** `crates/desktop/src/controller.rs`; test `crates/desktop/tests/controller_contracts.rs`.

**Interfaces (produces):** `pub warmup: Option<WarmupState>`; `start_warmup()`, `replay_warmup_note()`, `skip_warmup_note()`, `stop_warmup()`; `warmup_unavailable_reason() -> Option<String>` for the active profile.

- [x] Red: `warmup_needs_a_saved_range` (no range: nothing starts, no tone); `starting_a_warmup_plays_the_first_root_and_starts_the_mic`; `holding_each_note_steps_through_the_warmup`; `frames_during_a_reference_tone_do_not_count`; `a_new_repetition_plays_its_root`; `finishing_the_warmup_stops_the_mic_and_keeps_the_range`; `stopping_the_warmup_stops_the_mic`; `warmup_and_range_exercise_never_run_together`; after review, `warmup_only_listens_on_the_profile_tab` and `leaving_the_profile_tab_pauses_warmup_capture`.
- [x] Green: feed `WarmupState` from `PitchFrame` only on the Profile tab, when the microphone is active and no reference tone plays; `sync_mic_lifecycle` captures on the Profile tab while either exercise is active. Commit "Run range warm-ups in the controller (Plan 12 Task 2)".

### Task 3: Both frontends and the shared journey

**Files:** `crates/desktop/src/views_profile.rs`, `crates/desktop/src/gpui_app/views.rs`, `crates/ui-test/src/lib.rs`, `crates/desktop/src/ui_testing.rs`, `crates/desktop/tests/ui_journeys.rs`, `docs/testing/ui-automation.md`.

- [x] Add `Action::SingNote(String)`: an environment stimulus that synthesises a 2.0 s vocal tone at the named note and feeds it through the streaming pitch tracker, as `Action::Sing` does, without requiring playback.
- [x] Red: `Scenario::Warmup` (both frontends): open `Profile & Range`, save A2–E3, `Start Warm-up`, wait for `Warm-up: sing A2 (repetition 1 of 1, note 1 of 9)`, sing A2, wait for note 2 (B2), `Skip Warm-up Note`, wait for note 3 (C#3), `Stop Warm-up`, wait for `Warm-up: 1 of 9 notes matched, 1 skipped`; evidence shows the range still A2–E3. `ALL` grows to 9.
- [x] Green: egui and GPUI controls (GPUI ids `prof-warmup-start`, `prof-warmup-replay`, `prof-warmup-skip`, `prof-warmup-stop`), with the unavailable reason shown beside a disabled `Start Warm-up`. Commit "Show range warm-ups in both frontends (Plan 12 Task 3)".

### Task 4: Validation record

- [x] Run the commands below; update this status, `docs/plans/README.md` (row and validation record) and commit "Record Plan 12 validation".

## Red steps observed

- Task 1: with the generator stubbed to produce no steps, 9 of 10 scoring tests failed (the narrow-range test passes either way). Two of my own expected values were wrong on the first green run and were corrected, not the code: note 3 of the second A2–C4 repetition is D3 (root A#2 + 4), not C3.
- Task 2: with empty controller stubs, the 6 controller tests under the `warmup` filter failed; the other 2 were not run against the stubs. Instead, removing the reference-tone gate makes `frames_during_a_reference_tone_do_not_count` fail, and removing the repetition-root tone makes `a_new_repetition_plays_its_root` fail. One test forgot to drain the start tone before asserting that skips play none; fixed in the test.
- Review: the warm-up first listened on any tab with the microphone on, so singing along on the Practice tab advanced it and could sound its root over the song. `warmup_only_listens_on_the_profile_tab` failed, then passed once feeding was limited to the Profile tab. `leaving_the_profile_tab_pauses_warmup_capture` passed first time (characterisation). The guided range exercise has the same off-tab feeding and is unchanged here.
- Task 3: the `Warmup` journey timed out on egui, then on GPUI, before each view change.

## Commands

```bash
cargo test -p rusty-voice-scoring warmup
cargo test -p rusty-voice-desktop --test controller_contracts warmup
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --features rusty-voice-desktop/gpui,rusty-voice-desktop/ui-test -- -D warnings
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --locked
cargo test -p rusty-voice-desktop --features "gpui,ui-test" --test ui_journeys --locked
cargo run -p rusty-voice-desktop --features ui-test --example ui_compare -- compare <egui-dir>/suite.json <gpui-dir>/suite.json
```

## Remaining validation (not covered by this plan's tests)

- Real-voice use: whether a 0.5 s hold within ±50 cents is comfortable for warming up, and whether low voices around G2–A2 track reliably enough to advance.
- Listening check that the root reference tone is enough guidance for the pattern's other notes.
- Reference-tone leakage through speakers: the PRA-04 gate follows the latest telemetry, not the sound itself, so frames at the edges of a tone could count towards a 0.5 s hold. The guided range exercise uses the same gate. Not measured on real devices.
- Native-window and screen-reader checks of the new controls; screenshots.
