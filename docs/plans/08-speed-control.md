# Plan 8 — P1 speed control and progressive tempo practice

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status (17 December 2026): Tasks 1–7 implemented on `feature/p1-speed-control` (fractional shifter ratio; pitch-preserving transport speed; speed-aware timing model; audio worker command, telemetry and song-time pitch durations; tempo ladder; speed in attempt history; controller, egui and GPUI controls). Verified by headless and fake-backend tests only: no listening test, hardware timing or native-window check has been run (see the last section). Requirements: PRD section 4 P1 line ("Independent speed control, progressive practice from 70% to full tempo"). The PRD gives P1 no requirement IDs, so this plan cites the P0 contracts that speed must not break: PRA-01 (synchronisation through seek and loop), PRA-03 (duration and loop boundaries under transposition), PRA-04 (loops, count-in), AUD-03 (calibrated timing), SCO-01 (eligible, voiced and hit time), HIS-01 (like-for-like comparison) and section 7.3 (each delay counted exactly once). Depends on Plans 1–2 (controller ports, generation-tagged timing). P1 was started by the maintainer's decision on 17 December 2026, while the P0 release gates were still unmeasured.

**Goal:** Let a singer slow playback without changing pitch or key, and optionally run a loop that starts at 70% speed and steps up to full tempo as passes succeed. Targets, live trace, scoring and history must stay correct at every speed.

**Architecture:** Speed is varispeed with pitch compensation. The transport reads the source `speed` times faster or slower, which also changes pitch by a factor of `speed`. The existing phase-vocoder shifter then applies a fractional ratio of `2^(key/12) / speed`, so key shift and speed compensation go through one shifter. The song timeline stays in source frames. Loops, targets and analysis never move. Only the mapping from output and capture time to song time gains a speed factor.

**Tech Stack:** Rust 1.100.1 (edition 2024), existing `rustfft` phase vocoder in `transport`, no new dependencies.

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md) sections 4 (P1), 6 and 7.

## Places that assume one output second is one song second

| Location | Assumption | Task |
| --- | --- | --- |
| `transport/src/engine.rs` `render_block` | `step = src_sr / out_sr` | 2 |
| `transport/src/pitch_shift.rs` | integer `i8` semitones only; bypass and latency keyed on `semitones == 0` | 1 |
| `transport/src/clock.rs` `capture_frame_to_song_sec`, `observe_clock_pair` | elapsed capture seconds added 1:1; drift ratio clamped to 0.995–1.005 would absorb 0.7 as drift | 3 |
| `audio/src/engine.rs` output loop (`frame_dt = 1 / out_sr`) | per-frame song time advances at real time | 4 |
| `audio/src/engine.rs` `LivePitchPoint { duration_sec: 0.010 }` | one field serves two clocks: the guided range exercise needs real time (`ex.feed_pitch` in `controller.rs`, one-second stability under PRO-02), while scoring needs song time (`SingerSample.duration_sec`, `s_end = time_sec + duration_sec` in `scoring/src/session.rs`) | 4, 7 |
| `library/src/db.rs` `AttemptRecord::is_comparable_to`, `matches_context` | attempts compared without speed | 6 |

## Decisions

Confirmed by the maintainer on 17 December 2026 after reviewing the Task 1–7 implementation. Item 7 (the algorithm) stays open until listening tests on real vocals.

