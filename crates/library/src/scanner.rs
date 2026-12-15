//! Recursive folder scanning, single-file import, content hashing, rescan,
//! and missing-file detection without erasing practice history (LIB-01, LIB-02).

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;
use walkdir::WalkDir;

use crate::db::{DbError, LibraryDb, TrackAnalysisStatus, TrackRecord, hex_encode};
use crate::decoder::{is_supported_extension, probe_audio_file};

/// Individual file import failure reported without halting the batch (LIB-01).
#[derive(Debug, Clone)]
pub struct ImportFailure {
    pub path: PathBuf,
    pub reason: String,
}

/// Summary of an import or recursive folder scan.
#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub imported: Vec<TrackRecord>,
    pub skipped_unchanged: usize,
    pub ignored_unsupported: usize,
    pub failures: Vec<ImportFailure>,
}

/// Computes SHA-256 hash of a file read-only without modifying the original.
pub fn compute_file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

/// Imports one or more files or folders recursively into `db` (LIB-01, LIB-02).
///
/// Handles nested Unicode paths, skips unrelated documents, skips unchanged content
/// on rescan, and reports corrupt/unplayable audio files individually.
pub fn import_paths(db: &LibraryDb, paths: &[PathBuf]) -> Result<ImportReport, DbError> {
    let mut report = ImportReport::default();
    let mut candidate_files: Vec<PathBuf> = Vec::new();

    for root in paths {
        if root.is_dir() {
            for entry in WalkDir::new(root).follow_links(false).into_iter().flatten() {
                if entry.file_type().is_file() {
                    candidate_files.push(entry.into_path());
                }
            }
        } else if root.is_file() {
            candidate_files.push(root.clone());
        } else {
            report.failures.push(ImportFailure {
                path: root.clone(),
                reason: "Path does not exist.".to_string(),
            });
        }
    }

    for path in candidate_files {
        if !is_supported_extension(&path) {
            report.ignored_unsupported += 1;
            continue;
        }

        let path_str = path.to_string_lossy().to_string();
        let hash = match compute_file_sha256(&path) {
            Ok(h) => h,
            Err(e) => {
                report.failures.push(ImportFailure {
                    path,
                    reason: format!("Could not read file: {e}"),
                });
                continue;
            }
        };

        // Check if path already exists with identical content hash -> skip unchanged (LIB-02).
        if let Some(mut existing) = db.find_track_by_path(&path_str)?
            && existing.content_hash == hash
        {
            if !existing.available {
                existing.available = true;
                db.upsert_track(&existing)?;
            }
            report.skipped_unchanged += 1;
            continue;
        }

        // Check if identical audio content moved to a new path -> auto-relink preserving history!
        if let Some(mut moved) = db.find_track_by_hash(&hash)?
            && !Path::new(&moved.source_path).exists()
        {
            moved.source_path = path_str;
            moved.available = true;
            db.upsert_track(&moved)?;
            report.skipped_unchanged += 1;
            continue;
        }

        match probe_audio_file(&path) {
            Ok(meta) => {
                let record = TrackRecord {
                    id: Uuid::new_v4().to_string(),
                    source_path: path_str,
                    content_hash: hash,
                    title: meta.title,
                    artist: meta.artist,
                    album: meta.album,
                    duration_sec: meta.duration_sec,
                    sample_rate_hz: meta.sample_rate_hz,
                    format_label: meta.format_label,
                    available: true,
                    analysis_status: TrackAnalysisStatus::Unanalysed,
                    subjective_comfort_rating: None,
                };
                db.upsert_track(&record)?;
                report.imported.push(record);
            }
            Err(e) => {
                report.failures.push(ImportFailure {
                    path,
                    reason: e.to_string(),
                });
            }
        }
    }

    Ok(report)
}

/// Checks all tracks in the library and flags missing paths without erasing records (LIB-02, Section 8).
pub fn rescan_library(db: &LibraryDb) -> Result<(usize, usize), DbError> {
    let tracks = db.list_tracks()?;
    let mut available_count = 0usize;
    let mut missing_count = 0usize;

    for t in tracks {
        let exists = Path::new(&t.source_path).exists();
        if exists != t.available {
            db.set_track_availability(&t.id, exists)?;
        }
        if exists {
            available_count += 1;
        } else {
            missing_count += 1;
        }
    }
    Ok((available_count, missing_count))
}
