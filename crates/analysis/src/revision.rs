//! Melody revisions, undo/redo editing, and reanalysis review workflow (ANA-04).

use std::collections::HashSet;

use rusty_voice_scoring::{ConfidenceClass, NoteEvent, NoteSource};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::midi::MidiNote;

/// Persisted immutable snapshot of a melody revision (PRD Section 8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MelodyRevision {
    pub id: String,
    pub analysis_id: String,
    pub parent_revision_id: Option<String>,
    pub notes: Vec<NoteEvent>,
    pub user_modified: bool,
    pub created_at_utc: String,
}

impl MelodyRevision {
    #[must_use]
    pub fn initial(analysis_id: impl Into<String>, notes: Vec<NoteEvent>, now_utc: String) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            analysis_id: analysis_id.into(),
            parent_revision_id: None,
            notes,
            user_modified: false,
            created_at_utc: now_utc,
        }
    }
}

/// Interactive melody editor with full undo/redo and reset to automatic targets (ANA-04).
#[derive(Debug, Clone)]
pub struct MelodyEditor {
    /// What the analysis found, if it could be read.
    automatic_notes: Option<Vec<NoteEvent>>,
    current_notes: Vec<NoteEvent>,
    undo_stack: Vec<Vec<NoteEvent>>,
    redo_stack: Vec<Vec<NoteEvent>>,
    next_note_id: u64,
    dirty: bool,
    /// How many edits could be undone when the singer took the whole analysis with a reset.
    /// Undoing more than that undoes the reset (Plan 46).
    reset_at: Option<usize>,
}

impl MelodyEditor {
    /// Creates an editor initialized with automatic notes and the current revision's notes.
    #[must_use]
    pub fn new(automatic_notes: Vec<NoteEvent>, current_notes: Vec<NoteEvent>) -> Self {
        let max_id = automatic_notes
            .iter()
            .chain(current_notes.iter())
            .map(|n| n.id)
            .max()
            .unwrap_or(0);
        let dirty = automatic_notes != current_notes;
        Self {
            automatic_notes: Some(automatic_notes),
            current_notes,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_note_id: max_id + 1,
            dirty,
            reset_at: None,
        }
    }

    /// Creates an editor for a melody whose analysis could not be read. It cannot be reset,
    /// and counts as corrected, as nothing tells that it is not (Plan 47).
    #[must_use]
    pub fn without_analysis(current_notes: Vec<NoteEvent>) -> Self {
        Self {
            automatic_notes: None,
            dirty: true,
            ..Self::new(Vec::new(), current_notes)
        }
    }

    #[must_use]
    pub fn notes(&self) -> &[NoteEvent] {
        &self.current_notes
    }

    #[must_use]
    pub fn automatic_notes(&self) -> &[NoteEvent] {
        self.automatic_notes.as_deref().unwrap_or_default()
    }

    /// Whether there are automatic notes to go back to, even if the analysis found none.
    #[must_use]
    pub const fn can_reset(&self) -> bool {
        self.automatic_notes.is_some()
    }

