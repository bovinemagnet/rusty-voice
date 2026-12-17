//! Phrase-entry onset scoring (PRD section 4 P1, section 6).
//!
//! Timing feedback is kept separate from pitch: nothing here changes the
//! pitch score, and entry detection ignores which pitch the singer sings.
//! Only phrase entries (notes after a rest) are judged. Offsets and
//! tolerances are real seconds, so a late entry reads the same at any
//! playback speed.

use serde::{Deserialize, Serialize};

use crate::model::{Difficulty, NoteEvent};
use crate::pitch_math::midi_to_note_name;
use crate::session::SingerSample;

/// Minimum target rest, in song seconds, before a note counts as a phrase entry.
pub const MIN_ENTRY_REST_SEC: f64 = 0.150;
/// How far before the target start the search for an entry begins, in real seconds.
pub const ONSET_EARLY_WINDOW_REAL_SEC: f64 = 0.250;
/// How far after the target start the search for an entry ends, in real seconds.
pub const ONSET_LATE_WINDOW_REAL_SEC: f64 = 0.400;
/// Shortest voiced run, in real seconds, that counts as the singer entering.
pub const MIN_VOICED_RUN_REAL_SEC: f64 = 0.030;
/// When the window opens voiced (the previous phrase still ringing), the shortest
/// silence, in real seconds, that must follow before an entry can count.
pub const MIN_ENTRY_SILENCE_REAL_SEC: f64 = 0.030;

/// Settings for judging phrase entries in one pass.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OnsetConfig {
    pub difficulty: Difficulty,
    /// Key shift of the pass, used to name the sung target.
    pub semitone_shift: i8,
    /// Playback speed of the pass (1.0 = original tempo).
    pub playback_speed: f64,
    /// Whether the pass ran with a calibrated latency offset.
    pub calibrated: bool,
    /// Optional `[start_sec, end_sec)` song window; a note belongs when its start lies inside.
    pub phrase_window_sec: Option<(f64, f64)>,
}

/// Outcome for one phrase entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnsetVerdict {
    Early,
    OnTime,
    Late,
    /// The window was observed, but the singer did not enter in it.
    NoEntry,
    /// The window could not be judged (no samples, a gap, or voicing held through the rest).
    Unavailable,
}

impl OnsetVerdict {
    /// Whether the entry was timed (early, on time or late).
    #[must_use]
    pub const fn is_judged(self) -> bool {
        matches!(self, Self::Early | Self::OnTime | Self::Late)
    }
}

/// Timing detail for one phrase entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnsetDetail {
    pub note_id: u64,
    pub target_name: String,
    pub note_start_sec: f64,
    /// Real-time offset of the singer's entry in milliseconds; positive is late.
    pub offset_ms: Option<f64>,
    pub verdict: OnsetVerdict,
}

/// Timing prompt backed by repeated evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnsetCoaching {
    pub message: String,
    pub replay_sec: f64,
    /// `Early` or `Late`.
    pub direction: OnsetVerdict,
    pub occurrences: usize,
}

/// Phrase-entry timing for one pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnsetSummary {
    pub entries: Vec<OnsetDetail>,
    /// Entries judged early, on time or late.
    pub judged: usize,
    /// Entries the singer did not come in on within the window (`NoEntry`).
    pub missed: usize,
    pub on_time: usize,
    /// `on_time / (judged + missed)`, or `None` when neither is positive.
    pub timing_accuracy: Option<f64>,
    /// Median real-time offset of judged entries in milliseconds; positive is late.
    pub median_offset_ms: Option<f64>,
    /// True when the pass was not calibrated.
    pub provisional: bool,
    pub coaching: Option<OnsetCoaching>,
}

