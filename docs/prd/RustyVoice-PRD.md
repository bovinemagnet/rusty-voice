# Rusty Voice
## Product requirements document

**Version 0.1 · 15 December 2026 · Proposed working name**

Desktop application for Windows, macOS and Linux. Rust application and audio engine. Local music, local analysis and local practice history.

## 1. Product outcome

A singer can ask “Which songs in my collection can I sing comfortably, where will I struggle, and did my second attempt improve?” The application answers all three using a personal range profile, an estimated lead melody and a live comparison of the singer with that melody.

The primary user practises at home with headphones, a microphone and a collection of commercial recordings. A second user is a student who brings an isolated vocal recording or a teacher's guide track and needs to repeat a short passage.

**First successful session** — Import a recording, hear the selected output, see an upcoming phrase, sing it, identify one specific pitch problem and repeat the phrase without leaving the practice screen.

**Release boundary** — P0 is required for the first public release. P1 is the next increment. All numerical quality gates are proposed targets requiring measurement. No accuracy or performance results are assumed.

## 2. Core journeys

### Find a song for tonight

1. Choose a music folder. The library lists tracks as metadata arrives. Select one to move it ahead of the background queue.
2. Enter a comfortable low and high note, or follow a short microphone exercise. Skip profiling to explore songs without fit rankings.
3. Sort by time inside the comfortable range. Inspect the highest sustained note and click it to hear the passage.
4. Preview the original and suggested keys. Save a preferred key per song and singer. Start practice.

### Fix a difficult chorus

1. Drag across the timeline to select a phrase. Listen once with the original singer.
2. Turn down the guide vocal where separation is available. Start a two-second count-in and sing along.
3. See the live trace fall below the target. After the phrase, select the missed note to hear a reference tone and the source passage.
4. Repeat the loop. Compare attempts at the same key and difficulty. Save the loop for tomorrow.

### When the melody is wrong

Select a striped region, audition the estimated vocal and original, then move a target, change its boundaries or mark it as accompaniment. The app recalculates the affected range and fit. Earlier attempts retain their original reference revision.

## 3. Practice screen

Use a horizontal scrolling piano roll inspired by rhythm tuition apps, with original visual design. Time increases to the right and pitch increases upwards. The playhead stays at 30% of the viewport while targets move left. At the default ten-second span, three seconds of history and seven seconds of upcoming melody are visible.

| Area | Behaviour |
| --- | --- |
| Header | Track, current position, key shift, active input, output and microphone status |
| Pitch ruler | Sticky note names with octave numbers, stronger octave boundaries and shaded comfortable range |
| Target bars | Start and width encode onset and duration. Vertical position encodes pitch. Show note names when space permits. Stripe uncertain notes. |
| Singer trace | Draw measured pitch continuously through voiced sections. Break at silence. Show sharp or flat direction with arrows and signed cents. |
| Playhead | Highlight the current target and tolerance band. Keep the next phrase visible through rests. |
| Overview | Whole-song pitch contour, range excursions, selection handles and current location |
| Transport | Play, pause, seek, restart phrase, loop, count-in, key, mix, reference tone and volume |
| Summary | Show strongest phrase, largest repeatable error and a button to retry that passage |

Keep the vertical scale stable during a phrase. Fit the upcoming passage during rests. Allow manual zoom and lock. Offer a reduced-motion mode with stationary pages and a moving cursor. Use shape and text alongside colour. Support keyboard navigation, high contrast, scalable labels and a text summary of each phrase.

**Example interaction** — The target is A3 at 220 Hz. A steady 214 Hz input is approximately 48 cents flat. Display “A3 ↓ 48 cents” and draw the trace below the centre line. The beginner tolerance can still count this as a hit. Feedback must preserve the measured deviation.

## 4. P0 functional requirements