1. **Range:** 50%–100% in 5% steps. Faster than the original is out of scope (`MIN_PLAYBACK_SPEED = 0.5`, `MAX_PLAYBACK_SPEED = 1.0`).
2. **Progressive rule:** start at 70%. After each completed (not interrupted) loop pass with an overall pitch score ≥ 80, step up by 10 percentage points, capped at 100%. Incomplete or lower-scoring passes repeat at the same speed.
3. **Count-in** stays two seconds of real time at every speed.
4. **Changing speed** is treated like a seek: new transport generation, flushed shifter, re-anchored timing. A pass never mixes speeds.
5. **History:** attempts at different speeds are not comparable. Old attempts load as 100%.
6. **Controller behaviour (Task 7):** a ladder step during loop playback sends the new speed and then restarts the phrase, so the faster pass is scored from its start; enabling progressive tempo while playing does the same. The restart goes through `play`, so with count-in enabled each step-up is preceded by the two-second count-in, a cue for the new tempo. Opening another track or setting a new loop keeps the current ladder step; turning progressive tempo off and on restarts it at 70%. At the end of a track (no loop) the step applies to the next play without a restart. Turning progressive tempo off keeps the current speed. A manual speed change while progressive tempo is on keeps it on, and the ladder continues from the chosen speed. The ladder reads only the summary that the just-finished pass produced, never an earlier one.
7. **Algorithm:** phase-vocoder compensation is the first implementation. If listening tests reject it on vocals, replace it behind the same transport API (for example with WSOLA) without changing Tasks 3–7.

## Global Constraints

- Audio-callback rules from `AGENTS.md`: no allocation, locks, logging or file access in callbacks. Speed reaches the worker as an `AudioCommand`.
- Speed 1.0 with key 0 must stay a bit-exact bypass (`zero_shift_is_bit_exact_bypass`), and loop frame boundaries never change with speed or key.
- Store positions in source frames with an explicit sample rate. Speed is a dimensionless `f64` ratio named `playback_speed`.
- Shared UI controls use identical accessible names in egui and GPUI: `Playback speed` and `Progressive tempo`.

## Review Focus

1. Changing speed mid-pass must not let pre-change pitch frames score against post-change targets (Task 4 replay test).
2. Pitch frames at 70% must cover 7 ms of song per 10 ms of capture, otherwise coverage exceeds 100% (Task 4).
3. Key +6 at 50% gives a shifter ratio of about 2.83. The shifter must accept it without clamping to ±12 semitones (Task 1).
4. Old attempt JSON without `playback_speed` must still load (Task 6).
5. Count-in and reference tones must stay unscored and unaffected by speed (Task 2).

---

### Task 1: Fractional pitch ratio in `PitchShifter`

**Files:** Modify `crates/transport/src/pitch_shift.rs`.

**Interfaces:** Produces `PitchShifter::set_ratio(&mut self, ratio: f64)` (clamped to `[MIN_PITCH_RATIO, MAX_PITCH_RATIO]` = `[0.25, 4.0]`; resets only when changed), `PitchShifter::ratio(&self) -> f64`, and `PitchShifter::is_bypassed(&self) -> bool` (ratio exactly 1.0). `set_semitones(s)` keeps its clamp to ±12 and sets the ratio to `2^(s/12)`; `semitones()` still reports the key. `latency_samples()` is 0 only when bypassed.

- [x] Red: `ratio_matching_semitones_produces_identical_output` (`set_ratio(2^(2/12))` output equals `set_semitones(2)` output, sample for sample); `ratio_of_one_over_seventy_percent_restores_a3` (154 Hz sine, ratio `1/0.7`, tail measures 220 Hz ± 6 Hz with the existing zero-crossing method); `ratio_one_is_bypass_with_zero_latency`; `extreme_ratio_is_clamped_not_rejected` (`set_ratio(10.0)` gives `ratio() == 4.0`).
- [x] Run `cargo test -p rusty-voice-transport pitch_shift` and see the new tests fail to compile or fail.
- [x] Green: store `ratio: f64`; `process` uses it as `pitch_factor`.
- [x] Run the transport tests, including `zero_shift_is_bit_exact_bypass`. Commit.

### Task 2: Playback speed in `TransportEngine`

**Files:** Modify `crates/transport/src/engine.rs` and `crates/transport/src/lib.rs`.