/// Judges every phrase entry in `notes` against the singer's calibrated samples.
///
/// Returns `None` when no phrase entry is in scope.
#[must_use]
pub fn score_onsets(
    notes: &[NoteEvent],
    samples: &[SingerSample],
    config: OnsetConfig,
) -> Option<OnsetSummary> {
    let speed = if config.playback_speed.is_finite() && config.playback_speed > 0.0 {
        config.playback_speed
    } else {
        1.0
    };
    let tolerance_sec = config.difficulty.onset_tolerance_sec();

    let mut sorted: Vec<&SingerSample> = samples.iter().filter(|s| s.duration_sec > 0.0).collect();
    sorted.sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));

    let mut targets: Vec<&NoteEvent> = notes
        .iter()
        .filter(|n| !n.excluded && n.duration_sec() > 0.0)
        .collect();
    targets.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

    let mut entries = Vec::new();
    let mut previous_end: Option<f64> = None;
    for note in targets {
        let rest_before = previous_end.map(|end| note.start_sec - end);
        previous_end = Some(previous_end.map_or(note.end_sec, |end| end.max(note.end_sec)));

        if !note.is_eligible() || rest_before.is_some_and(|rest| rest < MIN_ENTRY_REST_SEC) {
            continue;
        }
        if let Some((start, end)) = config.phrase_window_sec
            && !(note.start_sec >= start && note.start_sec < end)
        {
            continue;
        }

        let lower = (note.start_sec - ONSET_EARLY_WINDOW_REAL_SEC * speed)
            .max(note.start_sec - rest_before.unwrap_or(f64::INFINITY));
        let upper = (note.start_sec + ONSET_LATE_WINDOW_REAL_SEC * speed).min(note.end_sec);

        let (offset_ms, verdict) = match find_entry(&sorted, lower, upper, speed) {
            EntrySearch::Found(onset_sec) => {
                let offset_sec = (onset_sec - note.start_sec) / speed;
                let verdict = if offset_sec < -tolerance_sec {
                    OnsetVerdict::Early
                } else if offset_sec > tolerance_sec {
                    OnsetVerdict::Late
                } else {
                    OnsetVerdict::OnTime
                };
                (Some(offset_sec * 1_000.0), verdict)
            }
            EntrySearch::NoEntry => (None, OnsetVerdict::NoEntry),
            EntrySearch::Unavailable => (None, OnsetVerdict::Unavailable),
        };
        entries.push(OnsetDetail {
            note_id: note.id,
            target_name: midi_to_note_name(note.shifted_midi(config.semitone_shift)),
            note_start_sec: note.start_sec,
            offset_ms,
            verdict,
        });
    }

    if entries.is_empty() {
        return None;
    }

    let judged = entries.iter().filter(|e| e.verdict.is_judged()).count();
    let missed = entries
        .iter()
        .filter(|e| e.verdict == OnsetVerdict::NoEntry)
        .count();
    let on_time = entries
        .iter()
        .filter(|e| e.verdict == OnsetVerdict::OnTime)
        .count();
    let mut offsets: Vec<f64> = entries.iter().filter_map(|e| e.offset_ms).collect();
    let median_offset_ms = median(&mut offsets);
    // Without calibration, consistent lateness is most likely device latency.
    let coaching = if config.calibrated {
        build_coaching(&entries, judged, median_offset_ms, tolerance_sec)
    } else {
        None
    };

    Some(OnsetSummary {
        entries,
        judged,
        missed,
        on_time,
        timing_accuracy: (judged + missed > 0).then(|| on_time as f64 / (judged + missed) as f64),
        median_offset_ms,
        provisional: !config.calibrated,
        coaching,
    })
}

/// One-line timing readout shared by every frontend, e.g.
/// `Timing: 3 of 4 entries on time · median 40 ms late (uncalibrated)`.
#[must_use]
pub fn timing_readout(timing: Option<&OnsetSummary>) -> String {
    let Some(t) = timing else {
        return "Timing: no phrase entries".into();
    };
    let observed = t.judged + t.missed;
    if observed == 0 {
        return "Timing: no entries judged".into();
    }
    let mut text = format!(
        "Timing: {} of {observed} {} on time",
        t.on_time,
        if observed == 1 { "entry" } else { "entries" }
    );
    if t.missed > 0 {
        text.push_str(&format!(" · {} missed", t.missed));
    }
    if let Some(median_ms) = t.median_offset_ms {
        let rounded = (median_ms / 10.0).round() * 10.0;
        if rounded > 0.0 {
            text.push_str(&format!(" · median {rounded:.0} ms late"));
        } else if rounded < 0.0 {
            text.push_str(&format!(" · median {:.0} ms early", rounded.abs()));
        } else {
            text.push_str(" · median on the beat");
        }
    }
    let unavailable = t
        .entries
        .iter()
        .filter(|e| e.verdict == OnsetVerdict::Unavailable)
        .count();
    if unavailable > 0 {
        text.push_str(&format!(" · {unavailable} not judged"));
    }
    if t.provisional {
        text.push_str(" (uncalibrated)");
    }
    text
}

