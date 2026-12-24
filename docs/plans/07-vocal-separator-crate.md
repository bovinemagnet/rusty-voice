# Plan 7 — Standalone vocal separator crate

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

Status: implemented and merged to `main` in PR #1 (15 December 2026); evidence gates BLOCKED (see Evidence). Requirements: ANA-01, ANA-02 (separation quality feeds evidence states), PRA-02 (reduced-vocal stems), LIB-03 (cancellation), PRD §7.3 (alignment counted once), §8 (local inference, offline model installation, privacy), §9 (file compatibility, responsiveness), §11 (licence review). Depends on nothing; it refines Plan 3 slice 1 by giving the separator its own crate and evaluation. Melody, key and note detection stay in `analysis`.

**Goal:** Create `crates/separator` (`rusty-voice-separator`), a leaf crate whose only job is to separate the vocal from the accompaniment in WAV, FLAC and MP3 sources. It must run both as part of the app and later as an independent module.

**Architecture:** Move today's `VocalSeparator` contract and `SpectralCenterVocalSeparator` out of `analysis` unchanged, and re-export them from there so no consumer moves. Behind that contract, add a model-agnostic segment engine (resampling, normalisation, overlapping segments, overlap-add, exact-length output) that drives a `ModelRunner`. One implementation of `ModelRunner` runs a local ONNX model through `ort`, behind an opt-in feature. Choosing the shipped backend is an evaluation and licence gate, not an engineering default.

**Tech Stack:** Rust 1.100.1 (edition 2024), `rustfft`, `symphonia` (feature `files`), `rubato` (resampling), `serde`/`serde_json` + `sha2` (model manifest), `ort =2.0.0-rc.15` (feature `onnx`, ONNX Runtime 1.31), `hound` (WAV writing in examples only).

**Spec:** [`docs/prd/RustyVoice-PRD.md`](../prd/RustyVoice-PRD.md); [Plan 3](03-analysis-and-library.md) slice 1.

## What already exists (audited 15 December 2026)

| Present | Where | Gap this plan closes |
| --- | --- | --- |
| `VocalSeparator` trait, `SeparatedStems`, `SeparationError { Cancelled, Backend }` | `crates/analysis/src/separator.rs` | Lives inside `analysis`. The infallible `separate_stereo` (used only by its own test) cannot represent a model failing to load. There is no progress reporting. |
| `SpectralCenterVocalSeparator` ("spectral-center-v1"): mid/side STFT (2048/512 Hann), 80 Hz–4.8 kHz weighting, cancellation every 16 hops | same file, one unit test | Only a stereo-centre cue. Dual-mono sources (`library/src/decoder.rs:295-296` pushes each mono sample to both channels) give no separation. Centred instruments leak into the vocal. |
| Injection point `SongAnalyzer::new(Box<dyn VocalSeparator>, …)` | `crates/analysis/src/melody.rs:108` | None; keep. `center_dominance_hop_frames` may be empty: `melody.rs:379-382` reads `arr.get(idx).unwrap_or(1.0)` with `sep_hop.max(1)`, so model backends returning an empty array disable the centre gate rather than panic. |
| Stem cache keyed on content hash and `algorithm_version` | `crates/library/src/cache.rs:83-185` | The version string must also encode the model weights and settings. |
| Exact-length check on cached stems | `crates/desktop/src/controller.rs:842` | Every backend must return the source frame count. |
| Symphonia decoding (WAV/FLAC/MP3 → stereo f32, decoder padding) | `crates/library/src/decoder.rs` | A leaf crate cannot use it. The separator needs its own file front-end. |
| Melody/range corpus metrics and `eval_corpus` | `crates/analysis/src/eval.rs`, `crates/fixtures` | There is no separation-quality metric (SDR) and no reference-stem manifest. |
| ONNX, model loading, resampling inside separation | — | Not present anywhere in the workspace. |

## Research summary and decision

**Techniques.**
- *Classical, no training:*
  - stereo-centre extraction (current)
  - REPET/REPET-SIM (repeating background versus non-repeating voice)
  - median-filter HPSS
  - NMF
  - Kernel Additive Modelling, which unifies REPET and HPSS

  None of these needs model weights, but deep learning now leads separation quality.