| ID | Requirement | Acceptance check |
| --- | --- | --- |
| LIB-01 | Add files, drag and drop or scan selected folders recursively. Support FLAC, MP3 including VBR, and PCM WAV. | A mixed folder with nested Unicode paths, a broken file and unrelated documents imports all supported playable tracks and reports the failure individually. |
| LIB-02 | Read artist, title, album, duration and format. Fall back to filename. Keep originals read-only. | A rescan skips unchanged content, flags missing paths and allows relinking without losing practice history. |
| LIB-03 | Queue analysis with pause, cancel, retry, progress and priority. | Restart resumes pending work. Playback remains available during analysis. Incomplete results never appear as final. |
| LIB-04 | Search and filter by title, artist, analysis status, low/high notes, confidence and range fit. | Selecting an extreme note seeks to a supporting timestamp with a short lead-in. |
| ANA-01 | Analyse full mixes automatically. Accept isolated singing as a separate input mode. | Both paths produce timestamped pitches, rests, confidence and editable note events on a common timeline. |
| ANA-02 | Distinguish usable melody, ambiguous passages and insufficient evidence. | Instrumental introductions create no scored targets in the release fixtures. A track without reliable vocals receives no fit ranking. |
| ANA-03 | Preserve expressive pitch curves separately from simplified target notes. | A sustained note with vibrato appears as one target with an optional contour overlay. |
| ANA-04 | Allow pitch and boundary corrections, insertion, deletion, exclusion, undo and reset. | Edits survive restart. Reanalysis offers review before replacing corrected targets. |
| PRO-01 | Store comfortable and observed ranges separately for each local profile. | Manual A2–C4 entry works without microphone permission. A single outlier never expands the comfortable range. |
| PRO-02 | Play reference notes and guide the singer through ascending and descending semitones from a chosen easy note. | Require two stable one-second attempts within 50 cents before suggesting a boundary. Let the singer stop, skip or confirm comfort at any point. |
| FIT-01 | Calculate duration-weighted fit, excursions and suggested key. | Show original and shifted results side by side, including any remaining high or low passages. |
| AUD-01 | Select input, input channel and output independently. Support default, wired headphones, USB interfaces and available Bluetooth outputs. | Test tone reaches the chosen output. Input meter, clipping indicator and detected note respond to the chosen channel. |
| AUD-02 | Request microphone access when starting setup or singing. Show active capture clearly. | Denial leaves library, playback and melody review usable. Give recovery guidance and retry. Stop capture on exit from listening modes. |
| AUD-03 | Calibrate device timing and persist offsets by device pair and stream configuration. | A known delayed test input aligns after calibration. A route or sample-rate change invalidates the saved calibration. |
| AUD-04 | Handle unplugging or losing an audio endpoint. | Pause playback and scoring, disable monitoring and prompt for a route. Never silently reroute the microphone to speakers. |
| PRA-01 | Synchronise targets, audible playback, live trace and score through pause, seek and looping. | No stale trace or previous-loop score carries into a new pass. Seeking into a sustained note shows the remaining segment. |
| PRA-02 | Provide listen-only, sing-along and reduced-vocal modes. | A vocal level control is enabled when aligned stems exist. Otherwise explain availability and keep original playback usable. |
| PRA-03 | Transpose audio and targets together over at least ±6 semitones while preserving duration. | A +2 shift changes A3 to B3 and leaves loop boundaries unchanged. Returning to zero restores original playback. |
| PRA-04 | Support A–B loops, replay, count-in and a reference tone for any selected note. | A loop can be saved and reopened. Count-in and reference tones never contribute to scores. |
| SCO-01 | Report pitch accuracy, sung coverage, missed notes and directional bias by phrase. | Silence cannot earn a perfect score. Ambiguous targets and input failures are handled as specified below. |
| HIS-01 | Save local summaries and attempt settings with deletion controls. | A singer can reopen a saved phrase and compare like-for-like attempts without retaining microphone audio. |

## 5. Understanding vocal range

### Song analysis

Decode to timestamped PCM and retain the original playback timing. For full mixes, estimate the vocal component, then track the predominant sung fundamental frequency (F0). A vocal stem may contain harmonies, doubled vocals and backing singers. Evaluate multiple candidate pitches where possible and prefer a continuous, well-supported lead line. Mark unresolved overlaps for review. Never assume the loudest frequency is the singer.

Use a proposed 10 ms analysis hop. Preserve frame time, frequency, voicing and confidence. Group stable voiced frames into note events with onset, end, representative pitch and source. Tune smoothing on slides, short notes, octave jumps and vibrato. Preserve the raw contour so changing segmentation does not require repeating separation.