/// Suffix for an attempt-history row, e.g. ` · Timing 75%` or
/// ` · Timing 75% (uncalibrated)`; empty when the attempt has no timing.
#[must_use]
pub fn history_timing_suffix(timing: Option<&OnsetSummary>) -> String {
    let Some(t) = timing else {
        return String::new();
    };
    let Some(accuracy) = t.timing_accuracy else {
        return String::new();
    };
    let mut text = format!(" · Timing {:.0}%", accuracy * 100.0);
    if t.provisional {
        text.push_str(" (uncalibrated)");
    }
    text
}

enum EntrySearch {
    Found(f64),
    NoEntry,
    Unavailable,
}

/// Finds the start of the first voiced run of at least `MIN_VOICED_RUN_REAL_SEC`
/// beginning in `[lower, upper)`. Samples must cover the window without gaps. If the
/// window opens voiced (the previous phrase still ringing), that voicing must stop for
/// at least `MIN_ENTRY_SILENCE_REAL_SEC` before an entry counts; voicing held through
/// the window cannot be judged.
fn find_entry(sorted: &[&SingerSample], lower: f64, upper: f64, speed: f64) -> EntrySearch {
    const EPS: f64 = 1e-9;
    let first = sorted.partition_point(|s| s.time_sec + s.duration_sec <= lower + EPS);
    let Some(opening) = sorted.get(first) else {
        return EntrySearch::Unavailable;
    };
    if !opening.input_valid || opening.time_sec > lower + opening.duration_sec + EPS {
        return EntrySearch::Unavailable;
    }

    let min_run_song_sec = MIN_VOICED_RUN_REAL_SEC * speed;
    let min_silence_song_sec = MIN_ENTRY_SILENCE_REAL_SEC * speed;
    let mut held = opening.freq_hz.is_some_and(|hz| hz > 0.0);
    let mut silence_sec = 0.0;
    let mut previous: Option<&SingerSample> = None;
    let mut run_start: Option<f64> = None;
    let mut run_sec = 0.0;
    for sample in &sorted[first..] {
        if run_start.is_none() && sample.time_sec >= upper - EPS {
            return if held {
                EntrySearch::Unavailable
            } else {
                EntrySearch::NoEntry
            };
        }
        let contiguous =
            previous.is_none_or(|p| sample.time_sec <= p.time_sec + 1.5 * p.duration_sec + EPS);
        if !contiguous || !sample.input_valid {
            return EntrySearch::Unavailable;
        }
        previous = Some(sample);
        let voiced = sample.freq_hz.is_some_and(|hz| hz > 0.0);

        if held {
            if voiced {
                // Still ringing, or a dropout too short to end the previous phrase.
                silence_sec = 0.0;
            } else {
                silence_sec += sample.duration_sec;
                if silence_sec >= min_silence_song_sec - EPS {
                    held = false;
                }
            }
            continue;
        }

        if voiced {
            let start = *run_start.get_or_insert(sample.time_sec);
            run_sec += sample.duration_sec;
            if run_sec >= min_run_song_sec - EPS {
                return EntrySearch::Found(start);
            }
        } else {
            run_start = None;
            run_sec = 0.0;
        }
    }
    EntrySearch::Unavailable
}