    fn is_corrected(&self) -> bool {
        self.automatic_notes.as_ref() != Some(&self.current_notes)
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Whether the melody was made from the whole analysis, by a reset that still stands.
    fn is_reset(&self) -> bool {
        self.reset_at.is_some_and(|at| self.undo_stack.len() >= at)
    }

    fn push_undo(&mut self) {
        if !self.is_reset() {
            self.reset_at = None;
        }
        self.undo_stack.push(self.current_notes.clone());
        self.redo_stack.clear();
        self.dirty = true;
    }

    /// Moves a target note's pitch centre to `new_midi` (and marks it approved & edited).
    pub fn move_note_pitch(&mut self, note_id: u64, new_midi: f64) -> bool {
        let Some(idx) = self.current_notes.iter().position(|n| n.id == note_id) else {
            return false;
        };
        self.push_undo();
        let note = &mut self.current_notes[idx];
        note.midi_center = new_midi.clamp(24.0, 96.0);
        note.source = NoteSource::UserEdited;
        note.user_approved = true;
        note.confidence = ConfidenceClass::Reliable;
        true
    }

    /// Updates a target note's start and end boundaries in seconds.
    pub fn adjust_note_bounds(
        &mut self,
        note_id: u64,
        new_start_sec: f64,
        new_end_sec: f64,
    ) -> bool {
        if new_end_sec <= new_start_sec + 0.03 {
            return false;
        }
        let Some(idx) = self.current_notes.iter().position(|n| n.id == note_id) else {
            return false;
        };
        self.push_undo();
        let note = &mut self.current_notes[idx];
        note.start_sec = new_start_sec.max(0.0);
        note.end_sec = new_end_sec;
        note.start_frame = (note.start_sec * f64::from(note.sample_rate_hz)).round() as i64;
        note.end_frame = (note.end_sec * f64::from(note.sample_rate_hz)).round() as i64;
        note.source = NoteSource::UserEdited;
        self.sort_notes();
        true
    }

    /// Inserts a new user-authored target note.
    pub fn insert_note(
        &mut self,
        start_sec: f64,
        end_sec: f64,
        sample_rate_hz: u32,
        midi: f64,
    ) -> Option<u64> {
        if end_sec <= start_sec + 0.03 {
            return None;
        }
        self.push_undo();
        let id = self.next_note_id;
        self.next_note_id += 1;
        let mut note = NoteEvent::new(
            id,
            start_sec.max(0.0),
            end_sec,
            sample_rate_hz,
            midi.clamp(24.0, 96.0),
            ConfidenceClass::Reliable,
            1.0,
        );
        note.source = NoteSource::UserInserted;
        note.user_approved = true;
        self.current_notes.push(note);
        self.sort_notes();
        Some(id)
    }

    /// Deletes a note event.
    pub fn delete_note(&mut self, note_id: u64) -> bool {
        let Some(idx) = self.current_notes.iter().position(|n| n.id == note_id) else {
            return false;
        };
        self.push_undo();
        self.current_notes.remove(idx);
        true
    }

    /// Marks or unmarks a note as accompaniment (excluded from scoring and fit).
    pub fn set_excluded(&mut self, note_id: u64, excluded: bool) -> bool {
        let Some(idx) = self.current_notes.iter().position(|n| n.id == note_id) else {
            return false;
        };
        self.push_undo();
        let note = &mut self.current_notes[idx];
        note.excluded = excluded;
        note.source = NoteSource::UserEdited;
        true
    }

    /// Explicitly approves an ambiguous note as a valid lead vocal target.
    pub fn approve_note(&mut self, note_id: u64) -> bool {
        let Some(idx) = self.current_notes.iter().position(|n| n.id == note_id) else {
            return false;
        };
        self.push_undo();
        let note = &mut self.current_notes[idx];
        note.user_approved = true;
        note.excluded = false;
        note.confidence = ConfidenceClass::Reliable;
        note.source = NoteSource::UserEdited;
        true
    }

    /// Undoes the last edit.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.current_notes.clone());
        self.current_notes = prev;
        self.dirty = self.is_corrected();
        true
    }