| Result | Proposed definition |
| --- | --- |
| Detected span | Lowest and highest accepted note centres, each linked to audio. Flag brief extremes. |
| Sustained span | Extremes among reliable notes lasting at least 250 ms. Label unavailable when none qualify. |
| Typical range | 5th–95th percentile of reliable voiced pitch weighted by time, a practical estimate of where most singing occurs |
| Confidence | Display reliable duration, uncertain duration and passages requiring review. Do not present a model output as a calibrated probability without validation. |
| Phrase demand | Longest continuous excursion, total time above and below comfort, and repeated high or low notes |

A song's key, the frequency spectrum of the mix and the lead singer's range are different measurements. Key detection is optional. The app can suggest a relative semitone change without naming the original key.

### Personal fit and transposition

Represent pitches internally as fractional MIDI notes using m = 69 + 12 × log₂(f / 440). Apply only to positive voiced frequencies. For each integer shift s from −6 to +6, compute the share of eligible note duration where low ≤ m + s ≤ high. Use representative note centres for fit so vibrato around a boundary does not repeatedly toggle eligibility.

Rank shifts by highest fit, then lowest duration-weighted distance outside the range, then smallest absolute shift. Prefer the original when tied. Show alternatives for equal nonzero shifts. Never wrap notes into a different octave silently. Mark results provisional when substantial passages are uncertain. Withhold automatic recommendations when fewer than half of candidate vocal seconds are reliable or fewer than five reliable seconds exist. Allow manual review of shorter clips.

**Worked example** — A singer comfortable from A2 to C4 has a 15-semitone span. A song from B2 to D4 fits exactly after a two-semitone reduction. A song from G2 to D4 spans 19 semitones. No single key fits that entire melody. Show where the compromise occurs and let the singer audition both ends.

Range fit measures pitch accessibility only. It cannot determine comfort with sustained high notes, register changes, breath demands or vocal quality. Let the singer record a subjective comfort rating.

## 6. Listening and scoring

Use a low-latency monophonic tracker on microphone audio, independent of the offline song analysis. Start with a 60–1,200 Hz evaluation range and test low voices explicitly around G2 and A2. Allow enough cycles for low notes. Suppress unvoiced noise, identify clipping and avoid drawing a connecting line across gaps.

For each eligible instant, compare the calibrated microphone timestamp with the active shifted target. Signed error in cents equals 1,200 × log₂(measured Hz / target Hz). Positive is sharp. Negative is flat. Keep octave mistakes visible. A steady octave above the target is +1,200 cents.

- **Eligible time E** includes reliable targets and manually approved notes. Exclude rests, ambiguous regions, count-ins and the first and last min(60 ms, 15% of note duration) of each note.
- **Voiced time V** is eligible time with reliable singer pitch. Silence and unusable pitch within a working input reduce coverage.
- **Hit time H** is voiced time within ±50 cents for beginner, ±35 for standard or ±20 for advanced.
- **Pitch accuracy** is H/V. **Coverage** is V/E. **Overall pitch score** is 100 × H/E. Report unavailable for zero denominators. With E positive and V zero, the overall score is zero.
- **Example** — 10 eligible seconds, 8 voiced and 6 in tune yield 75% pitch accuracy, 80% coverage and 60/100 overall.
- **Coaching** uses median signed error and time outside tolerance. Prefer prompts such as “The last three E4s averaged 42 cents flat. Replay at 01:14.” Require repeated evidence for a trend.
- **Faults** pause scoring on device loss or discontinuities. Mark interrupted attempts incomplete. Warn about playback leakage if the microphone follows the guide during a listen-only test. Recommend headphones and allow unscored practice.

Keep timing feedback separate from pitch in P0. Do not infer breathing technique, resonance, vocal health or voice classification from pitch alone.

## 7. Audio timing and device behaviour

The output device presentation timeline is the playback authority. Map captured samples into that timeline through device timestamps and measured residual offset. Track independent device clock drift. Never score using the wall-clock time when a pitch estimate arrives.

