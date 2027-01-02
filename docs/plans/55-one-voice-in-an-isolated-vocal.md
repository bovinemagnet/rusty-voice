# Plan 55 — One voice in an isolated vocal

Status (2 January 2027): implemented on `fix/hiss-is-not-singing`, tested with made-up sound, synthesised speech and a simulated capture only. Requirements: ANA-01, ANA-03, SCO-01; PRD sections 7 and 9. Depends on [Plan 54](54-entries-read-on-time.md).

**Goal:** a singer can practise against a recording of one voice, such as a teacher's guide, at any pitch, and with the hiss of an ordinary room. Two voices at once are still marked as uncertain.

**Before this plan:** the analysis of an isolated vocal looks in the spectrum for two pitches that compete, to find duets. It found them where there were none.

- **Hiss was taken for two voices.** Hiss above about -46 dBFS was given a pitch in every frame of a rest. It made 23 to 35 made-up notes in 10 s, and phrases after a rest started up to 32 ms early, or about 100 ms at 880 Hz. This is the fault that Plan 54 found.
- **One low voice was taken for two.** Every frame of a steady voice at 262 Hz or below was marked uncertain, with no hiss at all. Uncertain notes are not scored, so **singing with a low guide was never scored**. In synthesised speech, none of 27 notes could be scored. This was found while measuring the first fault.

## Behaviour

1. Where the pitch detector hears no pitch, two competing pitches are believed only if the sound at least partly repeats itself: if the same detector finds a pitch with its threshold at 0.65 and not 0.15. Otherwise the frame has no pitch, and is a rest.
2. Where it does hear a pitch, the sound is one voice if there is a tone at that pitch, at most 26 dB below its strongest harmonic. Two voices in harmony repeat together at a lower pitch, which neither sings, so there is no tone there.
3. Otherwise two competing pitches are marked as uncertain, as before.
4. The analysis of a full mix does not use this code, and is not changed.
5. The analysis is now `melody-v3`. **Songs analysed before are marked "earlier analysis"**, full mixes too, as they share one version. Analysing a full mix again gives the same notes as `melody-v2`.

## Measurements

Share of the frames of 20 s of noise alone at -34 dBFS, by how near the sound is to repeating itself (0 repeats exactly). Duets are at six intervals from a minor third to a major sixth, at seven pitches, in three timbres, with and without vibrato and hiss. 48 kHz.

| Sound | Nearest 1% | Nearest 10% | Half | 90% |
| --- | --- | --- | --- | --- |
| White noise | 0.88 | 0.89 | 0.91 | 0.92 |
| Breath (0.5 to 4 kHz) | 0.77 | 0.80 | 0.84 | 0.87 |
| Pink noise | 0.71 | 0.81 | 0.91 | 1.03 |
| Rumble (below 200 Hz) | 0.33 | 0.53 | 0.84 | 1.20 |
| Duets, by kind | 0.15 to 0.29 | 0.15 to 0.34 | 0.27 to 0.51 | 0.53 to 0.64 |

The tone at the detected pitch was 0.058 of the strongest harmonic or more for one voice, even with its fundamental cut by 15 dB. For two voices it was 0.026 or less in nine frames of ten, for most kinds, with no hiss or at -36 dBFS. Where it was more, the detector had mostly settled on one of the voices. This was measured at the exact pitch; the code uses the nearest point of the spectrum, which the table below and the tests cover.

Share of the sung time that can be scored, at nine pitches from 98 to 440 Hz, in three timbres, with and without vibrato, at 44.1 and 48 kHz:

| Sound | Hiss | Before | Now |
| --- | --- | --- | --- |
| One voice | None | 37% | 100% |
| | -36 dBFS | 32% | 100% |
| | -26 dBFS | 17% | 69% |
| Two voices, equally loud | None | 1% | 1% |
| Two voices, one 3 dB softer | None | 6% | 7% |
| Two voices, one 6 dB softer | None | 14% | 18% |
| Two voices, one octave apart | None | 32% | 74% |
| Two voices, two octaves apart | None | 27% | 80% |

- White noise, pink noise and breath now get no pitch at all, from -44 to -26 dBFS. Phrases start 4 ms early to 16 ms late at every level of hiss.
- In the synthesised speech, 25 of 27 notes can now be scored.

## Components

- `crates/analysis/src/melody.rs`: `track_isolated_contour`, `has_fundamental`, and the version.

## Slices

- [x] **Measure** noise of five kinds, single voices, duets and speech, and four ways of telling them apart.
- [x] **Hiss.** Red: 296 of 296 frames of hiss had a pitch; a phrase started 32 ms early.
- [x] **One low voice.** Red: a voice at 87 Hz was uncertain.
- [x] Full validation, and `ui_compare`.
- [ ] Real recordings of low voices, and of duets.

## Tests

Test seams: made-up sound, and `replay_simulated_capture`.

- `crates/analysis/src/melody.rs`: `hiss_in_an_isolated_vocal_is_not_given_a_pitch`, `a_single_voice_is_reliable_however_low_it_is`, and `two_voices_are_ambiguous_at_every_interval`. The last passed before, and guards against going too far.
- `a_phrase_after_a_rest_does_not_start_before_the_voice` now also has 25 times the hiss for an isolated vocal, at both sample rates. Plan 54 could only test it with little.
- `crates/fixtures/tests/prd_acceptance.rs`: `singing_with_a_low_isolated_guide_is_scored`. It was written after the code, and seen to fail with the code of `main`, and with only the first fault fixed.
- `segmentation_settings_belong_to_the_algorithm_version` now expects `melody-v3`.

The code was then broken on purpose in 5 ways. All are caught.

## Known limitations

- **Low rumble is still given pitches** in about a fifth of its frames, and not nine in ten. They now make more, shorter notes: 13 to 20 in 10 s, where there were 2 to 13. Noise mostly at 20 to 30 Hz keeps a pitch in 7 to 12% of its frames. None of these notes can be scored.
- With hiss as loud as -26 dBFS, 10 of 108 single voices give no note, before and now.
- **Two voices one or two octaves apart are now mostly taken for one,** the lower, as their sound is that of one voice with some stronger harmonics. Before, they were mostly uncertain, as any low voice was.
- Where one of two voices is much softer, slightly more of the time is scored, and sometimes at a pitch that neither sings: in 79 of 648 cases and not 68, at 6 dB softer with no hiss.
- A low voice whose fundamental was removed, as by a telephone or a strong low cut, is still uncertain. How common that is in real recordings was not measured.
- The limits of 0.65 and 26 dB come from made-up sound.
- With a duet, the pitch shown still jumps between the voices and the lower pitch, as before.

## Commands

As in [Plan 20](20-outdated-analyses.md#commands).

## Remaining validation

- Step 8.14 of the [native checklist](../testing/native-checklist.md), and real voices. No screenshot was taken, as no control changed.