    /// Redoes the last undone edit.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.current_notes.clone());
        self.current_notes = next;
        self.dirty = self.is_corrected();
        true
    }

    /// Resets all targets back to the automatic analysis output (still undoable). Does
    /// nothing if that could not be read.
    pub fn reset_to_automatic(&mut self) {
        let Some(automatic_notes) = self.automatic_notes.clone() else {
            return;
        };
        if self.current_notes == automatic_notes {
            return;
        }
        self.push_undo();
        self.current_notes = automatic_notes;
        self.dirty = false;
        self.reset_at.get_or_insert(self.undo_stack.len());
    }

    /// Replaces the whole melody with imported notes as one undoable edit (Plan 13).
    pub fn replace_notes(&mut self, notes: &[MidiNote], sample_rate_hz: u32) {
        self.push_undo();
        self.current_notes = notes
            .iter()
            .zip(self.next_note_id..)
            .map(|(n, id)| {
                let mut note = NoteEvent::new(
                    id,
                    n.start_sec,
                    n.end_sec,
                    sample_rate_hz,
                    f64::from(n.midi),
                    ConfidenceClass::Reliable,
                    1.0,
                );
                note.source = NoteSource::UserInserted;
                note.user_approved = true;
                note
            })
            .collect();
        self.next_note_id += notes.len() as u64;
    }

    /// Moves the whole melody so its first note starts at `start_sec`. Returns
    /// whether anything moved.
    pub fn start_at(&mut self, start_sec: f64) -> bool {
        let Some(first) = self.current_notes.first() else {
            return false;
        };
        let offset = start_sec.max(0.0) - first.start_sec;
        if offset == 0.0 {
            return false;
        }
        self.push_undo();
        for note in &mut self.current_notes {
            let (start, end) = (note.start_sec + offset, note.end_sec + offset);
            set_note_times(note, start, end);
            if note.source == NoteSource::Automatic {
                // A correction, so reanalysis asks before replacing it (ANA-04).
                note.source = NoteSource::UserEdited;
            }
        }
        true
    }

    /// Removes notes past the end of the song and shortens one that runs over it.
    /// Returns whether anything changed.
    pub fn trim_to(&mut self, duration_sec: f64) -> bool {
        if self.current_notes.iter().all(|n| n.end_sec <= duration_sec) {
            return false;
        }
        self.push_undo();
        self.current_notes.retain(|n| !starts_past(n, duration_sec));
        for note in &mut self.current_notes {
            if note.end_sec > duration_sec {
                set_note_times(note, note.start_sec, duration_sec);
            }
        }
        true
    }

    /// Notes that [`Self::trim_to`] would remove.
    #[must_use]
    pub fn notes_past(&self, duration_sec: f64) -> usize {
        self.current_notes
            .iter()
            .filter(|n| starts_past(n, duration_sec))
            .count()
    }

    /// Produces a new `MelodyRevision` child snapshot ready for persistence. After a reset it
    /// has no parent, so that nothing removed before is remembered (Plan 46).
    #[must_use]
    pub fn commit_revision(
        &self,
        analysis_id: impl Into<String>,
        parent_revision_id: Option<String>,
        now_utc: String,
    ) -> MelodyRevision {
        MelodyRevision {
            id: Uuid::new_v4().to_string(),
            analysis_id: analysis_id.into(),
            parent_revision_id: parent_revision_id.filter(|_| !self.is_reset()),
            notes: self.current_notes.clone(),
            user_modified: self.is_corrected(),
            created_at_utc: now_utc,
        }
    }

    fn sort_notes(&mut self) {
        self.current_notes
            .sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    }
}

fn set_note_times(note: &mut NoteEvent, start_sec: f64, end_sec: f64) {
    note.start_sec = start_sec;
    note.end_sec = end_sec;
    note.start_frame = (start_sec * f64::from(note.sample_rate_hz)).round() as i64;
    note.end_frame = (end_sec * f64::from(note.sample_rate_hz)).round() as i64;
}

/// Whether too little of `note` lies before the end of the song to be a target.
fn starts_past(note: &NoteEvent, duration_sec: f64) -> bool {
    note.end_sec > duration_sec && duration_sec - note.start_sec < 0.03
}

/// Gives a new ID to each note that repeats the ID of an earlier one. Notes are edited by
/// ID, and every analysis numbers its own from 1.
pub fn separate_note_ids(notes: &mut [NoteEvent]) {
    let mut next_id = notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
    let mut seen = HashSet::new();
    for note in notes {
        if !seen.insert(note.id) {
            note.id = next_id;
            next_id += 1;
        }
    }
}

/// Whether the singer changed, added or judged this note, so that a merge keeps it.
#[must_use]
pub fn is_correction(note: &NoteEvent) -> bool {
    note.source != NoteSource::Automatic || note.excluded || note.user_approved
}

