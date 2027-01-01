# Plan 54 — Entries on time read as on time

Status (2 January 2027): implemented on `fix/entries-read-on-time`, tested with made-up tones and a simulated capture only. Requirements: ANA-03, AUD-03, SCO-01; PRD section 7, item 3. Depends on [Plan 53](53-pitch-window-once.md).

**Goal:** a singer who enters on the note is told so, at every level and speed.

**Before this plan:** two faults that Plan 53 had uncovered made such entries read late.

- **Analysed notes started early.** The analysis of a full mix looks at 85 to 93 ms of sound at a time. After a quiet rest it finds a pitch as soon as the phrase fills a small part of that, and gives it the time of the centre. Phrases started up to 46 ms early. Plan 53 had measured 20 ms, as it tried fewer backings. This is song time, so it counts twice at half speed.
- **Live pitch was 3 to 8 ms late.** The detector compared samples from the front of its window only, but gave the time of the centre.

Neither is corrected with a fixed offset. Over a loud backing, phrases did not start early, so an offset would have been wrong there.

## Behaviour

1. At the start of a phrase, a frame has a pitch only once the sound has reached its centre: once the 10 ms before it are at least a quarter as loud (12 dB below) as the sound soon gets.
2. This looks only at frames after a rest too long to bridge, and drops at most half a window. A short blip that is dropped whole counts as part of the rest. Notes inside a phrase are not split or moved.
3. Where the backing is within 12 dB of the voice, nothing is dropped.
4. The pitch detector compares samples around the centre of its window, for every pitch. The analysis uses the same detector.
5. The analysis is now `melody-v2`. **Songs analysed before are marked "earlier analysis"**, and keep their early starts until `Analyse Again` is clicked. Corrected melodies are asked about first, as before ([Plan 20](20-outdated-analyses.md)).

## Measurements

A voice that enters exactly on the note, over an analysed full mix, at five pitches from 98 to 880 Hz, at 48 kHz, scored by the real scoring code. "Late" is on `Advanced`, which allows 50 ms.

| Backing | Speed | Before | Now |
| --- | --- | --- | --- |
| Silence | 100% | 4 to 54 ms late; 1 of 25 late | 16 ms early to 14 ms late; none |
| | 50% | 14 ms early to 76 ms late; 8 of 25 late | 34 ms early to 6 ms late; none |
| Wide hiss | 100% | 24 to 54 ms late; 1 of 20 late | 16 ms early to 4 ms late; none |
| | 50% | 46 to 76 ms late; 19 of 20 late | 34 to 4 ms early; none |
| Bass and wide chord | 100% | 16 ms early to 14 ms late; none | 26 ms early to 4 ms late; none |
| | 50% | 34 to 4 ms early; none | 44 to 4 ms early; none |

At 70% none is misjudged either. Over hiss, and over the bass, one of the five pitches was not reliable enough to be judged, before and now, so these have 20 entries.

Entries sung 70 ms early now always read as early on `Advanced`. Over hiss, none did before. Entries sung 70 ms late read as late in 64 of 65 cases at full speed, but only in 33 of 65 at half speed.

## Components

- `crates/analysis/src/melody.rs`: `drop_frames_before_phrases`, used on the pitch of both kinds of analysis, so that segmenting it again gives the same notes; the version.
- `crates/pitch/src/lib.rs`: `YinDetector::detect`.

## Slices

- [x] **Measure** the analysis and the live pitch apart, each against the true time, with four attacks and five backings.
- [x] **Live pitch.** Red: a change of note was heard 7 to 17 ms from the centre.
- [x] **Analysis.** Red: a phrase started 32 ms before the voice in a mix, and 17 ms with the voice alone.
- [x] **Both together.** Red: an entry on time at half speed read 66 ms late.
- [x] Full validation, and `ui_compare`.
- [ ] Entries sung by real voices.

## Tests

Test seams: made-up sound, and `replay_simulated_capture`, which runs the live tracker and the timing model.

- `crates/pitch/src/lib.rs`: `a_change_of_note_is_heard_at_the_centre_of_the_window`.
- `crates/analysis/src/melody.rs`: `a_phrase_after_a_rest_does_not_start_before_the_voice`, and `only_quiet_frames_at_the_start_of_a_phrase_are_dropped` for what must be left alone. The second was written after the code; its worth is shown by the breakages.
- `crates/fixtures/tests/prd_acceptance.rs`: `an_entry_on_time_reads_on_time_against_an_analysed_song_at_half_speed`. It was written after the code, and seen to fail with the old code put back.
- `segmentation_settings_belong_to_the_algorithm_version` now expects `melody-v2`.

The code was then broken on purpose in 10 ways. All are caught. Reading it again found one more fault, which was fixed with its own failing check: after a blip was dropped whole, the phrase just after it was left early.

## Found on the way

**Hiss is taken for singing when the voice is alone.** In an analysis of an isolated vocal, hiss above about -46 dBFS was given a pitch in every frame of a rest, and made-up notes that are not scored. A phrase after such a rest still starts up to 42 ms early, and may not be judged as an entry, as the notes before it leave no rest. This has its own cause, and is not fixed here.

## Known limitations

- The quarter in rule 1 is a choice, not a measurement. With a slow attack of 60 ms, a phrase starts about 20 ms after the first sound of it.
- Low voices are still heard late: about 20 ms at 98 Hz, as the detector needs more than three periods.
- At slow speeds entries lean early by up to 44 ms, as the song's attacks are slowed and the singer's are not.
- Over a loud backing, phrases that fade in start late in the analysis, as before.
- In synthesised speech a few notes of about 0.1 s at the start of phrases are no longer found: 26 instead of 27 as a mix, and 27 instead of 30 alone. Whether that is better or worse was not judged.
- The ends of notes are not changed.
- Saved attempts keep their scores.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Steps 8.12 and 8.13 of the [native checklist](../testing/native-checklist.md), and real voices. No screenshot was taken, as no control changed.