fn build_coaching(
    entries: &[OnsetDetail],
    judged: usize,
    median_offset_ms: Option<f64>,
    tolerance_sec: f64,
) -> Option<OnsetCoaching> {
    let median_ms = median_offset_ms?;
    let tolerance_ms = tolerance_sec * 1_000.0;
    let (direction, word) = if median_ms > tolerance_ms {
        (OnsetVerdict::Late, "late")
    } else if median_ms < -tolerance_ms {
        (OnsetVerdict::Early, "early")
    } else {
        return None;
    };
    let matching: Vec<&OnsetDetail> = entries.iter().filter(|e| e.verdict == direction).collect();
    // PRD section 6: "Require repeated evidence for a trend."
    if matching.len() < 2 {
        return None;
    }
    let worst = matching.iter().max_by(|a, b| {
        let a = a.offset_ms.unwrap_or(0.0).abs();
        let b = b.offset_ms.unwrap_or(0.0).abs();
        a.total_cmp(&b)
    })?;
    let replay_sec = worst.note_start_sec;
    let mins = (replay_sec / 60.0).floor() as u32;
    let secs = (replay_sec % 60.0).floor() as u32;
    let rounded_ms = (median_ms.abs() / 10.0).round() * 10.0;
    let message = format!(
        "You came in {word} on {} of {judged} entries, by about {rounded_ms:.0} ms. Replay at {mins:02}:{secs:02}.",
        matching.len()
    );
    Some(OnsetCoaching {
        message,
        replay_sec,
        direction,
        occurrences: matching.len(),
    })
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[mid])
    } else {
        Some(0.5 * (values[mid - 1] + values[mid]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ConfidenceClass;

    const HOP: f64 = 0.010;
    const A3_HZ: f64 = 220.0;

    fn note(id: u64, start: f64, end: f64) -> NoteEvent {
        NoteEvent::new(
            id,
            start,
            end,
            48_000,
            57.0,
            ConfidenceClass::Reliable,
            0.95,
        )
    }

    fn config(difficulty: Difficulty) -> OnsetConfig {
        OnsetConfig {
            difficulty,
            semitone_shift: 0,
            playback_speed: 1.0,
            calibrated: true,
            phrase_window_sec: None,
        }
    }

    /// Valid samples every `hop` song seconds over `[from, to)`, voiced at `hz`
    /// wherever `voiced` returns true.
    fn track(
        from: f64,
        to: f64,
        hop: f64,
        hz: f64,
        voiced: impl Fn(f64) -> bool,
    ) -> Vec<SingerSample> {
        let n = ((to - from) / hop).round() as usize;
        (0..n)
            .map(|i| {
                let t = from + i as f64 * hop;
                SingerSample {
                    time_sec: t,
                    duration_sec: hop,
                    freq_hz: voiced(t).then_some(hz),
                    input_valid: true,
                    clipped: false,
                }
            })
            .collect()
    }

    /// One note at 1.0–2.0 s, singer enters at `entry` and sings to 2.0 s.
    fn single_entry(entry: f64) -> (Vec<NoteEvent>, Vec<SingerSample>) {
        let notes = vec![note(1, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP, A3_HZ, |t| (entry - 1e-9..2.0).contains(&t));
        (notes, samples)
    }

    fn only_entry(summary: &OnsetSummary) -> &OnsetDetail {
        assert_eq!(summary.entries.len(), 1, "{summary:?}");
        &summary.entries[0]
    }

    #[test]
    fn on_time_entry_after_rest_is_on_time() {
        let (notes, samples) = single_entry(1.02);
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let e = only_entry(&s);
        assert_eq!(e.verdict, OnsetVerdict::OnTime);
        assert!((e.offset_ms.unwrap() - 20.0).abs() < 1.0, "{e:?}");
        assert_eq!((s.judged, s.on_time), (1, 1));
        assert_eq!(s.timing_accuracy, Some(1.0));
        assert!(!s.provisional);
    }

    #[test]
    fn late_entry_beyond_tolerance_is_late() {
        let (notes, samples) = single_entry(1.15);
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let e = only_entry(&s);
        assert_eq!(e.verdict, OnsetVerdict::Late);
        assert!((e.offset_ms.unwrap() - 150.0).abs() < 1.0, "{e:?}");
        assert_eq!(s.timing_accuracy, Some(0.0));
        assert!((s.median_offset_ms.unwrap() - 150.0).abs() < 1.0);
    }

    #[test]
    fn early_entry_is_early() {
        let (notes, samples) = single_entry(0.88);
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let e = only_entry(&s);
        assert_eq!(e.verdict, OnsetVerdict::Early);
        assert!((e.offset_ms.unwrap() + 120.0).abs() < 1.0, "{e:?}");
    }

    #[test]
    fn difficulty_changes_the_verdict() {
        let (notes, samples) = single_entry(1.10);
        let beginner = score_onsets(&notes, &samples, config(Difficulty::Beginner)).unwrap();
        let standard = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        assert_eq!(only_entry(&beginner).verdict, OnsetVerdict::OnTime);
        assert_eq!(only_entry(&standard).verdict, OnsetVerdict::Late);
    }

    #[test]
    fn offsets_are_real_time_at_seventy_percent() {
        // At 70% speed each 10 ms real hop covers 7 ms of song. A singer
        // 100 ms late in real time enters 70 ms of song after the target.
        let speed = 0.7;
        let notes = vec![note(1, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP * speed, A3_HZ, |t| {
            (1.07 - 1e-9..2.0).contains(&t)
        });
        let cfg = OnsetConfig {
            playback_speed: speed,
            ..config(Difficulty::Standard)
        };
        let s = score_onsets(&notes, &samples, cfg).unwrap();
        let e = only_entry(&s);
        assert!((e.offset_ms.unwrap() - 100.0).abs() < 1.5, "{e:?}");
        assert_eq!(e.verdict, OnsetVerdict::Late);
    }

    #[test]
    fn entry_without_samples_before_the_note_is_unavailable() {
        // Count-in or loop start: nothing was captured before the note, so an
        // early entry could not have been seen. It must not read as on time.
        // Capture starts 100 ms before the note, inside the 250 ms early window.
        let notes = vec![note(1, 1.0, 2.0)];
        let samples = track(0.9, 2.2, HOP, A3_HZ, |t| (1.0 - 1e-9..2.0).contains(&t));
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let e = only_entry(&s);
        assert_eq!(e.verdict, OnsetVerdict::Unavailable);
        assert_eq!(e.offset_ms, None);
        assert_eq!(s.judged, 0);
        assert_eq!(s.timing_accuracy, None);
    }

    #[test]
    fn voicing_held_through_the_rest_is_unavailable() {
        let notes = vec![note(1, 0.0, 0.7), note(2, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP, A3_HZ, |t| t < 2.0);
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let second = s.entries.iter().find(|e| e.note_id == 2).unwrap();
        assert_eq!(second.verdict, OnsetVerdict::Unavailable);
    }

    #[test]
    fn slurred_note_is_not_an_entry() {
        let notes = vec![note(1, 0.5, 0.95), note(2, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP, A3_HZ, |t| (0.5..2.0).contains(&t));
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        assert!(s.entries.iter().all(|e| e.note_id != 2), "{s:?}");
        assert_eq!(s.entries.len(), 1);
    }

    #[test]
    fn silence_through_window_is_no_entry() {
        let notes = vec![note(1, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP, A3_HZ, |_| false);
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let e = only_entry(&s);
        assert_eq!(e.verdict, OnsetVerdict::NoEntry);
        assert_eq!(s.judged, 0);
    }

    #[test]
    fn brief_voiced_blip_does_not_count_as_entry() {
        let notes = vec![note(1, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP, A3_HZ, |t| {
            (0.85 - 1e-9..0.87).contains(&t) || ((1.03 - 1e-9..2.0).contains(&t))
        });
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let e = only_entry(&s);
        assert!((e.offset_ms.unwrap() - 30.0).abs() < 1.0, "{e:?}");
        assert_eq!(e.verdict, OnsetVerdict::OnTime);
    }

    #[test]
    fn octave_low_entry_still_gets_timing() {
        let notes = vec![note(1, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP, A3_HZ / 2.0, |t| {
            (1.0 - 1e-9..2.0).contains(&t)
        });
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        assert_eq!(only_entry(&s).verdict, OnsetVerdict::OnTime);
    }

    #[test]
    fn entries_outside_phrase_window_are_ignored() {
        let notes = vec![note(1, 1.0, 2.0), note(2, 3.0, 4.0)];
        let samples = track(0.0, 4.2, HOP, A3_HZ, |t| {
            ((1.0 - 1e-9..2.0).contains(&t)) || ((3.0 - 1e-9..4.0).contains(&t))
        });
        let cfg = OnsetConfig {
            phrase_window_sec: Some((2.5, 4.5)),
            ..config(Difficulty::Standard)
        };
        let s = score_onsets(&notes, &samples, cfg).unwrap();
        assert_eq!(only_entry(&s).note_id, 2);
    }

    #[test]
    fn uncalibrated_pass_is_provisional() {
        let (notes, samples) = single_entry(1.0);
        let cfg = OnsetConfig {
            calibrated: false,
            ..config(Difficulty::Standard)
        };
        assert!(score_onsets(&notes, &samples, cfg).unwrap().provisional);
    }

    #[test]
    fn no_entries_returns_none() {
        let samples = track(0.0, 2.0, HOP, A3_HZ, |_| true);
        assert_eq!(
            score_onsets(&[], &samples, config(Difficulty::Standard)),
            None
        );
        let mut excluded = note(1, 1.0, 2.0);
        excluded.excluded = true;
        assert_eq!(
            score_onsets(&[excluded], &samples, config(Difficulty::Standard)),
            None
        );
    }

    /// Four phrase entries at 1, 2, 3 and 4 s (0.6 s notes), entered with the given offsets.
    fn four_entries(offsets_sec: [f64; 4]) -> OnsetSummary {
        let notes: Vec<NoteEvent> = (0..4)
            .map(|i| note(i as u64 + 1, 1.0 + i as f64, 1.6 + i as f64))
            .collect();
        let samples = track(0.0, 5.0, HOP, A3_HZ, |t| {
            (0..4).any(|i| {
                let start = 1.0 + i as f64;
                (start + offsets_sec[i] - 1e-9..start + 0.6).contains(&t)
            })
        });
        score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap()
    }

    #[test]
    fn single_late_entry_gives_no_coaching() {
        let s = four_entries([0.15, 0.0, 0.0, 0.0]);
        assert_eq!(s.judged, 4);
        assert_eq!(s.on_time, 3);
        assert_eq!(s.coaching, None);
    }

    #[test]
    fn repeated_late_entries_give_coaching() {
        let s = four_entries([0.15, 0.0, 0.15, 0.20]);
        let c = s.coaching.as_ref().expect("coaching");
        assert_eq!(c.direction, OnsetVerdict::Late);
        assert_eq!(c.occurrences, 3);
        assert!((c.replay_sec - 4.0).abs() < 1e-9, "{c:?}");
        assert!(
            c.message.contains("late on 3 of 4 entries"),
            "{}",
            c.message
        );
        assert!(c.message.contains("150 ms"), "{}", c.message);
        assert!(c.message.contains("Replay at 00:04"), "{}", c.message);
    }

    #[test]
    fn unsorted_samples_score_the_same() {
        let (notes, mut samples) = single_entry(1.15);
        let sorted = score_onsets(&notes, &samples, config(Difficulty::Standard));
        samples.reverse();
        assert_eq!(
            score_onsets(&notes, &samples, config(Difficulty::Standard)),
            sorted
        );
    }

    #[test]
    fn timing_readout_names_counts_median_and_calibration() {
        assert_eq!(timing_readout(None), "Timing: no phrase entries");
        let mut s = four_entries([0.15, 0.0, 0.15, 0.20]);
        assert_eq!(
            timing_readout(Some(&s)),
            "Timing: 1 of 4 entries on time · median 150 ms late"
        );
        s.provisional = true;
        s.median_offset_ms = Some(-36.0);
        assert_eq!(
            timing_readout(Some(&s)),
            "Timing: 1 of 4 entries on time · median 40 ms early (uncalibrated)"
        );
        s.median_offset_ms = Some(4.0);
        s.provisional = false;
        assert!(timing_readout(Some(&s)).ends_with("median on the beat"));
        let (notes, samples) = single_entry(1.0);
        let one = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        assert_eq!(
            timing_readout(Some(&one)),
            "Timing: 1 of 1 entry on time · median on the beat"
        );
        let silent = track(0.0, 2.2, HOP, A3_HZ, |_| false);
        let missed = score_onsets(&notes, &silent, config(Difficulty::Standard)).unwrap();
        assert_eq!(
            timing_readout(Some(&missed)),
            "Timing: 0 of 1 entry on time · 1 missed"
        );
        let late_capture = track(1.0, 2.2, HOP, A3_HZ, |t| t < 2.0);
        let unjudged = score_onsets(&notes, &late_capture, config(Difficulty::Standard)).unwrap();
        assert_eq!(timing_readout(Some(&unjudged)), "Timing: no entries judged");
    }

    #[test]
    fn uncalibrated_pass_gives_no_coaching() {
        // Without calibration, consistent lateness is most likely device latency.
        let notes: Vec<NoteEvent> = (0..4)
            .map(|i| note(i as u64 + 1, 1.0 + i as f64, 1.6 + i as f64))
            .collect();
        let samples = track(0.0, 5.0, HOP, A3_HZ, |t| {
            (0..4).any(|i| (1.15 + i as f64 - 1e-9..1.6 + i as f64).contains(&t))
        });
        let cfg = OnsetConfig {
            calibrated: false,
            ..config(Difficulty::Standard)
        };
        let s = score_onsets(&notes, &samples, cfg).unwrap();
        assert_eq!(s.judged, 4);
        assert!(s.provisional);
        assert_eq!(s.coaching, None);
    }

    #[test]
    fn entry_far_too_late_counts_as_missed() {
        let s = four_entries([0.45, 0.0, 0.0, 0.0]);
        assert_eq!(s.entries[0].verdict, OnsetVerdict::NoEntry);
        assert_eq!((s.judged, s.missed, s.on_time), (3, 1, 3));
        assert_eq!(s.timing_accuracy, Some(0.75));
        assert_eq!(
            timing_readout(Some(&s)),
            "Timing: 3 of 4 entries on time · 1 missed · median on the beat"
        );
    }

    #[test]
    fn timing_readout_counts_entries_that_could_not_be_judged() {
        let mut s = four_entries([0.0, 0.0, 0.0, 0.0]);
        s.entries[3].verdict = OnsetVerdict::Unavailable;
        s.entries[3].offset_ms = None;
        s.judged = 3;
        s.on_time = 3;
        assert_eq!(
            timing_readout(Some(&s)),
            "Timing: 3 of 3 entries on time · median on the beat · 1 not judged"
        );
    }

    #[test]
    fn history_suffix_marks_uncalibrated_timing() {
        assert_eq!(history_timing_suffix(None), "");
        let mut s = four_entries([0.45, 0.0, 0.0, 0.0]);
        assert_eq!(history_timing_suffix(Some(&s)), " · Timing 75%");
        s.provisional = true;
        assert_eq!(
            history_timing_suffix(Some(&s)),
            " · Timing 75% (uncalibrated)"
        );
        s.timing_accuracy = None;
        assert_eq!(history_timing_suffix(Some(&s)), "");
    }

    #[test]
    fn voicing_tail_into_short_rest_still_judges_entry() {
        // The previous phrase rings 50 ms into a 200 ms rest; the singer then
        // stops and enters on time.
        let notes = vec![note(1, 0.0, 0.8), note(2, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP, A3_HZ, |t| {
            (0.0..0.85).contains(&t) || (1.0 - 1e-9..2.0).contains(&t)
        });
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let second = s.entries.iter().find(|e| e.note_id == 2).unwrap();
        assert_eq!(second.verdict, OnsetVerdict::OnTime, "{second:?}");
        assert!(second.offset_ms.unwrap().abs() < 1.0);
    }

    #[test]
    fn dropout_inside_held_voicing_is_not_an_entry() {
        // Voicing held through the rest with one 10 ms tracker dropout.
        let notes = vec![note(1, 0.0, 0.7), note(2, 1.0, 2.0)];
        let samples = track(0.0, 2.2, HOP, A3_HZ, |t| {
            t < 2.0 && !(0.95 - 1e-9..0.96 - 1e-9).contains(&t)
        });
        let s = score_onsets(&notes, &samples, config(Difficulty::Standard)).unwrap();
        let second = s.entries.iter().find(|e| e.note_id == 2).unwrap();
        assert_eq!(second.verdict, OnsetVerdict::Unavailable, "{second:?}");
    }

    #[test]
    fn shifted_key_names_the_sung_target() {
        let (notes, samples) = single_entry(1.0);
        let cfg = OnsetConfig {
            semitone_shift: 2,
            ..config(Difficulty::Standard)
        };
        let s = score_onsets(&notes, &samples, cfg).unwrap();
        assert_eq!(only_entry(&s).target_name, "B3");
    }
}
