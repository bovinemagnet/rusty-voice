//! Local music library, Symphonia audio decoding (FLAC, MP3, WAV), recursive
//! folder scanning, SQLite persistence, stem cache management, and search/filter
//! (LIB-01..04, HIS-01, AUD-03, Section 8).

pub mod cache;
pub mod db;
pub mod decoder;
pub mod query;
pub mod scanner;

pub use cache::StemCache;
pub use db::{
    AttemptRecord, CalibrationRecord, LibraryDb, PracticePreset, TrackAnalysisStatus, TrackRecord,
};
pub use decoder::{
    DecodedAudio, TrackMetadata, decode_audio_file, is_supported_extension, probe_audio_file,
};
pub use query::{LibraryFilter, LibrarySort, TrackListItem, filter_and_sort_tracks};
pub use scanner::{ImportFailure, ImportReport, compute_file_sha256, import_paths, rescan_library};
