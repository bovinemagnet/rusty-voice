//! Local SQLite persistence for tracks, analyses, melody revisions, singer
//! profiles, device calibrations, practice presets, attempts, and resumable
//! analysis queue state (LIB-02, LIB-03, ANA-04, PRO-01, AUD-03, HIS-01, Section 8).

use std::collections::HashSet;
use std::path::Path;

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use rusty_voice_analysis::{
    AnalysisInputMode, AnalysisJob, AnalysisJobState, AnalysisMethod, AnalysisQualityState,
    AnalysisResult, MelodyRevision, ReanalysisReview, is_correction, removed_spans,
    separate_note_ids,
};
use rusty_voice_scoring::{
    Difficulty, NoteEvent, PhraseScoreSummary, RangeSummary, SingerProfile, VocalRange,
};
use rusty_voice_transport::{DeviceRouteSignature, PracticeMode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

/// Current SQLite schema version tracked via `PRAGMA user_version`.
pub const CURRENT_SCHEMA_VERSION: i32 = 3;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// High-level analysis status stored on a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackAnalysisStatus {
    Unanalysed,
    Queued,
    Analysing,
    Ready,
    NeedsReview,
    NoReliableVocals,
    Failed,
}

impl TrackAnalysisStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unanalysed => "unanalysed",
            Self::Queued => "queued",
            Self::Analysing => "analysing",
            Self::Ready => "ready",
            Self::NeedsReview => "needs_review",
            Self::NoReliableVocals => "no_reliable_vocals",
            Self::Failed => "failed",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "queued" => Self::Queued,
            "analysing" => Self::Analysing,
            "ready" => Self::Ready,
            "needs_review" => Self::NeedsReview,
            "no_reliable_vocals" => Self::NoReliableVocals,
            "failed" => Self::Failed,
            _ => Self::Unanalysed,
        }
    }
}

impl From<AnalysisQualityState> for TrackAnalysisStatus {
    fn from(quality: AnalysisQualityState) -> Self {
        match quality {
            AnalysisQualityState::Usable => Self::Ready,
            AnalysisQualityState::ProvisionalNeedsReview => Self::NeedsReview,
            AnalysisQualityState::InsufficientVocalEvidence => Self::NoReliableVocals,
        }
    }
}

/// Track catalogue record (PRD Section 8).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackRecord {
    pub id: String,
    pub source_path: String,
    pub content_hash: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: f64,
    pub sample_rate_hz: u32,
    pub format_label: String,
    pub available: bool,
    pub analysis_status: TrackAnalysisStatus,
    pub subjective_comfort_rating: Option<u8>,
}

/// Saved device calibration keyed by route & stream signature (AUD-03).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationRecord {
    pub signature: DeviceRouteSignature,
    pub measured_offset_sec: f64,
    pub manual_offset_sec: f64,
    pub calibrated_at_utc: String,
}

/// Saved practice preset / A–B loop / preferred key per song and singer (PRA-04, Core Journey 1 & 2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PracticePreset {
    pub id: String,
    pub profile_id: String,
    pub track_id: String,
    pub name: String,
    pub loop_start_frame: Option<i64>,
    pub loop_end_frame: Option<i64>,
    pub loop_sample_rate_hz: u32,
    pub loop_enabled: bool,
    pub semitone_shift: i8,
    pub guide_level: f32,
    pub difficulty: Difficulty,
    pub updated_at_utc: String,
}

/// Immutable practice & calibration snapshot recorded with each saved attempt (HIS-01, Plan 2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptSettingsSnapshot {
    pub practice_mode: PracticeMode,
    pub guide_vocal_level: f32,
    pub count_in_enabled: bool,
    pub scoring_tolerance_cents: f64,
    pub calibration_signature: Option<DeviceRouteSignature>,
    pub measured_offset_ms: f64,
    pub manual_offset_ms: f64,
    /// Playback speed of the pass; attempts saved before speed control load as 1.0.
    #[serde(default = "full_speed")]
    pub playback_speed: f64,
    /// Octave the singer practised relative to the written melody (−1, 0, +1);
    /// attempts saved before octave practice load as 0 (Plan 11).
    #[serde(default)]
    pub octave_shift: i8,
}

const fn full_speed() -> f64 {
    1.0
}

impl Default for AttemptSettingsSnapshot {
    fn default() -> Self {
        Self {
            practice_mode: PracticeMode::SingAlong,
            guide_vocal_level: 1.0,
            count_in_enabled: true,
            scoring_tolerance_cents: Difficulty::Standard.tolerance_cents(),
            calibration_signature: None,
            measured_offset_ms: 0.0,
            manual_offset_ms: 0.0,
            playback_speed: full_speed(),
            octave_shift: 0,
        }
    }
}

/// Saved local practice attempt summary without retaining raw mic audio (HIS-01).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub id: String,
    pub profile_id: String,
    pub track_id: String,
    pub melody_revision_id: String,
    pub semitone_shift: i8,
    pub difficulty: Difficulty,
    pub phrase_start_sec: Option<f64>,
    pub phrase_end_sec: Option<f64>,
    pub calibrated: bool,
    pub completion_status: String,
    pub summary: PhraseScoreSummary,
    #[serde(default)]
    pub settings_snapshot: AttemptSettingsSnapshot,
    pub created_at_utc: String,
}

impl AttemptRecord {
    /// Returns `true` if two attempts were recorded under like-for-like conditions
    /// (same profile, track, melody revision, phrase window, key shift, practised
    /// octave, difficulty, scoring tolerance and playback speed) per HIS-01 and
    /// Plans 2, 8 and 11.
    #[must_use]
    pub fn is_comparable_to(&self, other: &Self) -> bool {
        self.profile_id == other.profile_id
            && self.track_id == other.track_id
            && self.melody_revision_id == other.melody_revision_id
            && self.semitone_shift == other.semitone_shift
            && self.settings_snapshot.octave_shift == other.settings_snapshot.octave_shift
            && self.difficulty == other.difficulty
            && (self.settings_snapshot.scoring_tolerance_cents
                - other.settings_snapshot.scoring_tolerance_cents)
                .abs()
                < 1e-6
            && (self.settings_snapshot.playback_speed - other.settings_snapshot.playback_speed)
                .abs()
                < 1e-6
            && phrase_windows_match(
                self.phrase_start_sec.zip(self.phrase_end_sec),
                other.phrase_start_sec.zip(other.phrase_end_sec),
            )
    }

    /// Returns `true` if this attempt is comparable with the active practice context.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn matches_context(
        &self,
        profile_id: &str,
        track_id: &str,
        melody_revision_id: &str,
        semitone_shift: i8,
        octave_shift: i8,
        difficulty: Difficulty,
        phrase_window_sec: Option<(f64, f64)>,
        playback_speed: f64,
    ) -> bool {
        self.matches_phrase_context(
            profile_id,
            track_id,
            melody_revision_id,
            semitone_shift,
            octave_shift,
            difficulty,
            phrase_window_sec,
        ) && (self.settings_snapshot.playback_speed - playback_speed).abs() < 1e-6
    }

    /// Like [`Self::matches_context`] at any playback speed: the same phrase
    /// practised under the same conditions, for tempo progress (Plan 10).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn matches_phrase_context(
        &self,
        profile_id: &str,
        track_id: &str,
        melody_revision_id: &str,
        semitone_shift: i8,
        octave_shift: i8,
        difficulty: Difficulty,
        phrase_window_sec: Option<(f64, f64)>,
    ) -> bool {
        self.profile_id == profile_id
            && self.track_id == track_id
            && self.melody_revision_id == melody_revision_id
            && self.semitone_shift == semitone_shift
            && self.settings_snapshot.octave_shift == octave_shift
            && self.difficulty == difficulty
            && (self.settings_snapshot.scoring_tolerance_cents - difficulty.tolerance_cents()).abs()
                < 1e-6
            && phrase_windows_match(
                self.phrase_start_sec.zip(self.phrase_end_sec),
                phrase_window_sec,
            )
    }
}

