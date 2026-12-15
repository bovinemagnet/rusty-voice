//! Local SQLite persistence for tracks, analyses, melody revisions, singer
//! profiles, device calibrations, practice presets, attempts, and resumable
//! analysis queue state (LIB-02, LIB-03, ANA-04, PRO-01, AUD-03, HIS-01, Section 8).

use std::path::Path;

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use rusty_voice_analysis::{
    AnalysisInputMode, AnalysisJob, AnalysisJobState, AnalysisQualityState, AnalysisResult,
    MelodyRevision,
};
use rusty_voice_scoring::{
    Difficulty, PhraseScoreSummary, RangeSummary, SingerProfile, VocalRange,
};
use rusty_voice_transport::DeviceRouteSignature;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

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
    pub created_at_utc: String,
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
        Ok(())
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

        self.conn.execute(
            "INSERT INTO analyses (id, track_id, result_json, stem_cache_path, created_at_utc) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![analysis_id, track_id, result_json, stem_cache_path, now],
        )?;

        let status = match result.quality_state {
            AnalysisQualityState::Usable => TrackAnalysisStatus::Ready,
            AnalysisQualityState::ProvisionalNeedsReview => TrackAnalysisStatus::NeedsReview,
            AnalysisQualityState::InsufficientVocalEvidence => {
                TrackAnalysisStatus::NoReliableVocals
            }
        };
        self.set_track_analysis_status(track_id, status)?;

        let rev = MelodyRevision::initial(&analysis_id, result.notes.clone(), now.clone());
        self.save_melody_revision(track_id, &rev)?;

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

    pub fn get_latest_analysis(&self, track_id: &str) -> Result<Option<StoredAnalysis>, DbError> {
        let row: Option<(String, String, String, Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT id, track_id, result_json, stem_cache_path, created_at_utc FROM analyses WHERE track_id = ?1 ORDER BY created_at_utc DESC LIMIT 1",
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
            notes: serde_json::from_str(&notes_json)?,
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
            notes: serde_json::from_str(&notes_json)?,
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

    pub fn list_presets(
        &self,
        profile_id: &str,
        track_id: &str,
    ) -> Result<Vec<PracticePreset>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, profile_id, track_id, name, loop_start_frame, loop_end_frame, loop_sample_rate_hz, loop_enabled, semitone_shift, guide_level, difficulty, updated_at_utc FROM practice_presets WHERE profile_id = ?1 AND track_id = ?2 ORDER BY updated_at_utc DESC",
        )?;
        let rows = stmt.query_map(params![profile_id, track_id], |r| {
            let diff_str: String = r.get(10)?;
            let difficulty: Difficulty =
                serde_json::from_str(&diff_str).unwrap_or(Difficulty::Standard);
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
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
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
        self.conn.execute(
            r#"
            INSERT INTO attempts (
                id, profile_id, track_id, melody_revision_id, semitone_shift,
                difficulty, phrase_start_sec, phrase_end_sec, calibrated,
                completion_status, summary_json, created_at_utc
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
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
                attempt.created_at_utc,
            ],
        )?;
        Ok(())
    }

    pub fn list_attempts(
        &self,
        profile_id: &str,
        track_id: &str,
    ) -> Result<Vec<AttemptRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, profile_id, track_id, melody_revision_id, semitone_shift, difficulty, phrase_start_sec, phrase_end_sec, calibrated, completion_status, summary_json, created_at_utc FROM attempts WHERE profile_id = ?1 AND track_id = ?2 ORDER BY created_at_utc DESC",
        )?;
        let rows = stmt.query_map(params![profile_id, track_id], |r| {
            let diff_str: String = r.get(5)?;
            let sum_str: String = r.get(10)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i32>(4)? as i8,
                diff_str,
                r.get::<_, Option<f64>>(6)?,
                r.get::<_, Option<f64>>(7)?,
                r.get::<_, i32>(8)? != 0,
                r.get::<_, String>(9)?,
                sum_str,
                r.get::<_, String>(11)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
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
                created,
            ) = row?;
            out.push(AttemptRecord {
                id,
                profile_id: pid,
                track_id: tid,
                melody_revision_id: rev_id,
                semitone_shift: shift,
                difficulty: serde_json::from_str(&diff_str).unwrap_or(Difficulty::Standard),
                phrase_start_sec: p_start,
                phrase_end_sec: p_end,
                calibrated: cal,
                completion_status: status,
                summary: serde_json::from_str(&sum_str)?,
                created_at_utc: created,
            });
        }
        Ok(out)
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
            "DELETE FROM attempts; DELETE FROM practice_presets; DELETE FROM analysis_queue; DELETE FROM melody_revisions; DELETE FROM analyses; DELETE FROM tracks; DELETE FROM profiles; DELETE FROM device_calibrations;",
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
