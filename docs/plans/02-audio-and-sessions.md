# Plan 2 — Audio timing and truthful practice sessions

Status: proposed. Requirements: AUD-01–04, PRA-01–04, SCO-01, HIS-01; PRD sections 6–8. Depends on Plan 1's event/controller seams.

## Evidence

In `audio/src/engine.rs`, `open_input_stream` and `open_output_stream` ignore CPAL callback timing information. `run_audio_worker` observes capture counts against rendered song positions before queued samples are presented. The output ring holds roughly 200 ms of stereo data; seek resets the tracker/transport but does not flush that queue. Captured samples receive the current generation only when drained, so buffered old input can be assigned to a new pass. Existing transport replay tests do not exercise these adapter queues.

`rebuild_timing_model` sets several latency components to zero; decoder delay is available in `library/src/decoder.rs` but is not propagated there. Stream setup uses default configs and substitutes 256 frames for unknown buffer sizes. Monitoring forwards input samples without rate conversion. These are integration gaps despite the existing clock/calibration DSP.

`finalize_pass_score` and `show_attempt_history_panel` need a stronger session contract: history matching currently uses only shift and difficulty, and `AttemptRecord` lacks the full preset/calibration snapshot described by the PRD.

## TDD slices

1. **Red:** replay identical audio with different worker delays and queue depths; the pitch-to-song mapping must be unchanged. Simulate independent device drift over ten minutes. **Green:** transfer bounded timestamped capture/output metadata, count frames actually consumed, and anchor to output presentation timestamps. **Refactor:** one timing authority with explicit source frames/rates and documented backend fallback behavior.
2. **Red:** prefill input/output/monitor queues, seek in mid-block, then assert that old audio/trace cannot enter the new generation. Repeat pause, source replacement, loop and reconnect. **Green:** generation-tagged blocks, callback-safe discard/flush protocol, and explicit discontinuity acknowledgments. **Refactor:** share reset logic and preserve preallocated callback storage. Score each loop only after its final captured frames are accounted for, not merely when the worker renders its end.
3. **Red:** mixed 44.1/48 kHz routing, variable buffer sizes, unsupported formats, weak calibration and changed routes. **Green:** negotiate supported configurations, resample monitoring, propagate measured latency components exactly once, and invalidate configuration-specific calibration. **Refactor:** isolate route selection/calibration from CPAL. Account for queued probe/capture data in loopback calibration.
4. **Red:** overflow/disconnect pauses scoring and disables monitoring; reconnect never enables monitoring automatically. Denied input is unscored, valid silent input has zero coverage, and listen-only/count-in/reference tones cannot save scored attempts. **Green:** explicit session states and fault events; mark interrupted attempts incomplete; finalize once on pause/end-of-song/loop. **Refactor:** centralize completion rules instead of view-specific calls.
5. **Red:** attempts from different phrases, melody revisions, profiles, key, difficulty or scoring settings must not appear as comparable. Restart must restore the exact reference and preset snapshot. **Green:** migrate attempt schema, capture immutable settings and calibration provenance, expose a comparison predicate and reopen/delete operations. **Refactor:** share these contracts between storage and views; retain summary metrics only.

Targeted commands: `cargo test -p rusty-voice-audio -p rusty-voice-transport -p rusty-voice-scoring`, desktop/library controller tests, and fixtures replay tests; then workspace checks.

Acceptance: fake-device replay asserts no stale audio or scores across transitions, callback transfer performs no allocations/locks/I/O, and settings survive DB reopen. Instrument callback helpers in a controlled harness outside production callbacks. Real release gates still require p95 trace latency ≤100 ms, p95 calibrated error ≤30 ms across ten minutes, and a 30-minute wired session without dropouts on documented PRD hardware. Test Bluetooth separately; report underruns, overruns, rates and buffers.