fn phrase_windows_match(a: Option<(f64, f64)>, b: Option<(f64, f64)>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some((a0, a1)), Some((b0, b1))) => (a0 - b0).abs() <= 0.05 && (a1 - b1).abs() <= 0.05,
        _ => false,
    }
}

/// Durable pending reanalysis awaiting user confirmation on an edited track (ANA-04, Plan 3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingReanalysis {
    pub track_id: String,
    pub result: AnalysisResult,
    pub stem_cache_path: Option<String>,
    pub created_at_utc: String,
}

/// Strategy for publishing a pending reanalysis into the active track revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReanalysisPublishMode {
    MergePreservingUserEdits,
    ReplaceAllWithAutomatic,
}

/// Persisted accessibility & display preferences (Plan 4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiPreferences {
    pub reduced_motion: bool,
    pub high_contrast: bool,
    pub label_scale: f32,
    /// Keep a recording of each saved pass (Plan 14).
    #[serde(default)]
    pub record_takes: bool,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            reduced_motion: false,
            high_contrast: false,
            label_scale: 1.0,
            record_takes: false,
        }
    }
}

/// Persisted analysis envelope linked to a track.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAnalysis {
    pub id: String,
    pub track_id: String,
    pub result: AnalysisResult,
    pub stem_cache_path: Option<String>,
    pub created_at_utc: String,
}

/// Local SQLite library repository.
pub struct LibraryDb {
    conn: Connection,
}

impl LibraryDb {
    /// Opens or creates the SQLite database at `path` and initializes schema.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    /// Opens an in-memory SQLite database (ideal for deterministic tests).
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    /// Toggles SQLite `PRAGMA query_only` (useful for testing write-failure
    /// recovery and read-only media/storage conditions across all platforms).
    pub fn set_query_only(&self, query_only: bool) -> Result<(), DbError> {
        let val = if query_only { "ON" } else { "OFF" };
        self.conn
            .execute_batch(&format!("PRAGMA query_only = {val};"))?;
        Ok(())
    }