- *Neural models:*
  - HTDemucs v4, a hybrid waveform/spectrogram transformer. Its README reports 9.0 dB overall SDR on MUSDB18-HQ, at 44.1 kHz.
  - BS-RoFormer and Mel-Band RoFormer. The Mel-Band RoFormer paper reports about 11.2 dB vocal SDR against 10.8 dB for BS-RoFormer (figures from a search summary, not checked against the paper's table).
  - MDX-Net (UVR "Kim Vocal 2").
  - Spleeter.
  - Open-Unmix.

**Rust landscape (checked against primary pages where noted):**
- **`stem-splitter-core` 1.2.0** (MIT/Apache-2.0)
  - Runs HTDemucs on `ort` and decodes with Symphonia.
  - Downloads its model from Hugging Face on first use, which conflicts with PRD §8's explicit offline installation.
  - Writes 16-bit WAV files and has no documented cancellation.
- **`charon-audio`** (MIT/Apache-2.0, git only)
  - The 0.1.0 release on crates.io is a yanked placeholder.
  - The current version on git runs HTDemucs through `ort`, with STFT and overlap-add done in Rust.
  - Never downloads weights.
- **`demucs-rs`** (Apache-2.0)
  - A native HTDemucs in Burn on wgpu (Metal, Vulkan, WebGPU).
  - Fetches weights on first use and documents no CPU backend; PRD §9 requires a CPU-only path.
- **`sevagh/demucs.onnx`** (MIT, C++)
  - The reference HTDemucs export.
  - STFT/iSTFT cannot be exported to ONNX, so they run in host code.
- **`ort` 2.0.0-rc.15** wraps ONNX Runtime 1.31. It is still a release candidate.
- **`tract`** is pure Rust; its performance on transformer separation models is unmeasured.

**Weight licences are the binding constraint.**
- Demucs code is MIT and its repository has been archived since 1 January 2025.
- The Demucs author has stated that its weights are "provided only for scientific purposes" (demucs issue #327, quoted by charon-audio). MUSDB18 training data is for research use.
- RoFormer and UVR weight licences are unstated or disputed, according to Hugging Face model cards and re-host notes found by search. Their MIT labels on re-hosts reflect the re-hoster's position.
- Open-Unmix `umxl` is CC BY-NC-SA 4.0.
- Spleeter's paper states that its models are MIT, but the maintainers have not confirmed this.

**Decision.**
- Write our own crate rather than depending on any of these, but use them as parity references. None offers in-process cancellation plus an exact-length contract and no network access, all on a CPU path.
- Keep the spectral separator as the CPU fallback that needs no licence.
- Make the neural path model-agnostic and supplied by the user. The crate never bundles or downloads weights, and loads only a local file whose SHA-256 matches a manifest.
- HTDemucs is the first adapter because it has the most open reference implementations for parity, not because its weights are cleared for release.
- Defer `tract`, Burn, REPET/HPSS and RoFormer adapters until evaluation shows a need. Each would plug in as another `ModelRunner` or `VocalSeparator`.

## Decisions to confirm before Task 4

1. **File decoding is duplicated deliberately.**
   - The crate's `files` feature has its own Symphonia front-end so it stands alone.
   - Inside the app, `library` keeps decoding and passes PCM, so decoder padding is counted once (§7.3).
   - The alternative, where `library` calls the separator's decoder, couples the two crates and is not proposed.
2. **Dual-mono input to the spectral backend** keeps its current behaviour (no separation; the vocal-band mix is returned). Changing it to `SeparationError::Unsupported` would make mono tracks fail analysis. Decide separately once there is evidence from the corpus.
3. **Package name** keeps the workspace `rusty-voice-` prefix. Renaming happens when the crate is extracted.
4. **Mono vocal stem.** `SeparatedStems` keeps `vocal_mono`, and accompaniment is the mixture minus that mono vocal. Any stereo width of the vocal (doubles, reverb) stays in the accompaniment, which also lowers accompaniment SDR in Task 7. The alternative is an optional `vocal_stereo` field, which touches `library/cache.rs` and the desktop mixer; it is not proposed until listening tests show a need.

## Global Constraints

- The crate has no `rusty-voice-*` dependency, normal or dev. It is licensed `MIT OR Apache-2.0`, edition 2024, toolchain 1.100.1.
- Default features: `files` only. `onnx` is opt-in. `cargo build/test --workspace --locked` needs no network at run time, no native ONNX Runtime and no model file.
- `ort` uses no build-time download: `default-features = false` with `load-dynamic`. The runtime library path comes from the model manifest or `ORT_DYLIB_PATH`. These feature and variable names come from earlier `ort` releases and are unverified for rc.15; Task 6 step 0 confirms them.
- No weights are bundled, downloaded or fetched. Model tests are `#[ignore]` and read `RUSTY_VOICE_SEPARATOR_MANIFEST`. A missing model reports blocked, never pass.
- Output contract for every backend:
  - same sample rate and frame count as the input
  - zero net time offset
  - all values finite
  - `accompaniment_stereo[2i+c] == input[2i+c] - vocal_mono[i]` within 1e-5, so a vocal gain of 1 reproduces the original
- `algorithm_version` format for model backends: `"{manifest.id}+w{first 8 hex of sha256}+ov{overlap}+ort{runtime version}"`, for example `htdemucs-4s+w1a2b3c4d+ov0.25+ort1.31` (extended in [Plan 19](19-saved-data-keys.md)). The spectral backend keeps `"spectral-center-v1"`.
- Never run separation on audio callback threads. Cancellation is checked at least once per model segment and every 16 STFT hops.
- Use British spelling in docs and messages. Use requirement IDs in commit messages where relevant.

## Review Focus

1. **Digital silence or a near-silent intro.** HTDemucs normalises by the mixture's standard deviation, and a zero std must not produce NaN. Expect finite all-zero vocals. Tests: Task 4 `silent_input_yields_finite_zero_stems`, Task 6 `normalise_guards_zero_std`.
2. **48 kHz (and 22.05/96 kHz) sources into a 44.1 kHz model.** Expect the exact source length and an impulse at the same frame. Test: Task 4 `resampled_impulse_keeps_frame_position`.
3. **Mono files.** The front-end upmixes them to dual-mono, and the model backend still separates. Test: Task 5 `mono_wav_upmixes_to_identical_channels`. The `separate_file` test checks that L equals R before separation.
4. **MP3 encoder delay/padding.** A 1 s, 44 100-frame tone must decode to exactly 44 100 frames, not with about 1 105 extra. Test: Task 5 `mp3_gapless_length_matches_source`.
5. **A present but wrong model.** A truncated file, hash mismatch, wrong I/O names or shape, or different sample rate must give a typed error, never a panic. Tests: Task 6 `hash_mismatch_is_rejected_before_load`, `manifest_io_mismatch_is_typed_error`.

---

### Task 1: Characterise the current separator before moving it

**Files:**
- Modify: `crates/analysis/src/separator.rs` (test module only)

**Interfaces:** Consumes the existing `VocalSeparator` and `SpectralCenterVocalSeparator`. Produces tests that move unchanged in Task 2.

- [x] **Step 1: Add characterisation tests** (they must pass on current code; this is not a red step):
  - `output_lengths_match_input_at_44100_and_48000`: 3.0 s of stereo noise at each rate; `vocal_mono.len() == frames` and `accompaniment_stereo.len() == 2 * frames`.
  - `accompaniment_is_input_minus_vocal`: the per-sample check above, within 1e-5.
  - `empty_input_returns_empty_stems`: `vocal_mono.is_empty()`, `algorithm_version == "spectral-center-v1"`.
  - `preset_cancel_flag_returns_cancelled`: a flag set before the call gives `Err(SeparationError::Cancelled)`.
  - `dual_mono_input_returns_band_limited_mix`: pins today's behaviour (decision 2). Assert the RMS of the vocal is at least 0.5 of the in-band mono RMS.
- [x] **Step 2: Run** `cargo test -p rusty-voice-analysis separator`. Expected: all pass. If one fails, record the actual behaviour in the test and its name rather than "fixing" it.
- [x] **Step 3: Commit** `Characterise spectral vocal separator before extraction`.

### Task 2: Extract `rusty-voice-separator` and make the trait fallible with progress

**Files:**
- Create: `crates/separator/Cargo.toml`, `crates/separator/src/lib.rs`, `crates/separator/src/spectral.rs` (moved code and tests)
- Modify: workspace `Cargo.toml` (member and `rusty-voice-separator` workspace dependency); `crates/analysis/Cargo.toml`; `crates/analysis/src/lib.rs` and `melody.rs` (re-export and call site); delete `crates/analysis/src/separator.rs`
- Modify docs: `README.md` crate list, `AGENTS.md` project-structure line

**Interfaces — Produces:**

```rust
pub enum SeparationError { Cancelled, Backend(String), InvalidInput(String) }
pub struct SeparatedStems { /* fields unchanged */ }
pub trait VocalSeparator: Send + Sync {
    fn algorithm_version(&self) -> &str;
    fn separate_stereo(
        &self,
        stereo_interleaved: &[f32],
        sample_rate_hz: u32,
        cancel_flag: &AtomicBool,
        on_progress: &mut dyn FnMut(f32), // 0.0..=1.0, non-decreasing
    ) -> Result<SeparatedStems, SeparationError>;
}
pub struct SpectralCenterVocalSeparator; // ALGORITHM_VERSION unchanged
```

`analysis` re-exports all four names, so `library/cache.rs`, `desktop/worker.rs`, `library/tests/db_contracts.rs` and `fixtures` do not change. Odd-length interleaved input gives `InvalidInput`.

- [x] **Step 1: Red.** In `spectral.rs`, add tests `odd_length_interleaved_is_invalid_input` and `progress_is_monotonic_and_ends_at_one`. In `analysis` (`melody.rs` tests), add `full_mix_with_empty_center_dominance_still_tracks`: a stub `VocalSeparator` returns the mono mix as the vocal, an empty dominance array and `hop_size` 512, and a sung 220 Hz tone still produces voiced frames. Run `cargo test -p rusty-voice-separator`. Expected: compile failure, because the new signature does not exist yet.
- [x] **Step 2: Green.**
  - Move the code and Task 1 tests.
  - Replace the old `separate_stereo` and `separate_stereo_cancellable` pair with the single fallible method.
  - Report progress every 16 hops.
  - In `melody.rs:174`, map separator progress into the existing 0.05–0.35 band: `0.05 + 0.30 * p`.
- [x] **Step 3: Refactor.** Keep the re-export list in one `pub use` in `analysis/src/lib.rs`, have `melody.rs` import from the separator crate through it, and keep the moved tests unchanged.
- [x] **Step 4: Verify** `cargo test --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo fmt --all -- --check`. Expected: every pre-existing test passes unchanged, and `cargo tree -p rusty-voice-separator` shows no `rusty-voice-*` dependency.
- [x] **Step 5: Commit** `Extract vocal separator into standalone crate (ANA-01)`.

### Task 3: Separation quality metrics

**Files:** Create `crates/separator/src/metrics.rs`.

**Interfaces — Produces:**
- `pub fn sdr_db(reference: &[f32], estimate: &[f32]) -> f64`: `10·log10((Σs² + 1e-7) / (Σ(s−ŝ)² + 1e-7))`, the MDX/MUSDB "new SDR".
- `pub fn chunked_median_sdr_db(reference: &[f32], estimate: &[f32], chunk_frames: usize) -> Option<f64>`: the median over chunks, skipping chunks whose reference is all zero. Returns `None` if every chunk is silent.

- [x] **Step 1: Red.** Tests with hand-computed values:
  - `half_gain_estimate_is_6_02_db`: reference `[1,0,1,0]`, estimate `[0.5,0,0.5,0]`; expect `6.0206 ± 1e-3`.
  - `identical_signals_give_large_finite_sdr`: greater than 60 and finite.
  - `silent_reference_chunks_are_skipped`: two chunks, the first silent; the result equals the second chunk's SDR.
  - `all_silent_reference_is_none`.
  - `length_mismatch_panics`: use `#[should_panic]` with `assert_eq!`, not `debug_assert!`.
- [x] **Step 2: Run** `cargo test -p rusty-voice-separator metrics`. Expected: fails (unresolved functions).
- [x] **Step 3: Green.** Implement in f64 accumulation.
- [x] **Step 4: Run again.** Expected: pass.
- [x] **Step 5: Commit** `Add separation SDR metrics`.

### Task 4: Model-agnostic segment engine (no ONNX)

**Files:**
- Create: `crates/separator/src/engine.rs`, `crates/separator/src/resample.rs`
- Modify: `crates/separator/Cargo.toml` (add `rubato` via `cargo add`; record the exact version in the commit message)

**Interfaces — Produces:**

```rust
pub trait ModelRunner: Send + Sync {
    fn model_sample_rate_hz(&self) -> u32;
    fn segment_frames(&self) -> usize;
    /// Planar normalised stereo in, planar stereo vocal estimate out, both `segment_frames` long.
    fn run_segment(&self, left: &[f32], right: &[f32]) -> Result<(Vec<f32>, Vec<f32>), SeparationError>;
}
pub struct SegmentEngine<R: ModelRunner> { /* runner, overlap: f32, version: String */ }
impl<R: ModelRunner> SegmentEngine<R> { pub fn new(runner: R, overlap: f32, version: String) -> Self; }
impl<R: ModelRunner> VocalSeparator for SegmentEngine<R> { /* … */ }
pub(crate) fn resample_planar(input: &[f32], from_hz: u32, to_hz: u32, out_frames: usize) -> Vec<f32>; // delay-compensated
```

Pipeline:
1. Split the input into planar channels.
2. Resample to the model rate if it differs.
3. Normalise by the mean and std of the mono mixture; if std < 1e-8, use std = 1.
4. Pad and cut segments with `overlap` (0.25 default) and linear crossfade weights.
5. Check cancel before each `run_segment`.
6. Overlap-add with weight normalisation.
7. Denormalise, resample back, and trim to the source frame count.
8. Compute `vocal_mono = (vL+vR)/2`; derive accompaniment from the mixture as in Global Constraints.
9. Leave `center_dominance_hop_frames` empty and set `hop_size` to 512.

Progress equals completed segments divided by total segments.

- [x] **Step 1: Red.** Fakes live in `engine.rs` tests: `IdentityRunner` (returns its input) and `CountingRunner` (sets the cancel flag on call 2). Tests:
  - `identity_runner_returns_mono_mixture_as_vocal` (44.1 kHz; within 1e-4)
  - `crossfade_preserves_constant_signal_across_boundaries` (constant 0.25 over 3.5 segments; within 1e-4)
  - `resampled_impulse_keeps_frame_position` (48 kHz input, 44.1 kHz runner; the peak frame stays the same, ±0, and the length matches)
  - `input_shorter_than_one_segment_keeps_length` (100 frames)
  - `silent_input_yields_finite_zero_stems`
  - `cancel_between_segments_stops_after_second_call` (`Err(Cancelled)`, exactly two calls)
  - `progress_reaches_one_once`
  - `runner_error_propagates_as_backend_error`
- [x] **Step 2: Run** `cargo test -p rusty-voice-separator engine`. Expected: fails (types missing).
- [x] **Step 3: Green.** Implement. Use `rubato`'s `output_delay()` for delay compensation.
- [x] **Step 4: Refactor.** Keep segmentation weights, normalisation and resampling as separate pure functions so later runners reuse them; no allocation per sample inside the overlap-add loop.
- [x] **Step 5: Run again,** then the workspace checks. Expected: pass.
- [x] **Step 6: Commit** `Add model-agnostic segment separation engine (PRD 7.3)`.

### Task 5: File front-end and CLI (`files` feature)

**Files:**
- Create: `crates/separator/src/files.rs`, `crates/separator/examples/separate.rs`, `crates/separator/tests/files.rs`, `crates/separator/tests/data/tone_a4_44k1_cbr128.mp3`, `crates/separator/tests/data/PROVENANCE.md`
- Modify: `Cargo.toml` features (`default = ["files"]`, `files = ["dep:symphonia"]`); `hound` is a dev-dependency

**Interfaces — Produces:**
- `pub struct DecodedSource { pub sample_rate_hz: u32, pub source_channels: u16, pub stereo_interleaved: Vec<f32> }`
- `pub fn decode_file(path: &Path, cancel_flag: &AtomicBool) -> Result<DecodedSource, SeparationError>`. Supports WAV, FLAC and MP3 only, with Symphonia gapless enabled. Mono is upmixed to identical L/R. More than two channels gives `InvalidInput`.
- `pub fn separate_file(path: &Path, separator: &dyn VocalSeparator, cancel_flag: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<SeparatedStems, SeparationError>`.
- Add the error variant `SeparationError::Decode(String)` for unreadable, corrupt or unsupported files.
- CLI: `cargo run -p rusty-voice-separator --example separate -- <input> <out-dir>` writes `vocals.wav` (mono f32) and `accompaniment.wav` (stereo f32) with the spectral backend. It refuses an output directory containing the input. Task 6 adds `--model`.

- [x] **Step 1: Create the MP3 fixture.**
  - Run `ffmpeg -f lavfi -i "sine=frequency=440:duration=1" -ar 44100 -ac 2 -b:a 128k crates/separator/tests/data/tone_a4_44k1_cbr128.mp3`.
  - Record the command, its SHA-256 and "self-generated, no third-party rights" in `PROVENANCE.md`.
  - WAV and FLAC fixtures are written in the tests, copying the byte writers from `crates/library/tests/codec_matrix.rs`.
- [x] **Step 2: Red.** Tests:
  - `wav_16_and_24_bit_decode_at_44100_and_48000`
  - `flac_stereo_decodes_exact_frames`
  - `mono_wav_upmixes_to_identical_channels`
  - `mp3_gapless_length_matches_source` (exactly 44 100 frames)
  - `corrupt_file_is_decode_error`
  - `ogg_extension_is_rejected`
  - `source_bytes_unchanged_after_separate_file` (SHA-256 before and after)
- [x] **Step 3: Run** `cargo test -p rusty-voice-separator --test files`. Expected: fails.
- [x] **Step 4: Green.** Implement. If gapless trimming leaves the MP3 test off by a fixed count, report it; do not loosen the assertion without recording the corrected contract.
- [x] **Step 5: Refactor.** Share one Symphonia probe/decode loop for all three formats; keep format checks in a single `supported_extension` function.
- [x] **Step 6: Run again,** plus the CLI on the fixture. Expected: pass, and two WAVs written.
- [x] **Step 7: Commit** `Add WAV/FLAC/MP3 front-end and separate CLI (LIB-01, ANA-01)`.

### Task 6: ONNX backend and HTDemucs adapter (`onnx` feature)

**Files:**
- Create: `crates/separator/src/manifest.rs`, `crates/separator/src/stft.rs`, `crates/separator/src/onnx.rs`, `crates/separator/tests/model_parity.rs`
- Modify: `crates/separator/examples/separate.rs` (add `--model <manifest.json>`; without the `onnx` feature it exits 2 with "blocked: built without the onnx feature", never silently using the spectral backend)
- Modify: `Cargo.toml` (add `serde`, `serde_json` and `sha2` as regular workspace dependencies so manifests and Task 7 corpora parse without ONNX; `onnx = ["dep:ort"]`; `ort = { version = "=2.0.0-rc.15", default-features = false, features = ["load-dynamic"] }`; confirm the feature names against docs.rs for that exact version before committing); `.github/workflows/ci.yml` (add `cargo clippy -p rusty-voice-separator --features onnx --all-targets --locked -- -D warnings` and the matching `cargo test`)

**Interfaces — Produces:**

```rust
#[derive(Deserialize)] pub struct ModelManifest {
    pub schema_version: u32, pub id: String, pub family: ModelFamily, pub file: PathBuf,
    pub sha256: String, pub licence: String, pub licence_url: String, pub provenance: String,
    pub sample_rate_hz: u32, pub segment_frames: usize, pub overlap: f32, pub vocals_source_index: usize,
    pub input_names: Vec<String>, pub output_names: Vec<String>, pub ort_dylib: Option<PathBuf>,
}
#[derive(Deserialize)] pub enum ModelFamily { HtDemucsHybrid }
pub fn load_manifest(path: &Path) -> Result<ModelManifest, SeparationError>;
pub fn load_onnx_separator(manifest: &ModelManifest) -> Result<SegmentEngine<OnnxRunner>, SeparationError>;
pub(crate) fn stft(x: &[f32], n_fft: usize, hop: usize) -> Vec<Vec<Complex<f32>>>; // and istft
pub(crate) fn normalise(mix_mono: &[f32]) -> (f32 /*mean*/, f32 /*std, ≥1e-8 guarded*/);
```

- Add the error variant `SeparationError::ModelUnavailable(String)`. Use it for a missing file or runtime, a hash mismatch, and I/O names or shapes that differ from the session.
- The HTDemucs pre- and post-processing must replicate `demucs/htdemucs.py` `_spec`/`_ispec`/`_magnitude`/`_mask` for the export (n_fft 4096, hop 1024, complex-as-channels). The output is the time branch plus the iSTFT of the frequency branch.
- Use `sevagh/demucs.onnx` (C++) and `charon-audio` (Rust) as cross-checks.

- [x] **Step 0: Confirm `ort` facts** on docs.rs for `=2.0.0-rc.15`: the feature names (`load-dynamic`, and what `default-features = false` removes), the dynamic-library variable, and whether `Session::run` takes `&mut self`. If it does, `OnnxRunner` holds `Mutex<Session>`; segments run sequentially, so there is no contention. Record the answers in the commit message.
- [x] **Step 1: Red** (deterministic, no model):
  - `stft_istft_round_trip_is_exact` (within 1e-5 on noise, matching the demucs padding convention)
  - `normalise_guards_zero_std`
  - `hash_mismatch_is_rejected_before_load` (temporary file with wrong bytes; `ModelUnavailable`, and the session is never created)
  - `missing_model_file_is_model_unavailable`
  - `manifest_requires_licence_and_provenance` (empty strings are rejected)
  - `version_string_encodes_weights_and_overlap`
  - `manifest_id_rejects_path_characters` (the id flows into `algorithm_version` and the stem-cache file name; only `^[a-z0-9-]{1,48}$` is accepted)
- [x] **Step 2: Run** `cargo test -p rusty-voice-separator --features onnx`. Expected: fails. (`stft`, `normalise` and `manifest` are not feature-gated; only `onnx.rs` is.)
- [x] **Step 3: Green.** Implement the manifest, STFT, normalisation and `OnnxRunner`. Compare session input and output metadata with the manifest at load time and give `manifest_io_mismatch_is_typed_error`.
- [x] **Step 4: Add the ignored parity test** `htdemucs_matches_reference_output`.
  - With `RUSTY_VOICE_SEPARATOR_MANIFEST` and `RUSTY_VOICE_SEPARATOR_REFERENCE` set, separate a 10 s rights-cleared clip.
  - Produce the reference once with upstream PyTorch demucs and the same weights: `demucs -n htdemucs --shifts 0 --overlap 0.25 --float32 --two-stems vocals clip.wav`. `--shifts 0` disables the random time shift; the segment length must equal the manifest's `segment_frames`.
  - Assert `sdr_db(reference_vocals, ours) >= 40.0`. The 40 dB threshold is provisional; record the measured value and tighten or justify it.
  - The reference files stay outside the repository; record their hashes in the test docs.
- [x] **Step 4b: Refactor.** Keep HTDemucs-specific spectrogram packing inside `onnx.rs` behind `ModelFamily::HtDemucsHybrid`, so a later family adds a match arm rather than touching the engine.
- [ ] **Step 5: Run** the deterministic suite, then `RUSTY_VOICE_SEPARATOR_MANIFEST=… cargo test -p rusty-voice-separator --features onnx -- --ignored --nocapture` on the macOS arm64 machine. Expected: deterministic tests pass. Report the parity test as passed with the SDR value, or as blocked. **BLOCKED:** the deterministic suite passes; the parity run could not execute (no model, ONNX Runtime library or upstream demucs reference). See Evidence.
- [x] **Step 6: Commit** `Add opt-in ONNX separator with HTDemucs adapter (ANA-01, PRD 8)`.

### Task 7: Separation evaluation and backend selection evidence

**Files:**
- Create: `crates/separator/src/corpus.rs`, `crates/separator/examples/eval_separation.rs`
- Modify: `crates/fixtures/Cargo.toml` (depend on `rusty-voice-separator`; add feature `separator-onnx = ["rusty-voice-separator/onnx"]`); `crates/fixtures/examples/eval_corpus.rs` and `crates/fixtures/src/corpus_eval.rs` (optional `--separator-model <manifest.json>`, so the downstream melody gates run with either backend; without `separator-onnx` the flag exits 2 as blocked); `packaging/README.md` gate list

**Interfaces — Produces:**
- `SeparationCorpusManifest { schema_version, description, tracks: Vec<SeparationTrack> }`
- `SeparationTrack { id, singer_id, mixture_rel_path, vocals_rel_path, mixture_sha256, vocals_sha256, licence, provenance, split: Tuning|Evaluation, style }`
- `eval_separation <corpus.json> [--model <manifest.json>]` prints JSON per track and in aggregate: vocal and accompaniment `chunked_median_sdr_db` (1 s chunks), wall time and real-time factor, the backend `algorithm_version`, and the runtime OS/CPU.

- [x] **Step 1: Red.** Tests:
  - `empty_corpus_exits_with_code_2`
  - `missing_asset_is_reported_not_skipped`
  - `hash_mismatch_fails_track`
  - `evaluation_split_only_in_aggregate`
  - `identity_vocal_reference_scores_high` (synthetic WAVs with mixture = vocal give SDR > 60)
- [x] **Step 2: Run,** then implement until green; also add the fixtures flag and its contract test (`unknown_separator_manifest_fails_fast`).
- [ ] **Step 3: Record evidence.** **BLOCKED:** no corpus, model or reference machine was available; the gaps and the commands to close them are recorded under Evidence.
  - On each PRD reference machine, run both backends on the held-out split.
  - Measure peak memory with `/usr/bin/time -l` (macOS) or `/usr/bin/time -v` (Linux) for a 4-minute track.
  - Write the results, the weight licence position and the model size into `docs/plans/07-vocal-separator-crate.md` under "Evidence".
- [x] **Step 4: Refactor.** Share the SHA-256 and missing-asset checks with `ModelManifest` loading rather than duplicating them.
- [x] **Step 5: Commit** `Add separation corpus evaluation (PRD 9)`.

## Backend selection gate (decision, not code)

A model backend becomes the app default only when all four of these hold:
1. The weight licence permits the intended distribution (bundled, or user-installed), confirmed from a primary source.
2. Downstream mixed-song melody and false-target gates (PRD §9, through `eval_corpus --separator-model`) improve over `spectral-center-v1` on the held-out split.
3. Median vocal SDR improves on the same split.
4. CPU-only time and peak memory for a 4-minute track are recorded on every reference machine.

Otherwise ship the spectral backend and offer the model as an optional local install, which PRD §8 permits. If no weights clear licensing, options are:
- training on a rights-cleared multitrack set, which is a separate plan
- REPET-SIM/HPSS added as another `VocalSeparator`

## Test seams

- `VocalSeparator` (injected into `SongAnalyzer`) and `ModelRunner` (fake runners) let every engine, cancellation and alignment test run without a model or ONNX Runtime.
- The cancel flag (`&AtomicBool`) and the progress callback are parameters, so tests drive them deterministically without sleeps.
- The model is reached only through a manifest path (`RUSTY_VOICE_SEPARATOR_MANIFEST`), so model tests are opt-in and report blocked when it is absent.
- Files are reached only through `decode_file`/`separate_file`, tested on temporary directories.

## Done means

- `rusty-voice-separator` builds and tests on its own with no `rusty-voice-*` dependency.
- `analysis`, `library`, `desktop` and `fixtures` pass unchanged through the re-exports.
- WAV, FLAC and MP3 decode to exact lengths, and separation returns exact-length, zero-offset, finite stems at 44.1 and 48 kHz.
- Malformed models and files give typed errors.
- The ONNX parity test has executed evidence on at least one reference machine, or is recorded as blocked.
- `eval_separation` and `eval_corpus --separator-model` have produced recorded results for both backends.
- The backend selection gate below has a written decision.

## Evidence

Recorded after Task 7 (15 December 2026). Nothing below is a measurement of separation quality: no rights-cleared corpus with aligned isolated vocals, no model, no ONNX Runtime library and no PRD reference machine was available when the code landed.

| Item | Status | Detail |
|---|---|---|
| Separation SDR on the held-out split | BLOCKED | No rights-cleared corpus with aligned vocals. Run `eval_separation` per backend once one exists. |
| Model parity with upstream demucs (Task 6 parity test, 40 dB) | BLOCKED | No model, ONNX Runtime or upstream demucs reference available. |
| CPU time and peak memory, 4-minute track, per reference machine | BLOCKED | Commands below; nothing recorded for the Mac mini M4, Windows x64 or Linux x86-64. |
| Downstream melody and false-target gates with `eval_corpus --separator-model` | BLOCKED | Needs the corpus, a model and the `separator-onnx` feature. |
| Weight licence | Unresolved | That the Demucs author released the HTDemucs weights "for scientific purposes" is reported (demucs issue #327, via charon-audio README); unconfirmed from a primary source. That is not a distribution licence. No model is adopted and none is bundled. |
| Model size | Not recorded | No model adopted. |

**Known parity risk.** The segment engine cross-fades overlapping segments linearly and zero-pads the last segment. Upstream demucs `apply_model` uses triangular weighting. If a real parity run falls below 40 dB, the fix is localised in the engine's `segment_weights`.

**Commands to run on each reference machine** (4-minute track, release build). Build first, then time the built binaries directly: wrapping `cargo run` in `time` measures Cargo as well as the program.

```bash
cargo build --release -p rusty-voice-separator --features onnx --examples
# App-like peak memory: one 4-minute track through `separate`.
# macOS: peak resident set size is "maximum resident set size" (bytes)
/usr/bin/time -l target/release/examples/separate --model model.json song.flac out-model/
/usr/bin/time -l target/release/examples/separate song.flac out-spectral/
# Linux: peak is "Maximum resident set size (kbytes)"
/usr/bin/time -v target/release/examples/separate --model model.json song.flac out-model/
# SDR, wall time and real-time factor per backend. Its peak memory is not
# app-like: eval_separation also holds the reference stems.
target/release/examples/eval_separation corpus.json --model model.json > report-model.json
target/release/examples/eval_separation corpus.json > report-spectral.json
# Downstream gates per backend
cargo run --release -p rusty-voice-fixtures --example eval_corpus -- mixed.json --check-gates
cargo run --release -p rusty-voice-fixtures --features separator-onnx --example eval_corpus -- \
  mixed.json --check-gates --separator-model model.json
```

The report carries wall time, real-time factor, the backend `algorithm_version` and the runtime OS and CPU. Its wall time covers separation only and excludes model load and decoding. Peak memory is not measured in code; take it from `time` on `separate`, run once for a 4-minute track on its own, because `time` covers the whole process.

**Smoke test, not evidence.** `eval_separation` was run end to end on the spectral backend against a four-second synthetic corpus (a 220 Hz sine as the vocal plus a 660 Hz sine as accompaniment, two tracks, one per split) generated in a scratch directory. It proved the CLI, hashing, decoding, per-track output and the evaluation-only aggregate work. Its SDR figures describe a synthetic sine, not singing, and must not be cited. Empty corpora and `--model` without the `onnx` feature exit with code 2.

**Backend decision.** `spectral-center-v1` remains the default. No model backend meets the selection gate: licence, downstream gates, SDR improvement and per-machine CPU and memory are all unestablished. The ONNX backend stays an opt-in feature, and the model an optional local install under PRD §8, until all four gate conditions are met on recorded evidence.

## Follow-on work (not in this plan)

Wiring a configured model into `desktop` (settings, availability message under PRA-02, background loading) and making `library` choose a backend per analysis. Plan 3 slices 2 and 4 already own cancellation and the publication paths.

Done in [Plan 19](19-saved-data-keys.md): before that desktop wiring, `algorithm_version` must also encode `vocals_source_index`, `sample_rate_hz` and `segment_frames`, and a reliable runtime version rather than `unknown`. The original format string under-specified the cache key, so cached stems would not have been invalidated when those manifest fields or the runtime change.

## Commands

```bash
cargo test -p rusty-voice-separator                     # deterministic, default features
cargo test -p rusty-voice-separator --features onnx     # no model or runtime needed
RUSTY_VOICE_SEPARATOR_MANIFEST=/abs/model.json ORT_DYLIB_PATH=/abs/libonnxruntime.dylib \
  cargo test -p rusty-voice-separator --features onnx -- --ignored --nocapture
cargo run --release -p rusty-voice-separator [--features onnx] --example separate -- [--model model.json] song.flac out/
cargo run --release -p rusty-voice-separator --features onnx --example eval_separation -- corpus.json --model model.json
cargo test --workspace --locked && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo fmt --all -- --check
```

## Remaining hardware and corpus validation

- **Not established by synthetic tests:**
  - separation quality on real mixes
  - parity with upstream weights
  - CPU time and memory on the Mac mini M4, Windows x64 and Linux x86-64
  - dynamic loading of ONNX Runtime on each OS
  - weight licensing
- **Corpus:** the evaluation corpus needs aligned isolated vocals with rights and provenance, singer-disjoint from the tuning set. MUSDB18-HQ may be used only for internal research comparison under its terms.

## Sources

- [Demucs (archived), MIT, 9.0 dB SDR](https://github.com/facebookresearch/demucs)
- [Hugging Face discussion on HTDemucs weight licence](https://huggingface.co/adefossez/HTDemucs/discussions/1)
- [sevagh/demucs.onnx](https://github.com/sevagh/demucs.onnx)
- [charon-audio](https://github.com/Valkyra-Labs/charon-audio)
- [stem-splitter-core](https://docs.rs/crate/stem-splitter-core/latest)
- [demucs-rs](https://github.com/nikhilunni/demucs-rs)
- [ort](https://docs.rs/crate/ort/latest)
- [Mel-Band RoFormer paper](https://ar5iv.labs.arxiv.org/html/2310.01809)
- [BS-RoFormer reference implementation](https://github.com/lucidrains/BS-RoFormer)
- [Open-Unmix](https://raw.githubusercontent.com/sigsep/open-unmix-pytorch/master/README.md)
- [Spleeter JOSS paper](https://joss.theoj.org/papers/10.21105/joss.02154.pdf)
- [KAM/REPET/HPSS comparison](https://ar5iv.arxiv.org/html/1805.01201)
- [Kernel additive modelling for voice](https://arxiv.org/pdf/1702.02130)
- [HTDemucs ONNX export notes (Mixxx GSoC)](https://mixxx.discourse.group/t/gsoc-2025-converting-demucs-v4-hybrid-transformer-ai-model-to-onnx-format/32874)
