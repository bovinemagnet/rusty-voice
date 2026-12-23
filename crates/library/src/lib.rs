//! Local music library, Symphonia audio decoding (FLAC, MP3, WAV), recursive
//! folder scanning, SQLite persistence, stem cache management, and search/filter
//! (LIB-01..04, HIS-01, AUD-03, Section 8).

pub mod cache;
pub mod db;
pub mod decoder;
pub mod query;
pub mod scanner;
pub mod takes;

pub use cache::StemCache;
pub use db::{
    AttemptRecord, AttemptSettingsSnapshot, CURRENT_SCHEMA_VERSION, CalibrationRecord, LibraryDb,
    PendingReanalysis, PracticePreset, ReanalysisPublishMode, TrackAnalysisStatus, TrackRecord,
    UiPreferences,
};
pub use decoder::{
    DecodeError, DecodedAudio, TrackMetadata, decode_audio_file, decode_audio_file_cancellable,
    is_supported_extension, probe_audio_file,
};
pub use query::{LibraryFilter, LibrarySort, TrackListItem, filter_and_sort_tracks};
pub use scanner::{
    ImportFailure, ImportReport, ProbedImportFile, ScannedImportBatch, commit_scanned_batch,
    compute_file_sha256, import_paths, rescan_library, scan_and_probe_paths, scan_paths,
};
pub use takes::TakeStore;