/// Where the analysis has a note and the melody made from it has none, which is what the
/// singer removed, and what was `removed_before` that analysis and still has no note.
/// Compared by time, as every analysis numbers its notes from 1.
#[must_use]
pub fn removed_spans(
    auto_notes: &[NoteEvent],
    removed_before: &[(f64, f64)],
    melody: &[NoteEvent],
) -> Vec<(f64, f64)> {
    let mut known: Vec<(f64, f64)> = auto_notes
        .iter()
        .map(|n| (n.start_sec, n.end_sec))
        .chain(removed_before.iter().copied())
        .collect();
    known.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Joined where they overlap, so that no time counts twice.
    let mut spans: Vec<(f64, f64)> = Vec::new();
    for (start, end) in known {
        match spans.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => spans.push((start, end)),
        }
    }
    for note in melody {
        spans = spans
            .into_iter()
            .flat_map(|(start, end)| {
                [
                    (start, end.min(note.start_sec)),
                    (start.max(note.end_sec), end),
                ]
            })
            .filter(|(start, end)| end > start)
            .collect();
    }
    spans
}

/// Whether more than half of `note` lies in `spans`.
fn mostly_in(note: &NoteEvent, spans: &[(f64, f64)]) -> bool {
    let inside: f64 = spans
        .iter()
        .map(|(start, end)| (end.min(note.end_sec) - start.max(note.start_sec)).max(0.0))
        .sum();
    inside * 2.0 > note.end_sec - note.start_sec
}

/// Review structure presented before reanalysis replaces user-corrected targets (ANA-04).
#[derive(Debug, Clone)]
pub struct ReanalysisReview {
    pub existing_user_edited_count: usize,
    pub proposed_automatic_notes: Vec<NoteEvent>,
    pub merged_preserving_user_edits: Vec<NoteEvent>,
    /// New notes left out of the merge because the singer removed what was there.
    pub left_out_count: usize,
    /// Whether the merge differs from the new analysis, or remembers something removed.
    pub merge_has_corrections: bool,
    pub requires_user_confirmation: bool,
}

