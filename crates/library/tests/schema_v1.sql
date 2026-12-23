-- Schema version 1, as the first release of the library created it (`user_version` 0).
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