1. Negotiate supported rates and buffer sizes. Handle 44.1 kHz playback with 48 kHz capture through explicit resampling.
2. Test the output at low volume and show an input meter. Offer automatic calibration using a known audible pulse captured near an earpiece or an interface loopback. Reject weak measurements and offer manual adjustment.
3. Account for decoder padding, separation alignment, resampling, analysis window centres and pitch-shifter delay exactly once. Keep a manual residual offset independent of estimated device latency.
4. Default microphone monitoring to off. Allow opt-in headphone monitoring with independent gain. Warn on high-latency routes and allow a separate USB microphone with Bluetooth playback.
5. On seek or loop, flush old buffers and issue a new transport generation identifier. Ignore late results from earlier generations. Store each loop pass separately.

## 8. Proposed Rust architecture

Use a Cargo workspace with a native desktop UI. Keep inference replaceable so the product can ship a validated local model without requiring users to install Python. Rust owns application logic and audio scheduling. Native inference or DSP dependencies are permitted subject to packaging and licence review.

| Component | Responsibility and candidate |
| --- | --- |
| desktop | Evaluate egui/eframe with custom painting for the scrolling pitch grid, keyboard support and high-DPI scaling. |
| library | Symphonia for decoding with explicit format features. SQLite via rusqlite for catalogue, profiles, revisions and sessions. |
| audio | CPAL for device discovery and input/output streams. Preallocated ring buffers connect capture, playback and workers. |
| analysis | Offline separation, melody estimation, note segmentation and quality checks. Benchmark a local ONNX-compatible separator against a direct melody estimator. |
| pitch | Rust implementation of YIN or a comparable tracker. Benchmark against labelled voices before choosing the final estimator. |
| transport | Decoded sample positions, device clocks, loop generations, transposition and stem alignment. |
| scoring | Deterministic functions for pitch error, range fit and phrase summaries. No UI or device dependencies. |
| fixtures | Repeatable offline replay of reference audio, simulated capture, clock drift and expected events. |

Audio callbacks only transfer bounded sample blocks and timing metadata. Keep allocation, blocking locks, file access, logging, inference and rendering outside callbacks. Limit background analysis concurrency during practice. Decimate historical trace data for display while scoring at analysis resolution.

### Local data and privacy

| Entity | Essential fields |
| --- | --- |
| Track | ID, source locations, content hash, tags, duration, availability |
| Analysis | Track ID, model and algorithm versions, settings hash, contour and optional stem cache references, quality state |
| Melody revision | Analysis ID, parent revision, timed notes, confidence, exclusions and user edits |
| Profile | ID, name, observed span, confirmed comfortable span, assessment date |
| Device calibration | Input, output, rates, buffers, route, measured offset, manual adjustment, date |
| Practice preset | Profile, track, loop boundaries, semitone shift, guide level, difficulty |
| Attempt | Preset snapshot, melody revision, calibration state, completion status, phrase metrics and timestamp |

Store source positions in integer sample frames with an explicit sample rate. Use content and analysis versions to invalidate derived data. Keep edits and history outside disposable caches. Provide a configurable cache budget and clear-cache action. Missing network drives must not erase records.

No account is required. No music, microphone audio or pitch data leaves the machine. Keep raw mic audio in bounded memory only. Persist summary metrics by default. Offer deletion by track, profile or all data. Explain model size before any optional download and support offline model installation. Redact file paths from diagnostic exports by default.

## 9. Verification and release gates

Measure on documented reference hardware including a Mac mini M4, a Windows x64 laptop and an x86-64 Linux PC using PipeWire with ALSA compatibility. Test Garuda Linux and a mainstream LTS distribution. Freeze supported OS versions, CPU models and buffer settings before beta. Require a CPU-only path on each platform.

