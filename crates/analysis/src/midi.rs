//! MIDI melody import and export (PRD P1, Plan 13).
//!
//! Pure conversion between Standard MIDI File bytes and melody notes in seconds.
//! A sung melody has one note at a time, so each part is reduced to its top line.

use std::collections::{BTreeMap, HashMap};

use midly::{Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};
use rusty_voice_scoring::{NoteEvent, midi_to_note_name};

/// Lowest and highest keys a melody target may have (C1–C7), as in the editor.
const MIDI_KEYS: std::ops::RangeInclusive<u8> = 24..=96;
/// Shortest usable note, as in the editor. Notes starting closer together than
/// this are one chord.
const MIN_NOTE_SEC: f64 = 0.03;
/// Channel 10 (from 0 in the file) is percussion in General MIDI.
const PERCUSSION_CHANNEL: u8 = 9;
/// 120 BPM: the MIDI default, and the tempo exports are written at.
const DEFAULT_US_PER_BEAT: u32 = 500_000;
const EXPORT_TICKS_PER_BEAT: u16 = 480;

/// One melody note read from a MIDI file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MidiNote {
    pub start_sec: f64,
    pub end_sec: f64,
    pub midi: u8,
}

/// The notes of one MIDI track and channel, reduced to one note at a time.
#[derive(Debug, Clone, PartialEq)]
pub struct MidiPart {
    pub name: String,
    pub notes: Vec<MidiNote>,
    /// Lower chord notes left out in favour of the top note.
    pub chord_notes: usize,
    /// Notes left out for being outside C1–C7 or too short to sing.
    pub out_of_range: usize,
}

impl MidiPart {
    /// `Melody (3 notes, C4–E4)`.
    #[must_use]
    pub fn label(&self) -> String {
        let keys = || self.notes.iter().map(|n| n.midi);
        let key_name = |key: Option<u8>| midi_to_note_name(f64::from(key.unwrap_or(0)));
        format!(
            "{} ({} note{}, {}–{})",
            self.name,
            self.notes.len(),
            if self.notes.len() == 1 { "" } else { "s" },
            key_name(keys().min()),
            key_name(keys().max()),
        )
    }
}

/// Reads the singable parts of a MIDI file, split by track and channel, with the
/// file's tempo changes applied. Percussion and parts without a usable note are
/// left out.
pub fn read_midi_parts(bytes: &[u8]) -> Result<Vec<MidiPart>, String> {
    let unreadable = || "This is not a readable MIDI file.".to_string();
    let smf = Smf::parse(bytes).map_err(|_| unreadable())?;
    if smf.header.format == Format::Sequential {
        return Err("This MIDI file holds separate songs (format 2), which is unsupported.".into());
    }
    let ticks_per_beat = match smf.header.timing {
        Timing::Metrical(ticks) if ticks.as_int() > 0 => ticks.as_int(),
        Timing::Metrical(_) => return Err(unreadable()),
        Timing::Timecode(..) => {
            return Err("This MIDI file uses SMPTE timing, which is unsupported.".into());
        }
    };
    let tempo_map = TempoMap::new(&smf, ticks_per_beat);

    let mut parts = Vec::new();
    for (index, track) in smf.tracks.iter().enumerate() {
        let (name, channels) = read_track(track);
        let name = name.unwrap_or_else(|| format!("Track {}", index + 1));
        let several = channels.len() > 1;
        for (channel, ticks) in channels {
            let notes = ticks
                .into_iter()
                .map(|(start, end, midi)| MidiNote {
                    start_sec: tempo_map.seconds(start),
                    end_sec: tempo_map.seconds(end),
                    midi,
                })
                .collect();
            let name = if several {
                format!("{name}, channel {}", channel + 1)
            } else {
                name.clone()
            };
            parts.push(top_line(name, notes));
        }
    }
    parts.retain(|p| !p.notes.is_empty());
    if parts.is_empty() {
        return Err("This MIDI file has no melody notes between C1 and C7.".into());
    }
    Ok(parts)
}

/// A note as start tick, end tick and key.
type TickNote = (u64, u64, u8);