impl ReanalysisReview {
    /// Compares a fresh automatic reanalysis against an existing user-edited revision
    /// so user corrections are never silently overwritten. `old_auto_notes` are those of the
    /// analysis that the revision corrects, and show what was removed from it. What was
    /// `removed_before` that analysis stays removed too, even if it found nothing there.
    #[must_use]
    pub fn prepare(
        existing_revision: &MelodyRevision,
        old_auto_notes: &[NoteEvent],
        removed_before: &[(f64, f64)],
        new_auto_notes: Vec<NoteEvent>,
    ) -> Self {
        let user_edited: Vec<NoteEvent> = existing_revision
            .notes
            .iter()
            .filter(|n| is_correction(n))
            .cloned()
            .collect();

        let existing_user_edited_count = user_edited.len();
        let removed = removed_spans(old_auto_notes, removed_before, &existing_revision.notes);
        // Deleting notes is a correction too, but leaves none to count.
        let requires_user_confirmation = existing_revision.user_modified || !removed.is_empty();

        // Build a merged candidate keeping user-edited time spans and taking new auto notes
        // elsewhere, but not where the singer removed what was there.
        let mut merged: Vec<NoteEvent> = new_auto_notes
            .iter()
            .filter(|auto| {
                !user_edited
                    .iter()
                    .any(|u| u.start_sec < auto.end_sec && u.end_sec > auto.start_sec)
            })
            .cloned()
            .collect();
        let new_count = merged.len();
        merged.retain(|auto| !mostly_in(auto, &removed));
        let left_out_count = new_count - merged.len();
        // New notes come first and keep their IDs, so they still equal the analysis.
        merged.extend(user_edited);
        separate_note_ids(&mut merged);
        merged.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

        let merge_has_corrections =
            merged != new_auto_notes || !removed_spans(&[], &removed, &merged).is_empty();

        Self {
            existing_user_edited_count,
            proposed_automatic_notes: new_auto_notes,
            merged_preserving_user_edits: merged,
            left_out_count,
            merge_has_corrections,
            requires_user_confirmation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A melody saved after a reset starts anew, unless the reset was undone (Plan 46).
    #[test]
    fn a_reset_melody_has_no_parent() {
        let note = |id| {
            let at = id as f64;
            NoteEvent::new(id, at, at + 0.5, 100, 60.0, ConfidenceClass::Reliable, 0.9)
        };
        let parent = |ed: &MelodyEditor| {
            let rev = ed.commit_revision("a", Some("before".into()), String::new());
            rev.parent_revision_id
        };
        let kept = Some("before".to_string());
        let mut ed = MelodyEditor::new(vec![note(1)], vec![note(1), note(2)]);
        assert!(ed.delete_note(1));
        assert_eq!(parent(&ed), kept);
        ed.reset_to_automatic();
        assert_eq!(parent(&ed), None);
        // Later edits, and another reset, are made to the same whole analysis.
        assert!(ed.move_note_pitch(1, 62.0));
        assert_eq!(parent(&ed), None);
        ed.reset_to_automatic();
        assert!(ed.undo() && ed.undo());
        assert_eq!(parent(&ed), None);
        assert!(ed.undo());
        assert_eq!(parent(&ed), kept);
        assert!(ed.redo());
        assert_eq!(parent(&ed), None);
        // An edit in its place ends it for good.
        assert!(ed.undo() && ed.delete_note(2));
        assert_eq!(parent(&ed), kept);

        // A reset that changes nothing could not be undone, so it does not count.
        let mut ed = MelodyEditor::new(vec![note(1)], vec![note(1)]);
        ed.reset_to_automatic();
        assert_eq!(parent(&ed), kept);
    }

    #[test]
    fn edit_undo_redo_reset_and_reanalysis_review() {
        let auto = vec![NoteEvent::new(
            1,
            1.0,
            2.0,
            48_000,
            57.0,
            ConfidenceClass::Ambiguous,
            0.4,
        )];
        let mut ed = MelodyEditor::new(auto.clone(), auto.clone());
        assert!(ed.move_note_pitch(1, 59.0));
        assert_eq!(ed.notes()[0].midi_center, 59.0);
        assert_eq!(ed.notes()[0].confidence, ConfidenceClass::Reliable);

        let inserted_id = ed.insert_note(2.5, 3.5, 48_000, 62.0).unwrap();
        assert_eq!(ed.notes().len(), 2);

        assert!(ed.set_excluded(inserted_id, true));
        assert!(
            ed.notes()
                .iter()
                .find(|n| n.id == inserted_id)
                .unwrap()
                .excluded
        );

        assert!(ed.undo());
        assert!(
            !ed.notes()
                .iter()
                .find(|n| n.id == inserted_id)
                .unwrap()
                .excluded
        );
        assert!(ed.redo());
        assert!(
            ed.notes()
                .iter()
                .find(|n| n.id == inserted_id)
                .unwrap()
                .excluded
        );

        let rev = ed.commit_revision("ana-1", None, "2026-12-15T00:00:00Z".into());
        let review = ReanalysisReview::prepare(
            &rev,
            &auto,
            &[],
            vec![
                NoteEvent::new(10, 1.0, 2.0, 48_000, 56.0, ConfidenceClass::Reliable, 0.9),
                NoteEvent::new(11, 4.0, 5.0, 48_000, 60.0, ConfidenceClass::Reliable, 0.9),
            ],
        );
        assert!(review.requires_user_confirmation);
        assert_eq!(review.existing_user_edited_count, 2);
        // Merged keeps user edit at 1..2s (59.0) and adds new auto note at 4..5s (60.0).
        assert!(
            review
                .merged_preserving_user_edits
                .iter()
                .any(|n| (n.midi_center - 59.0).abs() < 1e-6)
        );
        assert!(
            review
                .merged_preserving_user_edits
                .iter()
                .any(|n| (n.midi_center - 60.0).abs() < 1e-6)
        );

        ed.reset_to_automatic();
        assert_eq!(ed.notes(), &auto[..]);
    }

    fn imported_editor() -> MelodyEditor {
        let auto = vec![NoteEvent::new(
            7,
            1.0,
            2.0,
            48_000,
            57.0,
            ConfidenceClass::Ambiguous,
            0.4,
        )];
        let mut ed = MelodyEditor::new(auto.clone(), auto);
        let note = |start_sec, end_sec, midi| MidiNote {
            start_sec,
            end_sec,
            midi,
        };
        ed.replace_notes(
            &[note(1.0, 1.5, 60), note(2.0, 3.0, 62), note(4.0, 5.0, 64)],
            48_000,
        );
        ed
    }

    fn times(ed: &MelodyEditor) -> Vec<(f64, f64)> {
        ed.notes()
            .iter()
            .map(|n| (n.start_sec, n.end_sec))
            .collect()
    }

    /// Notes are edited by ID, and every analysis numbers its own from 1.
    #[test]
    fn merged_notes_never_share_an_id() {
        let note = |id, start, end| {
            NoteEvent::new(id, start, end, 48_000, 57.0, ConfidenceClass::Reliable, 0.9)
        };
        let auto = vec![note(1, 0.0, 1.0), note(2, 2.0, 3.0)];
        let mut ed = MelodyEditor::new(auto.clone(), auto.clone());
        assert!(ed.move_note_pitch(2, 60.0));
        let rev = ed.commit_revision("ana-1", None, String::new());
        let new = vec![note(1, 0.0, 0.4), note(2, 0.5, 1.0), note(3, 4.0, 5.0)];
        let merged =
            ReanalysisReview::prepare(&rev, &auto, &[], new.clone()).merged_preserving_user_edits;
        let ids: Vec<u64> = merged.iter().map(|n| n.id).collect();
        // The new notes still equal the analysis; the corrected one is renumbered.
        assert_eq!(ids, [1, 2, 4, 3]);
        assert_eq!(merged[2].midi_center, 60.0);

        // With no corrections there is nothing to clash with, so nothing is changed.
        let plain = MelodyRevision::initial("ana-1", vec![note(1, 0.0, 1.0)], String::new());
        let merged = ReanalysisReview::prepare(&plain, &plain.notes, &[], new.clone())
            .merged_preserving_user_edits;
        assert_eq!(merged, new);
    }

    fn analysed(times: &[(f64, f64)]) -> Vec<NoteEvent> {
        (1..)
            .zip(times)
            .map(|(id, &(start, end))| {
                NoteEvent::new(id, start, end, 48_000, 57.0, ConfidenceClass::Reliable, 0.9)
            })
            .collect()
    }

    /// Merges new notes at `new` into the edited melody: the times left, and how many of
    /// the new notes were left out.
    fn merge(ed: &MelodyEditor, new: &[(f64, f64)]) -> (Vec<(f64, f64)>, usize) {
        let rev = ed.commit_revision("ana-1", None, String::new());
        let review = ReanalysisReview::prepare(&rev, ed.automatic_notes(), &[], analysed(new));
        let merged = MelodyEditor::new(Vec::new(), review.merged_preserving_user_edits);
        (times(&merged), review.left_out_count)
    }

    #[test]
    fn merging_leaves_out_notes_where_one_was_deleted() {
        let auto = analysed(&[(0.0, 1.0), (2.0, 3.0), (4.0, 5.0)]);
        let mut ed = MelodyEditor::new(auto.clone(), auto);
        assert!(ed.delete_note(2));
        let gone = |new: &[(f64, f64)]| assert_eq!(merge(&ed, new), (vec![], new.len()), "{new:?}");
        gone(&[(2.0, 3.0)]);
        gone(&[(2.1, 2.9)]);
        gone(&[(2.0, 2.4), (2.5, 3.0)]);
        // Mostly where the deleted note was.
        gone(&[(2.0, 3.6)]);

        let kept = |new: &[(f64, f64)]| assert_eq!(merge(&ed, new), (new.to_vec(), 0), "{new:?}");
        kept(&[(0.0, 1.0), (4.0, 5.0)]);
        // Only touching it, or no more than half where it was.
        kept(&[(1.0, 2.0), (3.0, 4.0)]);
        kept(&[(2.5, 3.5)]);
        // Where nothing was found before.
        kept(&[(6.0, 7.0)]);
    }

    /// Time that the singer cleared in another way stays clear too.
    #[test]
    fn merging_leaves_out_notes_where_one_was_shortened_moved_or_replaced() {
        let auto = analysed(&[(0.0, 1.0), (4.0, 6.0)]);
        let edited = |edit: &dyn Fn(&mut MelodyEditor)| {
            let mut ed = MelodyEditor::new(auto.clone(), auto.clone());
            edit(&mut ed);
            ed
        };
        let shortened = edited(&|ed| assert!(ed.adjust_note_bounds(2, 4.0, 5.0)));
        assert_eq!(merge(&shortened, &[(5.2, 6.0)]), (vec![(4.0, 5.0)], 1));
        // The corrected note already stands for this one.
        assert_eq!(merge(&shortened, &[(4.0, 6.0)]), (vec![(4.0, 5.0)], 0));

        let moved = edited(&|ed| assert!(ed.start_at(10.0)));
        let there = vec![(10.0, 11.0), (14.0, 16.0)];
        assert_eq!(merge(&moved, &[(0.0, 1.0), (4.0, 6.0)]), (there, 2));

        let imported = edited(&|ed| {
            let note = MidiNote {
                start_sec: 0.0,
                end_sec: 1.0,
                midi: 60,
            };
            ed.replace_notes(&[note], 48_000);
        });
        assert_eq!(
            merge(&imported, &[(4.0, 6.0), (7.0, 8.0)]),
            (vec![(0.0, 1.0), (7.0, 8.0)], 1)
        );
    }

    /// Every analysis numbers its notes from 1, so the singer's own note may have the ID
    /// of the one left out.
    #[test]
    fn a_deleted_note_stays_deleted_through_later_merges() {
        let auto = analysed(&[(4.0, 5.0)]);
        let mut ed = MelodyEditor::new(auto.clone(), auto);
        assert!(ed.delete_note(1));
        assert_eq!(ed.insert_note(0.0, 1.0, 48_000, 60.0), Some(2));
        let new = analysed(&[(2.0, 3.0), (4.0, 5.0)]);
        for _ in 0..3 {
            let rev = ed.commit_revision("ana-1", None, String::new());
            let review = ReanalysisReview::prepare(&rev, ed.automatic_notes(), &[], new.clone());
            ed = MelodyEditor::new(new.clone(), review.merged_preserving_user_edits);
            assert_eq!(times(&ed), [(0.0, 1.0), (2.0, 3.0)]);
            assert_eq!(review.left_out_count, 1);
        }
    }

    /// An analysis that misses a deleted note must not make a later one bring it back.
    #[test]
    fn what_was_removed_earlier_stays_removed() {
        let spans = |auto: &[(f64, f64)], before: &[(f64, f64)], melody: &[(f64, f64)]| {
            removed_spans(&analysed(auto), before, &analysed(melody))
        };
        assert_eq!(spans(&[], &[(2.0, 3.0)], &[]), [(2.0, 3.0)]);
        // A note there now, whoever put it there, takes its place.
        assert_eq!(spans(&[], &[(2.0, 3.0)], &[(1.0, 3.0)]), []);
        assert_eq!(spans(&[], &[(2.0, 3.0)], &[(2.5, 3.5)]), [(2.0, 2.5)]);
        // Time removed both then and now is one stretch, whichever began first.
        let both = [(1.0, 4.0), (6.0, 7.0)];
        assert_eq!(spans(&[(2.0, 4.0), (6.0, 7.0)], &[(1.0, 3.0)], &[]), both);
        assert_eq!(spans(&[(1.0, 4.0), (6.0, 7.0)], &[(2.0, 3.0)], &[]), both);
    }

    #[test]
    fn a_merge_uses_and_reports_what_was_removed_earlier() {
        let ed = MelodyEditor::new(Vec::new(), Vec::new());
        let rev = ed.commit_revision("ana-2", None, String::new());
        let review =
            |new: &[(f64, f64)]| ReanalysisReview::prepare(&rev, &[], &[(2.0, 3.0)], analysed(new));
        let missed = review(&[]);
        assert!(!rev.user_modified && missed.requires_user_confirmation);
        assert_eq!(missed.left_out_count, 0);
        assert!(missed.merge_has_corrections, "the removal is still known");

        let found = review(&[(2.0, 3.0), (4.0, 5.0)]);
        assert_eq!(found.left_out_count, 1);
        assert_eq!(found.merged_preserving_user_edits.len(), 1);
        assert!(found.merge_has_corrections);

        // Mostly beside it, so it is added, and nothing removed is left to know about.
        let covered = review(&[(0.0, 5.0)]);
        assert_eq!(covered.left_out_count, 0);
        assert!(!covered.merge_has_corrections);
    }

    #[test]
    fn replacing_the_melody_is_one_undo_step_with_fresh_ids() {
        let mut ed = imported_editor();
        assert_eq!(times(&ed), [(1.0, 1.5), (2.0, 3.0), (4.0, 5.0)]);
        let ids: Vec<u64> = ed.notes().iter().map(|n| n.id).collect();
        assert_eq!(ids, [8, 9, 10], "ids never repeat the analysed notes' ids");
        for n in ed.notes() {
            assert!(n.is_eligible());
            assert_eq!(n.source, NoteSource::UserInserted);
        }
        assert_eq!(ed.notes()[1].midi_center, 62.0);
        assert_eq!(ed.notes()[1].start_frame, 96_000);
        assert!(ed.is_dirty());
        assert!(ed.undo());
        assert_eq!(ed.notes(), ed.automatic_notes());
        assert!(!ed.can_undo());
    }

    #[test]
    fn start_at_moves_every_note_together() {
        let mut ed = imported_editor();
        assert!(ed.start_at(3.5));
        assert_eq!(times(&ed), [(3.5, 4.0), (4.5, 5.5), (6.5, 7.5)]);
        assert_eq!(ed.notes()[2].end_frame, 360_000);
        assert!(ed.start_at(0.0));
        assert_eq!(times(&ed), [(0.0, 0.5), (1.0, 2.0), (3.0, 4.0)]);
        // Already there: nothing changes and there is nothing extra to undo.
        assert!(!ed.start_at(0.0));
        assert!(ed.undo());
        assert_eq!(ed.notes()[0].start_sec, 3.5);

        let mut empty = MelodyEditor::new(Vec::new(), Vec::new());
        assert!(!empty.start_at(1.0));
        assert!(!empty.can_undo());
    }

    #[test]
    fn trim_drops_late_notes_and_shortens_the_last() {
        let mut ed = imported_editor();
        assert_eq!(ed.notes_past(5.0), 0);
        assert!(!ed.trim_to(5.0));
        assert_eq!(ed.notes_past(2.5), 1);
        assert_eq!(ed.notes().len(), 3, "counting changes nothing");
        assert!(ed.trim_to(2.5));
        assert_eq!(times(&ed), [(1.0, 1.5), (2.0, 2.5)]);
        assert_eq!(ed.notes()[1].end_frame, 120_000);
        assert!(ed.undo());
        assert_eq!(times(&ed), [(1.0, 1.5), (2.0, 3.0), (4.0, 5.0)]);
        // A sliver too short to sing is dropped, not kept as a target.
        assert!(ed.trim_to(2.02));
        assert_eq!(times(&ed), [(1.0, 1.5)]);
    }
}