    fn init_schema(&self) -> Result<(), DbError> {
        self.conn.execute_batch(
            r#"
            PRAGMA foreign_keys = ON;
            PRAGMA journal_mode = WAL;

            CREATE TABLE IF NOT EXISTS tracks (
                id TEXT PRIMARY KEY,
                source_path TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT NOT NULL,
                duration_sec REAL NOT NULL,
                sample_rate_hz INTEGER NOT NULL,
                format_label TEXT NOT NULL,
                available INTEGER NOT NULL DEFAULT 1,
                analysis_status TEXT NOT NULL DEFAULT 'unanalysed',
                subjective_comfort_rating INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_tracks_path ON tracks(source_path);
            CREATE INDEX IF NOT EXISTS idx_tracks_hash ON tracks(content_hash);

            CREATE TABLE IF NOT EXISTS analyses (
                id TEXT PRIMARY KEY,
                track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                result_json TEXT NOT NULL,
                stem_cache_path TEXT,
                created_at_utc TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_analyses_track ON analyses(track_id);

            CREATE TABLE IF NOT EXISTS melody_revisions (
                id TEXT PRIMARY KEY,
                analysis_id TEXT NOT NULL REFERENCES analyses(id) ON DELETE CASCADE,
                track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                parent_revision_id TEXT,
                notes_json TEXT NOT NULL,
                user_modified INTEGER NOT NULL DEFAULT 0,
                created_at_utc TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_revisions_track ON melody_revisions(track_id);

            CREATE TABLE IF NOT EXISTS profiles (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                observed_low_midi REAL,
                observed_high_midi REAL,
                comfortable_low_midi REAL,
                comfortable_high_midi REAL,
                assessment_date_utc TEXT
            );

            CREATE TABLE IF NOT EXISTS device_calibrations (
                signature_hash TEXT PRIMARY KEY,
                signature_json TEXT NOT NULL,
                measured_offset_sec REAL NOT NULL,
                manual_offset_sec REAL NOT NULL,
                calibrated_at_utc TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS practice_presets (
                id TEXT PRIMARY KEY,
                profile_id TEXT NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
                track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                loop_start_frame INTEGER,
                loop_end_frame INTEGER,
                loop_sample_rate_hz INTEGER NOT NULL,
                loop_enabled INTEGER NOT NULL,
                semitone_shift INTEGER NOT NULL,
                guide_level REAL NOT NULL,
                difficulty TEXT NOT NULL,
                updated_at_utc TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS attempts (
                id TEXT PRIMARY KEY,
                profile_id TEXT NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
                track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                melody_revision_id TEXT NOT NULL,
                semitone_shift INTEGER NOT NULL,
                difficulty TEXT NOT NULL,
                phrase_start_sec REAL,
                phrase_end_sec REAL,
                calibrated INTEGER NOT NULL,
                completion_status TEXT NOT NULL,
                summary_json TEXT NOT NULL,
                created_at_utc TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_attempts_track_profile ON attempts(track_id, profile_id);

            CREATE TABLE IF NOT EXISTS analysis_queue (
                track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                track_title TEXT NOT NULL,
                mode TEXT NOT NULL,
                priority INTEGER NOT NULL,
                state_json TEXT NOT NULL
            );
            "#,
        )?;
        self.run_migrations()?;
        Ok(())
    }

    /// Returns the current SQLite `PRAGMA user_version`.
    pub fn schema_version(&self) -> Result<i32, DbError> {
        let ver: i32 = self
            .conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))?;
        Ok(ver)
    }

    fn run_migrations(&self) -> Result<(), DbError> {
        let ver = self.schema_version()?;
        if ver < 2 {
            // Check whether `settings_snapshot_json` column already exists on `attempts`.
            let mut has_snapshot_col = false;
            {
                let mut stmt = self.conn.prepare("PRAGMA table_info(attempts);")?;
                let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
                for col in cols {
                    if col? == "settings_snapshot_json" {
                        has_snapshot_col = true;
                        break;
                    }
                }
            }
            self.conn.execute_batch("BEGIN IMMEDIATE;")?;
            let res: Result<(), DbError> = (|| {
                if !has_snapshot_col {
                    self.conn.execute(
                        "ALTER TABLE attempts ADD COLUMN settings_snapshot_json TEXT;",
                        [],
                    )?;
                }
                self.conn.execute_batch(
                    r#"
                    CREATE TABLE IF NOT EXISTS pending_reanalyses (
                        track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                        result_json TEXT NOT NULL,
                        stem_cache_path TEXT,
                        created_at_utc TEXT NOT NULL
                    );

                    CREATE TABLE IF NOT EXISTS app_preferences (
                        key TEXT PRIMARY KEY,
                        value_json TEXT NOT NULL
                    );

                    PRAGMA user_version = 2;
                    "#,
                )?;
                Ok(())
            })();
            match res {
                Ok(()) => self.conn.execute_batch("COMMIT;")?,
                Err(e) => {
                    let _ = self.conn.execute_batch("ROLLBACK;");
                    return Err(e);
                }
            }
        }
        if ver < 3 {
            // How the analysis in use for each track was made (Plan 20).
            self.in_transaction(|| {
                self.conn.execute_batch(
                    r#"
                    ALTER TABLE tracks ADD COLUMN algorithm_version TEXT;
                    ALTER TABLE tracks ADD COLUMN separator_version TEXT;
                    PRAGMA user_version = 3;
                    "#,
                )?;
                let mut stmt = self
                    .conn
                    .prepare("SELECT track_id, MAX(rowid) FROM analyses GROUP BY track_id")?;
                let latest = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                for row in latest.collect::<Result<Vec<(String, i64)>, _>>()? {
                    if let Some(made_by) = self.read_stored_method(row.1)? {
                        self.set_analysis_method(&row.0, &made_by)?;
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Reads how a stored analysis was made from its first bytes, which come before the
    /// contour: reading all of it takes about a hundredth of a second for each track.
    /// `None` if it is damaged, which must not keep the library from opening.
    fn read_stored_method(&self, analysis_rowid: i64) -> Result<Option<AnalysisMethod>, DbError> {
        let blob = self
            .conn
            .blob_open("main", "analyses", "result_json", analysis_rowid, true)?;
        let mut start = vec![0; blob.len().min(1024)];
        blob.read_at_exact(&mut start, 0)?;
        let start = String::from_utf8_lossy(&start);
        let fields = start.split_once(",\"contour\":").map(|(before, _)| before);
        Ok(fields.and_then(|f| serde_json::from_str(&format!("{f}}}")).ok()))
    }

    /// Runs `work` so that its writes are all kept or, if it fails, all undone.
    pub fn in_transaction<T>(
        &self,
        work: impl FnOnce() -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        self.conn.execute_batch("SAVEPOINT sp_group;")?;
        let done = work().and_then(|out| {
            self.conn.execute_batch("RELEASE SAVEPOINT sp_group;")?;
            Ok(out)
        });
        if done.is_err() {
            let _ = self
                .conn
                .execute_batch("ROLLBACK TO SAVEPOINT sp_group; RELEASE SAVEPOINT sp_group;");
        }
        done
    }

    // --- Tracks ---

    pub fn upsert_track(&self, track: &TrackRecord) -> Result<(), DbError> {
        self.conn.execute(
            r#"
            INSERT INTO tracks (
                id, source_path, content_hash, title, artist, album,
                duration_sec, sample_rate_hz, format_label, available,
                analysis_status, subjective_comfort_rating
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(id) DO UPDATE SET
                source_path = excluded.source_path,
                content_hash = excluded.content_hash,
                title = excluded.title,
                artist = excluded.artist,
                album = excluded.album,
                duration_sec = excluded.duration_sec,
                sample_rate_hz = excluded.sample_rate_hz,
                format_label = excluded.format_label,
                available = excluded.available,
                analysis_status = excluded.analysis_status,
                subjective_comfort_rating = excluded.subjective_comfort_rating
            "#,
            params![
                track.id,
                track.source_path,
                track.content_hash,
                track.title,
                track.artist,
                track.album,
                track.duration_sec,
                track.sample_rate_hz,
                track.format_label,
                i32::from(track.available),
                track.analysis_status.as_str(),
                track.subjective_comfort_rating.map(i32::from),
            ],
        )?;
        Ok(())
    }

    pub fn find_track_by_path(&self, path: &str) -> Result<Option<TrackRecord>, DbError> {
        self.conn
            .query_row(
                "SELECT id, source_path, content_hash, title, artist, album, duration_sec, sample_rate_hz, format_label, available, analysis_status, subjective_comfort_rating FROM tracks WHERE source_path = ?1",
                params![path],
                row_to_track,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn find_track_by_path_and_hash(
        &self,
        path: &str,
        hash: &str,
    ) -> Result<Option<TrackRecord>, DbError> {
        self.conn
            .query_row(
                "SELECT id, source_path, content_hash, title, artist, album, duration_sec, sample_rate_hz, format_label, available, analysis_status, subjective_comfort_rating FROM tracks WHERE source_path = ?1 AND content_hash = ?2",
                params![path, hash],
                row_to_track,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn find_track_by_hash(&self, hash: &str) -> Result<Option<TrackRecord>, DbError> {
        self.conn
            .query_row(
                "SELECT id, source_path, content_hash, title, artist, album, duration_sec, sample_rate_hz, format_label, available, analysis_status, subjective_comfort_rating FROM tracks WHERE content_hash = ?1",
                params![hash],
                row_to_track,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn get_track(&self, id: &str) -> Result<Option<TrackRecord>, DbError> {
        self.conn
            .query_row(
                "SELECT id, source_path, content_hash, title, artist, album, duration_sec, sample_rate_hz, format_label, available, analysis_status, subjective_comfort_rating FROM tracks WHERE id = ?1",
                params![id],
                row_to_track,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn list_tracks(&self) -> Result<Vec<TrackRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, source_path, content_hash, title, artist, album, duration_sec, sample_rate_hz, format_label, available, analysis_status, subjective_comfort_rating FROM tracks ORDER BY title COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], row_to_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Relinks a missing track to a new file path without losing analyses, edits, or practice history (LIB-02).
    pub fn relink_track(&self, track_id: &str, new_path: &str) -> Result<bool, DbError> {
        let updated = self.conn.execute(
            "UPDATE tracks SET source_path = ?1, available = 1 WHERE id = ?2",
            params![new_path, track_id],
        )?;
        Ok(updated > 0)
    }

    pub fn set_track_availability(&self, track_id: &str, available: bool) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tracks SET available = ?1 WHERE id = ?2",
            params![i32::from(available), track_id],
        )?;
        Ok(())
    }

    pub fn set_track_analysis_status(
        &self,
        track_id: &str,
        status: TrackAnalysisStatus,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tracks SET analysis_status = ?1 WHERE id = ?2",
            params![status.as_str(), track_id],
        )?;
        Ok(())
    }

    /// How the analysis in use for a track was made. `None` without one, or while a newer
    /// one waits for review.
    pub fn analysis_method(&self, track_id: &str) -> Result<Option<AnalysisMethod>, DbError> {
        self.conn
            .query_row(
                "SELECT algorithm_version, separator_version FROM tracks
                 WHERE id = ?1 AND algorithm_version IS NOT NULL AND separator_version IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM pending_reanalyses WHERE track_id = ?1)",
                params![track_id],
                |r| {
                    Ok(AnalysisMethod {
                        algorithm_version: r.get(0)?,
                        separator_version: r.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(DbError::from)
    }

    /// Notes on the track how its new analysis was made. The analysis itself holds a whole
    /// pitch contour, which is too much to read for every track in the list.
    fn set_analysis_method(&self, track_id: &str, made_by: &AnalysisMethod) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tracks SET algorithm_version = ?1, separator_version = ?2 WHERE id = ?3",
            params![
                made_by.algorithm_version,
                made_by.separator_version,
                track_id
            ],
        )?;
        Ok(())
    }

    /// Sets the status back to that of the analysis in use, or to unanalysed without
    /// one, after a job that published nothing (Plan 15).
    pub fn restore_track_analysis_status(&self, track_id: &str) -> Result<(), DbError> {
        let status = match self.get_latest_analysis(track_id) {
            Ok(Some(a)) => a.result.quality_state.into(),
            Ok(None) => TrackAnalysisStatus::Unanalysed,
            // How good it was cannot be told, but it must not look as if it were running
            // (Plan 43).
            Err(_) => TrackAnalysisStatus::NeedsReview,
        };
        self.set_track_analysis_status(track_id, status)
    }

    pub fn set_track_comfort_rating(
        &self,
        track_id: &str,
        rating: Option<u8>,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tracks SET subjective_comfort_rating = ?1 WHERE id = ?2",
            params![rating.map(|r| i32::from(r.clamp(1, 5))), track_id],
        )?;
        Ok(())
    }

    // --- Analyses & Melody Revisions ---

    pub fn save_analysis(
        &self,
        track_id: &str,
        result: &AnalysisResult,
        stem_cache_path: Option<&str>,
    ) -> Result<(StoredAnalysis, MelodyRevision), DbError> {
        let now = Utc::now().to_rfc3339();
        let analysis_id = Uuid::new_v4().to_string();
        let result_json = serde_json::to_string(result)?;
        let status = TrackAnalysisStatus::from(result.quality_state);
        let rev = MelodyRevision::initial(&analysis_id, result.notes.clone(), now.clone());

        self.conn.execute_batch("SAVEPOINT sp_save_analysis;")?;
        let tx_res: Result<(), DbError> = (|| {
            self.conn.execute(
                "INSERT INTO analyses (id, track_id, result_json, stem_cache_path, created_at_utc) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![analysis_id, track_id, result_json, stem_cache_path, now],
            )?;
            self.set_track_analysis_status(track_id, status)?;
            self.set_analysis_method(track_id, &result.made_by())?;
            self.delete_pending_reanalysis(track_id)?;
            self.save_melody_revision(track_id, &rev)?;
            Ok(())
        })();
        match tx_res {
            Ok(()) => {
                self.conn
                    .execute_batch("RELEASE SAVEPOINT sp_save_analysis;")?;
            }
            Err(e) => {
                let _ = self.conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT sp_save_analysis; RELEASE SAVEPOINT sp_save_analysis;",
                );
                return Err(e);
            }
        }

        Ok((
            StoredAnalysis {
                id: analysis_id,
                track_id: track_id.to_string(),
                result: result.clone(),
                stem_cache_path: stem_cache_path.map(str::to_string),
                created_at_utc: now,
            },
            rev,
        ))
    }

    // --- Durable Pending Reanalyses (ANA-04, Plan 3) ---

    pub fn save_pending_reanalysis(
        &self,
        track_id: &str,
        result: &AnalysisResult,
        stem_cache_path: Option<&str>,
        created_at_utc: &str,
    ) -> Result<(), DbError> {
        let result_json = serde_json::to_string(result)?;
        self.conn.execute(
            r#"
            INSERT INTO pending_reanalyses (track_id, result_json, stem_cache_path, created_at_utc)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(track_id) DO UPDATE SET
                result_json = excluded.result_json,
                stem_cache_path = excluded.stem_cache_path,
                created_at_utc = excluded.created_at_utc
            "#,
            params![track_id, result_json, stem_cache_path, created_at_utc],
        )?;
        Ok(())
    }

    pub fn get_pending_reanalysis(
        &self,
        track_id: &str,
    ) -> Result<Option<PendingReanalysis>, DbError> {
        let row: Option<(String, String, Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT track_id, result_json, stem_cache_path, created_at_utc FROM pending_reanalyses WHERE track_id = ?1",
                params![track_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((tid, json, stem_path, created)) = row else {
            return Ok(None);
        };
        Ok(Some(PendingReanalysis {
            track_id: tid,
            result: serde_json::from_str(&json)?,
            stem_cache_path: stem_path,
            created_at_utc: created,
        }))
    }

    /// Tracks with an analysis waiting for review, latest first, without reading it.
    pub fn tracks_waiting_for_review(&self) -> Result<Vec<String>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT track_id FROM pending_reanalyses ORDER BY created_at_utc DESC")?;
        let ids = stmt.query_map([], |r| r.get(0))?;
        ids.collect::<Result<_, _>>().map_err(DbError::from)
    }

    pub fn list_pending_reanalyses(&self) -> Result<Vec<PendingReanalysis>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT track_id, result_json, stem_cache_path, created_at_utc FROM pending_reanalyses ORDER BY created_at_utc DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (tid, json, stem_path, created) = row?;
            out.push(PendingReanalysis {
                track_id: tid,
                result: serde_json::from_str(&json)?,
                stem_cache_path: stem_path,
                created_at_utc: created,
            });
        }
        Ok(out)
    }

    pub fn delete_pending_reanalysis(&self, track_id: &str) -> Result<(), DbError> {
        self.conn.execute(
            "DELETE FROM pending_reanalyses WHERE track_id = ?1",
            params![track_id],
        )?;
        Ok(())
    }

    /// Compares a new analysis with a melody (ANA-04), and tells whether the analysis that
    /// the melody was made from, and what came before it, could be read. If not, some of the
    /// notes deleted are unknown, and merging may bring them back (Plans 43 and 44).
    #[must_use]
    pub fn review_melody(
        &self,
        melody: &MelodyRevision,
        new_notes: Vec<NoteEvent>,
    ) -> (ReanalysisReview, bool) {
        let old_notes = self.get_analysis_notes(&melody.analysis_id);
        let (removed_before, known) = self.removed_before(melody);
        let known = known && old_notes.is_ok();
        let review = ReanalysisReview::prepare(
            melody,
            &old_notes.unwrap_or_default(),
            &removed_before,
            new_notes,
        );
        (review, known)
    }

    /// Atomically publishes a durable pending reanalysis into `analyses`, updates
    /// track status, creates the chosen `MelodyRevision` pointing to the NEW
    /// `analysis_id`, and clears `pending_reanalyses` in one transaction (Plan 3).
    pub fn publish_pending_reanalysis(
        &self,
        track_id: &str,
        mode: ReanalysisPublishMode,
        now_utc: &str,
    ) -> Result<Option<(StoredAnalysis, MelodyRevision)>, DbError> {
        let Some(pending) = self.get_pending_reanalysis(track_id)? else {
            return Ok(None);
        };
        // Read alone, so that a melody that cannot be read can still be replaced (Plan 43).
        let parent_revision_id: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM melody_revisions WHERE track_id = ?1 ORDER BY rowid DESC LIMIT 1",
                params![track_id],
                |r| r.get(0),
            )
            .optional()?;

        let (notes, user_modified) = match mode {
            ReanalysisPublishMode::MergePreservingUserEdits => {
                if let Some(existing) = self.get_latest_melody_revision(track_id)? {
                    let (review, _) = self.review_melody(&existing, pending.result.notes.clone());
                    (
                        review.merged_preserving_user_edits,
                        review.merge_has_corrections,
                    )
                } else {
                    (pending.result.notes.clone(), false)
                }
            }
            ReanalysisPublishMode::ReplaceAllWithAutomatic => (pending.result.notes.clone(), false),
        };

        let analysis_id = Uuid::new_v4().to_string();
        let result_json = serde_json::to_string(&pending.result)?;
        let status = TrackAnalysisStatus::from(pending.result.quality_state);
        let new_rev = MelodyRevision {
            id: Uuid::new_v4().to_string(),
            analysis_id: analysis_id.clone(),
            parent_revision_id,
            notes,
            user_modified,
            created_at_utc: now_utc.to_string(),
        };

        self.conn
            .execute_batch("SAVEPOINT sp_publish_reanalysis;")?;
        let tx_res: Result<(), DbError> = (|| {
            self.conn.execute(
                "INSERT INTO analyses (id, track_id, result_json, stem_cache_path, created_at_utc) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    analysis_id,
                    track_id,
                    result_json,
                    pending.stem_cache_path,
                    now_utc
                ],
            )?;
            self.set_track_analysis_status(track_id, status)?;
            self.set_analysis_method(track_id, &pending.result.made_by())?;
            self.save_melody_revision(track_id, &new_rev)?;
            self.delete_pending_reanalysis(track_id)?;
            Ok(())
        })();
        match tx_res {
            Ok(()) => {
                self.conn
                    .execute_batch("RELEASE SAVEPOINT sp_publish_reanalysis;")?;
            }
            Err(e) => {
                let _ = self.conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT sp_publish_reanalysis; RELEASE SAVEPOINT sp_publish_reanalysis;",
                );
                return Err(e);
            }
        }

        Ok(Some((
            StoredAnalysis {
                id: analysis_id,
                track_id: track_id.to_string(),
                result: pending.result,
                stem_cache_path: pending.stem_cache_path,
                created_at_utc: now_utc.to_string(),
            },
            new_rev,
        )))
    }

    pub fn get_latest_analysis(&self, track_id: &str) -> Result<Option<StoredAnalysis>, DbError> {
        let row: Option<(String, String, String, Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT id, track_id, result_json, stem_cache_path, created_at_utc FROM analyses WHERE track_id = ?1 ORDER BY rowid DESC LIMIT 1",
                params![track_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((id, tid, json, stem_path, created)) = row else {
            return Ok(None);
        };
        let result: AnalysisResult = serde_json::from_str(&json)?;
        Ok(Some(StoredAnalysis {
            id,
            track_id: tid,
            result,
            stem_cache_path: stem_path,
            created_at_utc: created,
        }))
    }

    /// The notes an analysis found, before any corrections. If it cannot be read, they are
    /// taken from the first melody saved with it, where possible (Plan 48).
    pub fn get_analysis_notes(&self, analysis_id: &str) -> Result<Vec<NoteEvent>, DbError> {
        let read = || {
            let json: String = self.conn.query_row(
                "SELECT result_json FROM analyses WHERE id = ?1",
                params![analysis_id],
                |r| r.get(0),
            )?;
            let result: AnalysisResult = serde_json::from_str(&json)?;
            Ok(result.notes)
        };
        read().or_else(|e| self.first_uncorrected_melody(analysis_id).ok_or(e))
    }

    /// The notes of the first melody of an analysis, if a merge kept no corrections in it. Then
    /// they are just what the analysis found, as both are saved together. A later melody that
    /// is marked as uncorrected may differ: by a fault that Plan 47 put right, or because the
    /// first version of the app saved the notes of a new analysis under the one before it.
    fn first_uncorrected_melody(&self, analysis_id: &str) -> Option<Vec<NoteEvent>> {
        let first: rusqlite::Result<(String, bool)> = self.conn.query_row(
            "SELECT notes_json, user_modified FROM melody_revisions
             WHERE track_id = (SELECT track_id FROM analyses WHERE id = ?1) AND analysis_id = ?1
             ORDER BY rowid LIMIT 1",
            params![analysis_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        );
        let (notes_json, user_modified) = first.ok()?;
        (!user_modified).then(|| read_notes(&notes_json).ok())?
    }

    /// What the singer had removed from the melody before the analysis that `rev` names. An
    /// analysis that finds nothing there does not show it, so it is worked out from the
    /// melodies that `rev` was made from (Plan 42). Also tells whether all that is needed for
    /// this could be read. If not, more may have been removed (Plan 44).
    ///
    /// Includes where the singer corrected a note that had been found. A merge keeps the
    /// corrected note, and once `rev` lacks it, it has been removed too (Plan 45).
    #[must_use]
    pub fn removed_before(&self, rev: &MelodyRevision) -> (Vec<(f64, f64)>, bool) {
        // Back to the first melody made from this analysis, and the last one before it. The
        // notes of those in between are not needed, so they are not read.
        let mut first_modified = rev.user_modified;
        let mut parent_id = rev.parent_revision_id.clone();
        let last_before = loop {
            let Some(id) = parent_id else {
                return (Vec::new(), true);
            };
            let parent: rusqlite::Result<(String, Option<String>, bool)> = self.conn.query_row(
                "SELECT analysis_id, parent_revision_id, user_modified FROM melody_revisions WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            );
            let Ok((analysis_id, next_id, user_modified)) = parent else {
                return (Vec::new(), false);
            };
            if analysis_id != rev.analysis_id {
                break id;
            }
            first_modified = user_modified;
            parent_id = next_id;
        };
        if !first_modified {
            // The singer took the whole analysis, and with it what they had removed.
            return (Vec::new(), true);
        }
        let Ok(Some(last_before)) = self.get_melody_revision_by_id(&last_before) else {
            return (Vec::new(), false);
        };
        let auto_notes = self.get_analysis_notes(&last_before.analysis_id);
        let (removed_before, known) = self.removed_before(&last_before);
        let known = known && auto_notes.is_ok();
        let auto_notes = auto_notes.unwrap_or_default();
        let mut uncorrected = last_before.notes;
        uncorrected.retain(|n| !is_correction(n));
        let removed = removed_spans(&auto_notes, &removed_before, &uncorrected);
        (removed, known)
    }

    pub fn save_melody_revision(
        &self,
        track_id: &str,
        rev: &MelodyRevision,
    ) -> Result<(), DbError> {
        let notes_json = serde_json::to_string(&rev.notes)?;
        self.conn.execute(
            r#"
            INSERT INTO melody_revisions (
                id, analysis_id, track_id, parent_revision_id,
                notes_json, user_modified, created_at_utc
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            "#,
            params![
                rev.id,
                rev.analysis_id,
                track_id,
                rev.parent_revision_id,
                notes_json,
                i32::from(rev.user_modified),
                rev.created_at_utc,
            ],
        )?;
        Ok(())
    }

    pub fn get_latest_melody_revision(
        &self,
        track_id: &str,
    ) -> Result<Option<MelodyRevision>, DbError> {
        let row: Option<(String, String, Option<String>, String, i32, String)> = self
            .conn
            .query_row(
                "SELECT id, analysis_id, parent_revision_id, notes_json, user_modified, created_at_utc FROM melody_revisions WHERE track_id = ?1 ORDER BY rowid DESC LIMIT 1",
                params![track_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let Some((id, analysis_id, parent_revision_id, notes_json, user_modified, created_at_utc)) =
            row
        else {
            return Ok(None);
        };
        Ok(Some(MelodyRevision {
            id,
            analysis_id,
            parent_revision_id,
            notes: read_notes(&notes_json)?,
            user_modified: user_modified != 0,
            created_at_utc,
        }))
    }

    pub fn get_melody_revision_by_id(
        &self,
        revision_id: &str,
    ) -> Result<Option<MelodyRevision>, DbError> {
        let row: Option<(String, String, Option<String>, String, i32, String)> = self
            .conn
            .query_row(
                "SELECT id, analysis_id, parent_revision_id, notes_json, user_modified, created_at_utc FROM melody_revisions WHERE id = ?1",
                params![revision_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let Some((id, analysis_id, parent_revision_id, notes_json, user_modified, created_at_utc)) =
            row
        else {
            return Ok(None);
        };
        Ok(Some(MelodyRevision {
            id,
            analysis_id,
            parent_revision_id,
            notes: read_notes(&notes_json)?,
            user_modified: user_modified != 0,
            created_at_utc,
        }))
    }

    // --- Profiles (PRO-01) ---

    pub fn upsert_profile(&self, profile: &SingerProfile) -> Result<(), DbError> {
        self.conn.execute(
            r#"
            INSERT INTO profiles (
                id, name, observed_low_midi, observed_high_midi,
                comfortable_low_midi, comfortable_high_midi, assessment_date_utc
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                observed_low_midi = excluded.observed_low_midi,
                observed_high_midi = excluded.observed_high_midi,
                comfortable_low_midi = excluded.comfortable_low_midi,
                comfortable_high_midi = excluded.comfortable_high_midi,
                assessment_date_utc = excluded.assessment_date_utc
            "#,
            params![
                profile.id,
                profile.name,
                profile.observed_range.map(|r| r.low_midi),
                profile.observed_range.map(|r| r.high_midi),
                profile.comfortable_range.map(|r| r.low_midi),
                profile.comfortable_range.map(|r| r.high_midi),
                profile.assessment_date_utc,
            ],
        )?;
        Ok(())
    }

    pub fn list_profiles(&self) -> Result<Vec<SingerProfile>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, observed_low_midi, observed_high_midi, comfortable_low_midi, comfortable_high_midi, assessment_date_utc FROM profiles ORDER BY name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let obs_l: Option<f64> = r.get(2)?;
            let obs_h: Option<f64> = r.get(3)?;
            let com_l: Option<f64> = r.get(4)?;
            let com_h: Option<f64> = r.get(5)?;
            Ok(SingerProfile {
                id: r.get(0)?,
                name: r.get(1)?,
                observed_range: obs_l.zip(obs_h).and_then(|(l, h)| VocalRange::new(l, h)),
                comfortable_range: com_l.zip(com_h).and_then(|(l, h)| VocalRange::new(l, h)),
                assessment_date_utc: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // --- Device Calibrations (AUD-03) ---

    pub fn save_calibration(&self, rec: &CalibrationRecord) -> Result<(), DbError> {
        let sig_json = serde_json::to_string(&rec.signature)?;
        let sig_hash = hash_str(&sig_json);
        self.conn.execute(
            r#"
            INSERT INTO device_calibrations (
                signature_hash, signature_json, measured_offset_sec,
                manual_offset_sec, calibrated_at_utc
            ) VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(signature_hash) DO UPDATE SET
                measured_offset_sec = excluded.measured_offset_sec,
                manual_offset_sec = excluded.manual_offset_sec,
                calibrated_at_utc = excluded.calibrated_at_utc
            "#,
            params![
                sig_hash,
                sig_json,
                rec.measured_offset_sec,
                rec.manual_offset_sec,
                rec.calibrated_at_utc,
            ],
        )?;
        Ok(())
    }

    pub fn load_calibration(
        &self,
        signature: &DeviceRouteSignature,
    ) -> Result<Option<CalibrationRecord>, DbError> {
        let sig_json = serde_json::to_string(signature)?;
        let sig_hash = hash_str(&sig_json);
        let row: Option<(String, f64, f64, String)> = self
            .conn
            .query_row(
                "SELECT signature_json, measured_offset_sec, manual_offset_sec, calibrated_at_utc FROM device_calibrations WHERE signature_hash = ?1",
                params![sig_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((sjson, measured, manual, date)) = row else {
            return Ok(None);
        };
        Ok(Some(CalibrationRecord {
            signature: serde_json::from_str(&sjson)?,
            measured_offset_sec: measured,
            manual_offset_sec: manual,
            calibrated_at_utc: date,
        }))
    }

    // --- Practice Presets & Saved Loops (PRA-04, Core Journey 1 & 2) ---

    pub fn save_preset(&self, preset: &PracticePreset) -> Result<(), DbError> {
        let diff_str = serde_json::to_string(&preset.difficulty)?;
        self.conn.execute(
            r#"
            INSERT INTO practice_presets (
                id, profile_id, track_id, name, loop_start_frame, loop_end_frame,
                loop_sample_rate_hz, loop_enabled, semitone_shift, guide_level,
                difficulty, updated_at_utc
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                loop_start_frame = excluded.loop_start_frame,
                loop_end_frame = excluded.loop_end_frame,
                loop_sample_rate_hz = excluded.loop_sample_rate_hz,
                loop_enabled = excluded.loop_enabled,
                semitone_shift = excluded.semitone_shift,
                guide_level = excluded.guide_level,
                difficulty = excluded.difficulty,
                updated_at_utc = excluded.updated_at_utc
            "#,
            params![
                preset.id,
                preset.profile_id,
                preset.track_id,
                preset.name,
                preset.loop_start_frame,
                preset.loop_end_frame,
                preset.loop_sample_rate_hz,
                i32::from(preset.loop_enabled),
                i32::from(preset.semitone_shift),
                preset.guide_level,
                diff_str,
                preset.updated_at_utc,
            ],
        )?;
        Ok(())
    }

    /// A singer's presets for a track, newest first, and how many could not be read.
    pub fn list_presets(
        &self,
        profile_id: &str,
        track_id: &str,
    ) -> Result<(Vec<PracticePreset>, usize), DbError> {
        Ok(leave_out_damaged(self.read_presets(profile_id, track_id)?))
    }

    /// Every one of a singer's presets for a track, read or not, by its row ID.
    fn read_presets(
        &self,
        profile_id: &str,
        track_id: &str,
    ) -> Result<RowsById<PracticePreset>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, profile_id, track_id, name, loop_start_frame, loop_end_frame, loop_sample_rate_hz, loop_enabled, semitone_shift, guide_level, difficulty, updated_at_utc, rowid FROM practice_presets WHERE profile_id = ?1 AND track_id = ?2 ORDER BY updated_at_utc DESC",
        )?;
        let rows = stmt.query_map(params![profile_id, track_id], |r| {
            Ok((r.get(12)?, row_to_preset(r).map_err(DbError::from)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Deletes a singer's presets for a track that cannot be read now, all or none (Plan 41).
    pub fn delete_unreadable_presets(
        &self,
        profile_id: &str,
        track_id: &str,
    ) -> Result<(), DbError> {
        self.in_transaction(|| {
            for row_id in damaged_rows(self.read_presets(profile_id, track_id)?) {
                self.conn.execute(
                    "DELETE FROM practice_presets WHERE rowid = ?1",
                    params![row_id],
                )?;
            }
            Ok(())
        })
    }

    pub fn delete_preset(&self, preset_id: &str) -> Result<(), DbError> {
        self.conn.execute(
            "DELETE FROM practice_presets WHERE id = ?1",
            params![preset_id],
        )?;
        Ok(())
    }

    // --- Attempts (HIS-01) ---

    pub fn save_attempt(&self, attempt: &AttemptRecord) -> Result<(), DbError> {
        let diff_str = serde_json::to_string(&attempt.difficulty)?;
        let summary_json = serde_json::to_string(&attempt.summary)?;
        let snapshot_json = serde_json::to_string(&attempt.settings_snapshot)?;
        self.conn.execute(
            r#"
            INSERT INTO attempts (
                id, profile_id, track_id, melody_revision_id, semitone_shift,
                difficulty, phrase_start_sec, phrase_end_sec, calibrated,
                completion_status, summary_json, settings_snapshot_json, created_at_utc
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
            "#,
            params![
                attempt.id,
                attempt.profile_id,
                attempt.track_id,
                attempt.melody_revision_id,
                i32::from(attempt.semitone_shift),
                diff_str,
                attempt.phrase_start_sec,
                attempt.phrase_end_sec,
                i32::from(attempt.calibrated),
                attempt.completion_status,
                summary_json,
                snapshot_json,
                attempt.created_at_utc,
            ],
        )?;
        Ok(())
    }

    pub fn get_attempt(&self, attempt_id: &str) -> Result<Option<AttemptRecord>, DbError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, profile_id, track_id, melody_revision_id, semitone_shift, difficulty, phrase_start_sec, phrase_end_sec, calibrated, completion_status, summary_json, settings_snapshot_json, created_at_utc FROM attempts WHERE id = ?1",
                params![attempt_id],
                row_to_attempt_raw,
            )
            .optional()?;
        row.map(parse_attempt_raw).transpose()
    }

    pub fn delete_attempt(&self, attempt_id: &str) -> Result<bool, DbError> {
        let deleted = self
            .conn
            .execute("DELETE FROM attempts WHERE id = ?1", params![attempt_id])?;
        Ok(deleted > 0)
    }

    /// IDs of every saved attempt, for finding takes that have lost theirs (Plan 14).
    pub fn attempt_ids(&self) -> Result<HashSet<String>, DbError> {
        let mut stmt = self.conn.prepare("SELECT id FROM attempts")?;
        let ids = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// A singer's attempts at a track, newest first, and how many could not be read.
    pub fn list_attempts(
        &self,
        profile_id: &str,
        track_id: &str,
    ) -> Result<(Vec<AttemptRecord>, usize), DbError> {
        Ok(leave_out_damaged(self.read_attempts(profile_id, track_id)?))
    }

    /// Every one of a singer's attempts at a track, read or not, by its row ID.
    fn read_attempts(
        &self,
        profile_id: &str,
        track_id: &str,
    ) -> Result<RowsById<AttemptRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, profile_id, track_id, melody_revision_id, semitone_shift, difficulty, phrase_start_sec, phrase_end_sec, calibrated, completion_status, summary_json, settings_snapshot_json, created_at_utc, rowid FROM attempts WHERE profile_id = ?1 AND track_id = ?2 ORDER BY created_at_utc DESC, rowid DESC",
        )?;
        let rows = stmt.query_map(params![profile_id, track_id], |r| {
            let attempt = row_to_attempt_raw(r)
                .map_err(DbError::from)
                .and_then(parse_attempt_raw);
            Ok((r.get(13)?, attempt))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Deletes a singer's attempts at a track that cannot be read now, all or none (Plan 41).
    pub fn delete_unreadable_attempts(
        &self,
        profile_id: &str,
        track_id: &str,
    ) -> Result<(), DbError> {
        self.in_transaction(|| {
            for row_id in damaged_rows(self.read_attempts(profile_id, track_id)?) {
                self.conn
                    .execute("DELETE FROM attempts WHERE rowid = ?1", params![row_id])?;
            }
            Ok(())
        })
    }

    // --- Persisted UI / Accessibility Preferences (Plan 4) ---

    pub fn save_ui_preferences(&self, prefs: &UiPreferences) -> Result<(), DbError> {
        let json = serde_json::to_string(prefs)?;
        self.conn.execute(
            "INSERT INTO app_preferences (key, value_json) VALUES ('ui', ?1) ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![json],
        )?;
        Ok(())
    }

    pub fn load_ui_preferences(&self) -> Result<UiPreferences, DbError> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM app_preferences WHERE key = 'ui'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match json {
            Some(s) => Ok(serde_json::from_str(&s)?),
            None => Ok(UiPreferences::default()),
        }
    }

    // --- Analysis Queue Persistence (LIB-03) ---

    pub fn persist_queue_job(&self, job: &AnalysisJob) -> Result<(), DbError> {
        let mode_str = serde_json::to_string(&job.mode)?;
        let state_json = serde_json::to_string(&job.state)?;
        self.conn.execute(
            r#"
            INSERT INTO analysis_queue (track_id, track_title, mode, priority, state_json)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(track_id) DO UPDATE SET
                track_title = excluded.track_title,
                mode = excluded.mode,
                priority = excluded.priority,
                state_json = excluded.state_json
            "#,
            params![
                job.track_id,
                job.track_title,
                mode_str,
                job.priority,
                state_json
            ],
        )?;
        Ok(())
    }

    pub fn load_pending_queue_jobs(&self) -> Result<Vec<AnalysisJob>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT track_id, track_title, mode, priority, state_json FROM analysis_queue ORDER BY priority DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, u32>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (track_id, track_title, mode_str, priority, state_json) = row?;
            let mode: AnalysisInputMode =
                serde_json::from_str(&mode_str).unwrap_or(AnalysisInputMode::FullMix);
            let mut state: AnalysisJobState =
                serde_json::from_str(&state_json).unwrap_or(AnalysisJobState::Pending);
            // Incomplete running jobs resume as Pending on restart (LIB-03).
            if matches!(state, AnalysisJobState::Running { .. }) {
                state = AnalysisJobState::Pending;
            }
            if matches!(
                state,
                AnalysisJobState::Pending | AnalysisJobState::Failed { .. }
            ) {
                out.push(AnalysisJob {
                    track_id,
                    track_title,
                    mode,
                    priority,
                    state,
                });
            }
        }
        Ok(out)
    }

    pub fn remove_queue_job(&self, track_id: &str) -> Result<(), DbError> {
        self.conn.execute(
            "DELETE FROM analysis_queue WHERE track_id = ?1",
            params![track_id],
        )?;
        Ok(())
    }

    // --- Deletion Controls & Privacy-Redacted Diagnostics (HIS-01, Section 8) ---

    pub fn delete_track_data(&self, track_id: &str) -> Result<(), DbError> {
        self.conn
            .execute("DELETE FROM tracks WHERE id = ?1", params![track_id])?;
        Ok(())
    }

    pub fn delete_profile_data(&self, profile_id: &str) -> Result<(), DbError> {
        self.conn
            .execute("DELETE FROM profiles WHERE id = ?1", params![profile_id])?;
        Ok(())
    }

    pub fn delete_all_data(&self) -> Result<(), DbError> {
        self.conn.execute_batch(
            "BEGIN IMMEDIATE; DELETE FROM attempts; DELETE FROM practice_presets; DELETE FROM analysis_queue; DELETE FROM pending_reanalyses; DELETE FROM melody_revisions; DELETE FROM analyses; DELETE FROM tracks; DELETE FROM profiles; DELETE FROM device_calibrations; COMMIT;",
        )?;
        Ok(())
    }

    /// Exports a diagnostic JSON report with all file paths redacted by default (Section 8).
    pub fn export_redacted_diagnostics(&self) -> Result<String, DbError> {
        let tracks = self.list_tracks()?;
        let profiles = self.list_profiles()?;
        #[derive(Serialize)]
        struct RedactedTrack {
            id: String,
            path_redacted: String,
            format: String,
            duration_sec: f64,
            sample_rate_hz: u32,
            available: bool,
            status: TrackAnalysisStatus,
        }
        #[derive(Serialize)]
        struct DiagnosticReport {
            exported_at_utc: String,
            track_count: usize,
            profile_count: usize,
            tracks: Vec<RedactedTrack>,
        }
        let redacted: Vec<RedactedTrack> = tracks
            .iter()
            .map(|t| RedactedTrack {
                id: t.id.clone(),
                path_redacted: format!(
                    "<redacted:{}>",
                    &t.content_hash[..t.content_hash.len().min(8)]
                ),
                format: t.format_label.clone(),
                duration_sec: t.duration_sec,
                sample_rate_hz: t.sample_rate_hz,
                available: t.available,
                status: t.analysis_status,
            })
            .collect();
        let report = DiagnosticReport {
            exported_at_utc: Utc::now().to_rfc3339(),
            track_count: tracks.len(),
            profile_count: profiles.len(),
            tracks: redacted,
        };
        Ok(serde_json::to_string_pretty(&report)?)
    }

    /// Helper to get range summary for a track using its latest melody revision.
    pub fn get_track_range_summary(&self, track_id: &str) -> Result<Option<RangeSummary>, DbError> {
        let Some(rev) = self.get_latest_melody_revision(track_id)? else {
            return Ok(None);
        };
        Ok(Some(rusty_voice_scoring::compute_range_summary(&rev.notes)))
    }
}

type RawAttemptRow = (
    String,
    String,
    String,
    String,
    i8,
    String,
    Option<f64>,
    Option<f64>,
    bool,
    String,
    String,
    Option<String>,
    String,
);

/// Rows with their row IDs, which can be read even when nothing else in the row can. An error
/// here is a damaged row; a failed query is not one (Plan 37).
type RowsById<T> = Vec<(i64, Result<T, DbError>)>;

/// The rows that could be read, and how many could not.
fn leave_out_damaged<T>(rows: RowsById<T>) -> (Vec<T>, usize) {
    let all = rows.len();
    let readable: Vec<T> = rows.into_iter().filter_map(|(_, row)| row.ok()).collect();
    let damaged = all - readable.len();
    (readable, damaged)
}

/// The IDs of the rows that could not be read.
fn damaged_rows<T>(rows: RowsById<T>) -> impl Iterator<Item = i64> {
    rows.into_iter()
        .filter_map(|(id, row)| row.is_err().then_some(id))
}

fn row_to_preset(r: &rusqlite::Row<'_>) -> rusqlite::Result<PracticePreset> {
    let diff_str: String = r.get(10)?;
    let difficulty: Difficulty = serde_json::from_str(&diff_str).unwrap_or(Difficulty::Standard);
    Ok(PracticePreset {
        id: r.get(0)?,
        profile_id: r.get(1)?,
        track_id: r.get(2)?,
        name: r.get(3)?,
        loop_start_frame: r.get(4)?,
        loop_end_frame: r.get(5)?,
        loop_sample_rate_hz: r.get(6)?,
        loop_enabled: r.get::<_, i32>(7)? != 0,
        semitone_shift: r.get::<_, i32>(8)? as i8,
        guide_level: r.get(9)?,
        difficulty,
        updated_at_utc: r.get(11)?,
    })
}

fn row_to_attempt_raw(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawAttemptRow> {
    Ok((
        r.get::<_, String>(0)?,
        r.get::<_, String>(1)?,
        r.get::<_, String>(2)?,
        r.get::<_, String>(3)?,
        r.get::<_, i32>(4)? as i8,
        r.get::<_, String>(5)?,
        r.get::<_, Option<f64>>(6)?,
        r.get::<_, Option<f64>>(7)?,
        r.get::<_, i32>(8)? != 0,
        r.get::<_, String>(9)?,
        r.get::<_, String>(10)?,
        r.get::<_, Option<String>>(11)?,
        r.get::<_, String>(12)?,
    ))
}

fn parse_attempt_raw(row: RawAttemptRow) -> Result<AttemptRecord, DbError> {
    let (
        id,
        pid,
        tid,
        rev_id,
        shift,
        diff_str,
        p_start,
        p_end,
        cal,
        status,
        sum_str,
        snap_opt,
        created,
    ) = row;
    let difficulty: Difficulty = serde_json::from_str(&diff_str).unwrap_or(Difficulty::Standard);
    let settings_snapshot = match snap_opt {
        Some(s) => serde_json::from_str(&s)?,
        None => AttemptSettingsSnapshot {
            scoring_tolerance_cents: difficulty.tolerance_cents(),
            ..Default::default()
        },
    };
    Ok(AttemptRecord {
        id,
        profile_id: pid,
        track_id: tid,
        melody_revision_id: rev_id,
        semitone_shift: shift,
        difficulty,
        phrase_start_sec: p_start,
        phrase_end_sec: p_end,
        calibrated: cal,
        completion_status: status,
        summary: serde_json::from_str(&sum_str)?,
        settings_snapshot,
        created_at_utc: created,
    })
}

/// Reads a stored melody. Merges once let two of its notes share an ID (Plan 22).
fn read_notes(json: &str) -> Result<Vec<NoteEvent>, DbError> {
    let mut notes: Vec<NoteEvent> = serde_json::from_str(json)?;
    separate_note_ids(&mut notes);
    Ok(notes)
}

fn row_to_track(r: &rusqlite::Row<'_>) -> rusqlite::Result<TrackRecord> {
    let status_str: String = r.get(10)?;
    let rating: Option<i32> = r.get(11)?;
    Ok(TrackRecord {
        id: r.get(0)?,
        source_path: r.get(1)?,
        content_hash: r.get(2)?,
        title: r.get(3)?,
        artist: r.get(4)?,
        album: r.get(5)?,
        duration_sec: r.get(6)?,
        sample_rate_hz: r.get(7)?,
        format_label: r.get(8)?,
        available: r.get::<_, i32>(9)? != 0,
        analysis_status: TrackAnalysisStatus::parse(&status_str),
        subjective_comfort_rating: rating.map(|v| v as u8),
    })
}

fn hash_str(s: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    let digest = hasher.finalize();
    hex_encode(&digest)
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}