/// Reads a track's name and its notes by channel.
fn read_track(track: &[TrackEvent<'_>]) -> (Option<String>, BTreeMap<u8, Vec<TickNote>>) {
    let mut name = None;
    let mut channels: BTreeMap<u8, Vec<TickNote>> = BTreeMap::new();
    let mut sounding: HashMap<(u8, u8), u64> = HashMap::new();
    let mut tick = 0_u64;
    for event in track {
        tick += u64::from(event.delta.as_int());
        match event.kind {
            TrackEventKind::Meta(MetaMessage::TrackName(text)) if name.is_none() => {
                let text = String::from_utf8_lossy(text).trim().to_string();
                name = (!text.is_empty()).then_some(text);
            }
            TrackEventKind::Midi { channel, message } if channel != PERCUSSION_CHANNEL => {
                let (key, starts) = match message {
                    // A note-on with no velocity is a note-off.
                    MidiMessage::NoteOn { key, vel } => (key.as_int(), vel.as_int() > 0),
                    MidiMessage::NoteOff { key, .. } => (key.as_int(), false),
                    _ => continue,
                };
                let channel = channel.as_int();
                if let Some(start) = sounding.remove(&(channel, key)) {
                    channels
                        .entry(channel)
                        .or_default()
                        .push((start, tick, key));
                }
                if starts {
                    sounding.insert((channel, key), tick);
                }
            }
            _ => {}
        }
    }
    // Notes never ended last until the end of the track.
    for ((channel, key), start) in sounding {
        channels
            .entry(channel)
            .or_default()
            .push((start, tick, key));
    }
    (name, channels)
}

/// Reduces notes to one at a time: the top note of a chord, otherwise each new
/// note ends the one before.
fn top_line(name: String, mut notes: Vec<MidiNote>) -> MidiPart {
    let total = notes.len();
    notes.retain(|n| MIDI_KEYS.contains(&n.midi) && n.end_sec - n.start_sec >= MIN_NOTE_SEC);
    let out_of_range = total - notes.len();
    notes.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

    let mut line: Vec<MidiNote> = Vec::with_capacity(notes.len());
    let mut chord_notes = 0;
    for note in notes {
        match line.last_mut() {
            Some(last) if note.start_sec - last.start_sec < MIN_NOTE_SEC => {
                chord_notes += 1;
                if note.midi > last.midi {
                    last.midi = note.midi;
                    last.end_sec = note.end_sec;
                }
            }
            previous => {
                if let Some(last) = previous {
                    last.end_sec = last.end_sec.min(note.start_sec);
                }
                line.push(note);
            }
        }
    }
    MidiPart {
        name,
        notes: line,
        chord_notes,
        out_of_range,
    }
}

/// Converts ticks to seconds across tempo changes.
struct TempoMap {
    /// Start tick, start time and seconds per tick of each tempo, in order.
    spans: Vec<(u64, f64, f64)>,
}

impl TempoMap {
    fn new(smf: &Smf<'_>, ticks_per_beat: u16) -> Self {
        // Tempo events apply to every track, whichever track holds them.
        let mut changes = vec![(0, DEFAULT_US_PER_BEAT)];
        for track in &smf.tracks {
            let mut tick = 0_u64;
            for event in track {
                tick += u64::from(event.delta.as_int());
                if let TrackEventKind::Meta(MetaMessage::Tempo(us_per_beat)) = event.kind {
                    changes.push((tick, us_per_beat.as_int()));
                }
            }
        }
        changes.sort_by_key(|(tick, _)| *tick);

        let mut map = Self { spans: Vec::new() };
        for (tick, us_per_beat) in changes {
            let start_sec = map.seconds(tick);
            let sec_per_tick = f64::from(us_per_beat) / 1e6 / f64::from(ticks_per_beat);
            map.spans.push((tick, start_sec, sec_per_tick));
        }
        map
    }

    fn seconds(&self, tick: u64) -> f64 {
        let after = self.spans.partition_point(|(start, ..)| *start <= tick);
        let Some((start, start_sec, sec_per_tick)) = after.checked_sub(1).map(|i| self.spans[i])
        else {
            return 0.0;
        };
        start_sec + (tick - start) as f64 * sec_per_tick
    }
}

/// Writes the melody as a single-track MIDI file at 120 BPM. Accompaniment is left
/// out, pitches round to the nearest semitone and overlaps end at the next note.
#[must_use]
pub fn write_midi(notes: &[NoteEvent], track_name: &str) -> Vec<u8> {
    let ticks_per_sec = f64::from(EXPORT_TICKS_PER_BEAT) * 1e6 / f64::from(DEFAULT_US_PER_BEAT);
    let to_tick = |sec: f64| (sec.max(0.0) * ticks_per_sec).round() as u32;
    let mut melody: Vec<&NoteEvent> = notes.iter().filter(|n| !n.excluded).collect();
    melody.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

    let mut track = vec![
        TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Meta(MetaMessage::TrackName(track_name.as_bytes())),
        },
        TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Meta(MetaMessage::Tempo(DEFAULT_US_PER_BEAT.into())),
        },
    ];
    let mut now = 0_u32;
    let mut push = |tick: u32, message: MidiMessage| {
        track.push(TrackEvent {
            delta: (tick - now).into(),
            kind: TrackEventKind::Midi {
                channel: 0.into(),
                message,
            },
        });
        now = tick;
    };
    for (i, note) in melody.iter().enumerate() {
        let start = to_tick(note.start_sec);
        let next = melody.get(i + 1).map_or(u32::MAX, |n| to_tick(n.start_sec));
        let end = to_tick(note.end_sec).min(next);
        if end <= start {
            continue;
        }
        let key = (note.midi_center.round().clamp(0.0, 127.0) as u8).into();
        push(
            start,
            MidiMessage::NoteOn {
                key,
                vel: 96.into(),
            },
        );
        push(
            end,
            MidiMessage::NoteOff {
                key,
                vel: 64.into(),
            },
        );
    }
    track.push(TrackEvent {
        delta: 0.into(),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });

    let mut smf = Smf::new(Header::new(
        Format::SingleTrack,
        Timing::Metrical(EXPORT_TICKS_PER_BEAT.into()),
    ));
    smf.tracks.push(track);
    let mut bytes = Vec::new();
    smf.write(&mut bytes)
        .expect("writing MIDI to memory cannot fail");
    bytes
}