**Interfaces:** Consumes Task 1. Produces `pub const MIN_PLAYBACK_SPEED: f64 = 0.5`, `pub const MAX_PLAYBACK_SPEED: f64 = 1.0`, `TransportEngine::set_playback_speed(&mut self, speed: f64)` (clamped; non-finite values ignored; a change bumps the generation), `TransportEngine::playback_speed(&self) -> f64`, and `TransportBlockMeta::playback_speed: f64`. The shifter ratio is `2^(key/12) / speed`. `pitch_shifter_delay_sec` follows bypass, not `semitones == 0`.

- [x] Characterise first: `unit_speed_zero_key_renders_source_samples_exactly` (rendered output equals the source × master volume, unclamped range) passes before any change.
- [x] Red: `seventy_percent_speed_advances_song_by_point_seven_per_output_second` (N output frames advance `position_sec` by `0.7 × N / sr` within 1e-9); `seventy_percent_speed_preserves_pitch` (A3 source renders 220 Hz ± 6 Hz); `speed_composes_with_key_shift` (0.7 speed with +2 key renders 246.9 Hz ± 6 Hz); `speed_change_keeps_loop_frames_and_bumps_generation`; `count_in_lasts_two_real_seconds_at_any_speed`.
- [x] Green: `step = src_sr / out_sr × speed`; recompute the shifter ratio in `set_semitone_shift` and `set_playback_speed`; report `playback_speed` in every meta.
- [x] Run `cargo test -p rusty-voice-transport` and the workspace checks. Commit.

### Task 3: Speed-aware `DeviceTimingModel`

**Files:** Modify `crates/transport/src/clock.rs`.

**Interfaces:** Produces `DeviceTimingModel::set_playback_speed(&mut self, speed: f64)` and `playback_speed(&self) -> f64` (default 1.0), plus `LatencyComponents::real_time_sec(&self) -> f64` (`analysis_window_center_sec + pitch_shifter_delay_sec`; the first term was removed by [Plan 53](53-pitch-window-once.md)) and `LatencyComponents::song_time_sec(&self) -> f64` (`decoder_padding_sec + separation_alignment_sec + resampler_delay_sec`). Mapping: `song = anchor_song + speed × (drift_corrected_real_elapsed − measured − manual − real_time_sec) − song_time_sec`. `observe_clock_pair` compares capture seconds with `elapsed_song_sec / speed`.

- [x] Red: `seventy_percent_speed_maps_ten_capture_seconds_to_seven_song_seconds`; `real_time_offsets_scale_with_speed_song_offsets_do_not`; `drift_estimate_is_unaffected_by_slow_playback` (0.7 speed with +100 ppm drift over 600 s stays within 5 ms, the bound of the existing drift test). Existing `drift_tracking_keeps_ten_minute_session_within_bounds` must pass unchanged.
- [x] Green, run `cargo test -p rusty-voice-transport` and `cargo test -p rusty-voice-fixtures --test prd_acceptance`, then commit. Also added `timing_model_speed_is_clamped_and_ignores_non_finite_values`; the speed field has a serde default of 1.0.

### Task 4: Audio worker, telemetry and slowed replay

**Files:** Modify `crates/audio/src/engine.rs`, `crates/fixtures/src/lib.rs` (`replay_simulated_capture` uses song-time durations); Test `crates/audio/tests/timing_and_queues.rs` (fake-backend worker), `crates/fixtures/tests/prd_acceptance.rs`.

**Interfaces:** Produces `AudioCommand::SetPlaybackSpeed(f64)`, `AudioTelemetry::playback_speed: f64` and `LivePitchPoint::song_duration_sec: f64` (`duration_sec × playback_speed`). `duration_sec` stays in real time for the guided range exercise. The handler follows the `SeekSeconds` handler, not `SetSemitoneShift`, because a speed change starts a new generation: set the transport speed, flush stale output with `flush_below_generation`, re-anchor, and set the timing-model speed and `pitch_shifter_delay_sec`. Unlike a seek, it first seeks the transport back to the presented position (outside count-in), because flushing the render-ahead queue would otherwise skip up to the queue depth (192 ms in the deep-queue test). `rebuild_timing_model` copies the transport speed so reopening a device keeps it. Per-frame song time uses `frame_dt × meta.playback_speed`. The deferred loop-completion wait (`extra_latency_sec`, which uses `components.total_sec()`) is a capture-side wait in real seconds, so it must become `measured + manual + real_time_sec() + song_time_sec() / speed`.