| Gate | Proposed pass condition |
| --- | --- |
| File compatibility | Play, analyse and seek a corpus of mono/stereo FLAC, 16/24-bit PCM WAV and CBR/VBR MP3 at 44.1 and 48 kHz. Corrupt files do not terminate the queue. |
| Live pitch | At least 95% of labelled stable voiced frames within 25 cents on clean isolated vocals. Publish octave errors and missed voicing separately. |
| Mixed-song melody | On held-out single-lead mixes, at least 90% of accepted frames within 50 cents of labelled F0 and at least 80% of labelled voiced time covered by accepted estimates. Count octave errors as wrong. |
| False targets | Less than 2% of labelled non-vocal time scored as singing. Report instrumental and overlapping-vocal results separately. |
| Range | Both sustained endpoints within one semitone of annotation on at least 85% of eligible single-lead tracks. Count withheld eligible tracks as failures. |
| Response | Wired microphone-to-visible-trace latency at or below 100 ms at the 95th percentile on reference devices. Report Bluetooth separately. |
| Synchronisation | Calibrated loopback error at or below 30 ms at the 95th percentile across 10 minutes, including mixed sample rates and repeated seeks. |
| Stability | No audio dropouts during a 30-minute wired session while background analysis is queued. Record buffer underruns and callback overruns. |
| Responsiveness | Aim for 60 fps at 1080p. Library remains interactive during analysis. Measure processing time and peak memory for a four-minute track on each CPU. |
| Usability | At least 8 of 10 first-time testers import a prepared song, sing a phrase and repeat a missed note without assistance. |

Build a rights-cleared evaluation set of at least 30 single-lead mixes with aligned isolated vocals and checked annotations, plus 10 challenge tracks featuring duets, choirs, rap, instrumental solos and dense production. Include low male voices, high voices, falsetto, slides and vibrato. Keep singers in the evaluation set separate from tuning examples. Report results by voice range and production style. Test synthetic tones for arithmetic and timing only.

### Mandatory regression examples

- A2 = 110 Hz, A3 = 220 Hz, A4 = 440 Hz. Silence produces no pitch. A3 against A4 is an octave low.
- A melody with nine seconds at A3 and one at D4 gives 90% original fit for A2–C4. A −2 shift gives 100%.
- A long guitar solo between verses creates a rest. A close harmony can be marked uncertain and corrected without altering the source file.
- Pause, seek, unplug headphones and reconnect with a different sample rate. No previous trace appears and monitoring remains off.
- A silent singer with a valid microphone gets zero coverage. A denied microphone leaves the session unscored.

## 10. Delivery sequence

| Milestone | Demonstration | Exit decision |
| --- | --- | --- |
| M0 · Feasibility | Run two experiments in parallel. Compare mixed-song extraction methods on annotated recordings. Measure wired pitch latency on all platforms with a known reference melody. | Select a viable model and device architecture. Document accuracy, CPU cost, model size, redistribution rights and limitations. |
| M1 · First playable build | Import an isolated recording, generate notes, capture a singer, display the moving timeline and repeat a scored phrase. | Deterministic replay and timing tests pass on all three platforms. |
| M2 · Personal library | Add folder scanning, mixed-track analysis, confidence review, corrections, profiles and fit rankings. | Held-out melody and range gates pass or release remains in preview. |
| M3 · Practice release | Deliver stem mixing, key changes, saved loops, summaries, accessibility and offline installers. | Complete hardware, privacy, installer and usability tests. |

**Recommended first engineering decision** — Prove mixed-song melody extraction before building a large catalogue UI. If separation is unreliable, keep the track playable and offer an isolated guide or manual correction. A preview restricted to isolated vocals does not satisfy the public release scope.

**P1** — Independent speed control, progressive practice from 70% to full tempo, phrase onset scoring, optional local take recording, MIDI melody import/export, octave practice, warm-ups generated from personal range and longitudinal progress.

**Later exploration** — Timed lyrics from user-provided files, selectable harmony parts, teacher assignments and register or resonance exercises validated with a vocal coach. Streaming-service integration, cloud accounts and mobile clients are outside the initial release.

## 11. Technical references and open decisions

- [CPAL](https://github.com/RustAudio/cpal) provides the starting point for Rust audio streams. Verify timestamp behaviour and hot-plug handling on actual devices.
- [Symphonia](https://github.com/pdeljanov/Symphonia) lists FLAC, MP3 and WAV support. Validate the exact codec and container combinations in shipped builds.
- [Demucs](https://github.com/facebookresearch/demucs) illustrates separation of vocals from accompaniment. Use as an evaluation reference. Lead selection remains a separate problem.

Before committing a model or pitch-shifting engine, verify weight and runtime licences, supported architectures, CPU performance, offline packaging and output quality. Decide whether installers bundle the model after measuring its size. Confirm the product name before publishing.
