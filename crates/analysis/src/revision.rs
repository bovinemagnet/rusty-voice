//! Melody revisions, undo/redo editing, and reanalysis review workflow (ANA-04).

use rusty_voice_scoring::{ConfidenceClass, NoteEvent, NoteSource};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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
    automatic_notes: Vec<NoteEvent>,
    current_notes: Vec<NoteEvent>,
    undo_stack: Vec<Vec<NoteEvent>>,
    redo_stack: Vec<Vec<NoteEvent>>,
    next_note_id: u64,
    dirty: bool,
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
            automatic_notes,
            current_notes,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_note_id: max_id + 1,
            dirty,
        }
    }

    #[must_use]
    pub fn notes(&self) -> &[NoteEvent] {
        &self.current_notes
    }

    #[must_use]
    pub fn automatic_notes(&self) -> &[NoteEvent] {
        &self.automatic_notes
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

    fn push_undo(&mut self) {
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
        self.dirty = self.current_notes != self.automatic_notes;
        true
    }

    /// Redoes the last undone edit.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.current_notes.clone());
        self.current_notes = next;
        self.dirty = self.current_notes != self.automatic_notes;
        true
    }

    /// Resets all targets back to the automatic analysis output (still undoable).
    pub fn reset_to_automatic(&mut self) {
        if self.current_notes == self.automatic_notes {
            return;
        }
        self.push_undo();
        self.current_notes = self.automatic_notes.clone();
        self.dirty = false;
    }

    /// Produces a new `MelodyRevision` child snapshot ready for persistence.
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
            parent_revision_id,
            notes: self.current_notes.clone(),
            user_modified: self.current_notes != self.automatic_notes,
            created_at_utc: now_utc,
        }
    }

    fn sort_notes(&mut self) {
        self.current_notes
            .sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    }
}

/// Review structure presented before reanalysis replaces user-corrected targets (ANA-04).
#[derive(Debug, Clone)]
pub struct ReanalysisReview {
    pub existing_user_edited_count: usize,
    pub proposed_automatic_notes: Vec<NoteEvent>,
    pub merged_preserving_user_edits: Vec<NoteEvent>,
    pub requires_user_confirmation: bool,
}

impl ReanalysisReview {
    /// Compares a fresh automatic reanalysis against an existing user-edited revision
    /// so user corrections are never silently overwritten.
    #[must_use]
    pub fn prepare(existing_revision: &MelodyRevision, new_auto_notes: Vec<NoteEvent>) -> Self {
        let user_edited: Vec<NoteEvent> = existing_revision
            .notes
            .iter()
            .filter(|n| n.source != NoteSource::Automatic || n.excluded || n.user_approved)
            .cloned()
            .collect();

        let existing_user_edited_count = user_edited.len();
        let requires_user_confirmation =
            existing_revision.user_modified && existing_user_edited_count > 0;

        // Build a merged candidate keeping user-edited time spans and taking new auto notes elsewhere.
        let mut merged: Vec<NoteEvent> = new_auto_notes
            .iter()
            .filter(|auto| {
                !user_edited
                    .iter()
                    .any(|u| u.start_sec < auto.end_sec && u.end_sec > auto.start_sec)
            })
            .cloned()
            .collect();
        merged.extend(user_edited);
        merged.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

        Self {
            existing_user_edited_count,
            proposed_automatic_notes: new_auto_notes,
            merged_preserving_user_edits: merged,
            requires_user_confirmation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