- [x] Red, worker (`timing_and_queues.rs`): `slowed_voice_onset_maps_to_song_time_at_seventy_percent`; `pitch_points_carry_real_and_song_durations_at_speed` (10 ms real, 7 ms song); `presented_song_time_within_a_render_block_advances_at_speed` (128-frame callback inside a 512-frame render block); `slowed_playback_presents_seven_tenths_of_a_song_second_per_real_second`; `speed_change_mid_pass_flushes_stale_frames_like_a_seek` (new generation, no stale pitch frames, no skip ahead; checked by removing the re-seek, which presented 0.192 s); `timing_rebuild_keeps_playback_speed_and_shifter_delay`.
- [x] Red, replay (`prd_acceptance.rs`): `slowed_replay_scores_sung_target_at_seventy_percent`. Scoring clamps coverage at 1.0, so an in-tune singer cannot expose real-time durations; the test also sings half of each note and expects coverage near 0.5 (it measured 0.708 before the fix).
- [x] Green, run `cargo test -p rusty-voice-audio` and the fixtures tests, then commit. The loop-completion wait formula changed without its own test. It lengthens the wait by `song_time_sec × (1/speed − 1)`: about the decoder padding (for example 576–2112 frames of MP3 or AAC priming, 13–48 ms) at 50% speed, and nothing at 100%.

### Task 5: Progressive tempo ladder (pure)

**Files:** Create `crates/scoring/src/tempo.rs`; modify `crates/scoring/src/lib.rs`.

**Interfaces:** Produces `TempoLadder { start_speed: f64, step: f64, max_speed: f64, advance_min_score: f64 }` with `Default` = `{0.70, 0.10, 1.0, 80.0}` (decision 2), and `TempoLadder::next_speed(&self, current: f64, pass_completed: bool, overall_score: Option<f64>) -> f64`.

- [x] Red: `default_ladder_starts_at_seventy_percent`, `completed_pass_at_threshold_steps_up_ten_points`, `incomplete_pass_repeats_speed`, `unavailable_score_repeats_speed`, `below_threshold_repeats_speed`, `ladder_never_exceeds_full_tempo` (0.95 → 1.0, 1.0 → 1.0), `ladder_steps_land_on_exact_values` (0.7 → 0.8 → 0.9 → 1.0 with no float drift, by rounding to 0.05).
- [x] Green, `cargo test -p rusty-voice-scoring`, commit.

### Task 6: Speed in attempt history

**Files:** Modify `crates/library/src/db.rs`; Test `crates/library/tests/db_contracts.rs`.

**Interfaces:** `AttemptSettingsSnapshot::playback_speed: f64` with field-level `#[serde(default = "full_speed")]`. `is_comparable_to` and `matches_context` require equal speed (within 1e-6). `matches_context` gains a `playback_speed: f64` parameter (eighth argument, so it carries `#[allow(clippy::too_many_arguments)]` like other wide functions in the repo); update callers. Until Task 7 adds controller speed state, the controller passes `telemetry.playback_speed`.

