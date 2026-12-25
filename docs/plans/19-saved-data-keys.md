# Plan 19 — Keys of saved data

Status (25 December 2026): merged (PR #13), headless-tested only; no real device or model tried. Requirements: AUD-03, ANA-03; PRD section 8. Closes two items [Plan 15](15-p0-gap-closure.md#awaiting-the-maintainer) left to the maintainer, and the version string item in [Plan 7](07-vocal-separator-crate.md#follow-on-work-not-in-this-plan).

**Goal:** Saved data is never taken for data made under other settings.

## Cached separated vocals

A cached file is named after the song's content and the separator's version. For a model, that version left out the sample rate, the segment length and which output holds the vocals. Runtimes not built from a release branch were all called `unknown`.

- The model version is now `{id}+w{weights}+ov{overlap}+sr{rate}+seg{segment}+src{source}+ort{runtime}`, for example `htdemucs-4s+w1a2b3c4d+ov0.25+sr44100+seg343980+src3+ort1.31`. The settings are written out rather than hashed, so a report or a file name shows them.
- A runtime without a release branch is named `build-` and eight digits of the hash of its build information.
- The built-in separator has no settings and stays `spectral-center-v1`, so existing caches remain valid. Plan 15 expected them to be lost.

**This changes nothing in the desktop app today.** It always uses the built-in separator, and separates again for each analysis instead of looking for a cached file. The change is needed before a model can be offered there.

## Audio routes

A calibration belongs to a route, which includes the buffer size of each stream. When the host chose the size, the route said 256 frames, so a calibration could be applied to a stream it was not measured on.

- An unknown size is now recorded as unknown. It matches only other unknown sizes.
- Known sizes are written as before, so their calibrations are still found.
- A route with an unknown size needs one new calibration. In CPAL 0.17.3, WASAPI, ALSA and Core Audio always report a range of sizes, so this happens only if a device's list of formats cannot be read or has none the app supports, and its default format is used instead. From reading the code, the existing "previous calibration invalidated" message then appears when the microphone opens, not at start-up.

## Components

- `crates/separator`: `algorithm_version` in `manifest.rs` and `runtime_version` in `onnx.rs`.
- `crates/transport/src/clock.rs`: the two buffer sizes of `DeviceRouteSignature` are now `Option<u32>`.
- `crates/audio/src/engine.rs`: the same for `ActiveOutputStream` and `ActiveInputStream`, and `known_buffer_frames`.

Depends on Plans 2 and 7. There are no schema or dependency changes.

## Slices

- [x] **Model version.** Red: settings missing from the version; two unreleased runtimes given the same name.
- [x] **Buffer size.** First, a test with a calibration row as the previous version wrote it, passing before the change. Red: a size left to the host recorded as 256.
- [x] Full validation, including the ONNX commands in the CI workflow.

## Tests

- `crates/separator/src/manifest.rs`: `version_string_encodes_weights_and_settings`, `longest_version_string_fits_the_stem_cache`.
- `crates/separator/src/onnx.rs`: `runtimes_without_a_release_branch_are_told_apart`.
- `crates/library/tests/db_contracts.rs`: `a_calibration_saved_by_an_earlier_version_is_still_found`, `a_calibration_with_an_unknown_buffer_size_is_kept_apart_from_256_frames`.
- `crates/audio/src/engine.rs`: `a_buffer_size_left_to_the_host_is_unknown`.
- `crates/audio/tests/timing_and_queues.rs`: `a_calibration_for_256_frames_is_refused_when_the_size_is_unknown`, through the fake backend.

The version, runtime and host-size tests failed first. The others passed at once: two needed the new type to compile, and two describe limits to keep. Nine breakages were then made on purpose, and all were caught.

Two older assertions were replaced because the contract changed: the exact version string, which had fewer settings, and the name `unknown` for an unreleased runtime.

The lines in `CpalAudioBackend` that pass the size on were checked by reading only, as that code needs a real device.

## Known limitations

- The route holds the size asked for. CPAL does not promise that callbacks have it, and the size may vary between callbacks, so the observed size is not used.
- Two unknown sizes are taken as equal.
- Nothing marks a stored analysis as out of date when the separator, the melody algorithm or its settings change. The PRD's settings hash for an analysis is still missing; the settings are fixed in the code today. ([Plan 20](20-outdated-analyses.md) has since added the marks. There is still no hash; a test ties the settings to the version.)

## Commands

As in [Plan 16](16-incremental-import.md#commands), and the four ONNX commands in `.github/workflows/ci.yml`.

## Remaining validation

- On real devices: a saved calibration is still loaded after updating.
- With a real model: the version string of a loaded model.