- [x] Red: `legacy_attempt_without_speed_loads_at_full_speed` (rewrites a saved row's `settings_snapshot_json` without the key through `rusqlite`); `attempts_at_different_speeds_are_not_comparable`. The existing snapshot round-trip test now saves 0.8 and checks it survives reopening.
- [x] Green, `cargo test -p rusty-voice-library`, commit.

### Task 7: Controller and both frontends

**Files:** Modify `crates/desktop/src/controller.rs`, `ui_testing.rs` (simulated audio echoes `SetPlaybackSpeed` into telemetry with a new generation; `FakeAudioPort` in `ports.rs` only records commands), `views_practice.rs`, `gpui_app/views.rs`, `crates/ui-test/src/lib.rs` (ImportTransport journey); Test `crates/desktop/tests/controller_contracts.rs`, `ui_buttons.rs`.

**Interfaces:** `AppController::playback_speed` (requested speed, snapped to 5% steps within 50–100%) and `progressive_tempo`; `set_playback_speed(&mut self, speed: f64)`, `set_progressive_tempo(&mut self, enabled: bool)`. Enabling progressive tempo sets `TempoLadder::default().start_speed`. `finalize_pass_score` now returns `Option<PhraseScoreSummary>` (the summary this call produced), and `LoopPassCompleted` and end of track feed that to the ladder. Attempts record the engine-reported `telemetry.playback_speed`, so a pass is saved at the speed it ran. `reopen_attempt` restores the attempt's speed. Scoring and leakage samples use `song_duration_sec`; `ex.feed_pitch` keeps `duration_sec`. Controls, with the same accessible names on both frontends: header label `Speed: 70%`, buttons `Slower` and `Faster`, checkbox `Progressive Tempo` (bare percentages already appear in score panels, so the readout carries its prefix).

- [x] Red controller contracts: `speed_command_reaches_audio_port`, `slowed_pass_scores_coverage_in_song_time` (half-sung note at 70% covers ~0.5; it read 0.713 with real-time durations), `progressive_tempo_steps_after_successful_pass` (speed command before `RestartPhrase`; the attempt records 0.7), `progressive_tempo_holds_after_pass_with_no_samples` (fails if the ladder reads `last_score_summary`, checked by mutation), `reopening_attempt_restores_its_speed`, `guided_range_stability_uses_real_time_at_slow_speed` (passes before and after; it guards the real-time hold).
- [x] Guards that never went red: `progressive_tempo_holds_after_interrupted_pass` passed at the stub stage. It holds because the interrupted generation is already finalised before `LoopPassCompleted`, so it does not pin the `incomplete` argument to `next_speed`; `TempoLadder`'s `incomplete_pass_repeats_speed` does. `reference_tone_keeps_pitch_and_real_duration_at_slow_speed` (transport; Review Focus 5) shows the tone is mixed after the shifter, so it stays A3 for 0.5 real seconds at 70%, playing or paused.
- [x] Worker check of the ladder's command sequence: `ladder_step_restart_replays_loop_from_its_start_at_the_new_speed` (`timing_and_queues.rs`) sends `SetPlaybackSpeed(0.8)` then `RestartPhrase` after a 70% loop pass. The loop start is presented at 80%, no stale completion fires, and the restarted pass completes once. It also shows a pre-existing effect of any flush (seek, restart, speed change): the first output callback afterwards only discards stale frames from the full ring, so one callback is silent before the worker refills.
- [x] Red UI: `ui_buttons` practice scenario steps `Slower`/`Faster` and toggles `Progressive Tempo` on egui and GPUI; the shared ImportTransport journey steps the speed, so `ui_compare` covers it.
- [x] Green; run the UI commands below; commit.

## Commands

```bash
cargo test -p rusty-voice-transport
cargo test -p rusty-voice-scoring
cargo test -p rusty-voice-library --test db_contracts
cargo test -p rusty-voice-audio
cargo test -p rusty-voice-fixtures --test prd_acceptance
cargo test -p rusty-voice-desktop --features ui-test --test ui_journeys --locked
cargo test -p rusty-voice-desktop --features "gpui,ui-test" --test ui_buttons --locked
cargo test -p rusty-voice-desktop --features "gpui,ui-test" --test ui_journeys --locked
cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
```

## Remaining hardware and listening validation

Sine-tone tests establish arithmetic, pitch accuracy of the compensation, and timing maths only. They do not establish:

- listening quality of slowed vocals and transient-rich mixes at 50–90% (phasing and smearing are expected from a phase vocoder);
- calibrated timing error at reduced speed on reference hardware (PRD section 9 synchronisation gate, repeated at 70%);
- CPU cost of the always-on shifter at speeds below 100% during a 30-minute session.
