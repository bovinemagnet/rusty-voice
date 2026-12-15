//! Recursive folder scanning, single-file import, content hashing, rescan,
//! and missing-file detection without erasing practice history (LIB-01, LIB-02).

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};
use uuid::Uuid;
use walkdir::WalkDir;

use crate::db::{DbError, LibraryDb, TrackAnalysisStatus, TrackRecord, hex_encode};
use crate::decoder::{TrackMetadata, is_supported_extension, probe_audio_file};

/// Individual file import failure reported without halting the batch (LIB-01).
#[derive(Debug, Clone)]
pub struct ImportFailure {
    pub path: PathBuf,
    pub reason: String,
}

/// One scanned, hashed, and probed audio file ready to be committed into SQLite.
#[derive(Debug, Clone)]
pub struct ProbedImportFile {
    pub path: PathBuf,
    pub content_hash: String,
    pub metadata: TrackMetadata,
}

/// Off-thread scan & probe result preserving directory traversal and file errors.
#[derive(Debug, Clone, Default)]
pub struct ScannedImportBatch {
    pub probed: Vec<ProbedImportFile>,
    pub ignored_unsupported: usize,
    pub failures: Vec<ImportFailure>,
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

/// Scans files and folders recursively, computes read-only SHA-256 hashes, and
/// probes supported audio files without touching SQLite. Preserves individual
/// `WalkDir` traversal errors, read errors, and decode errors, and checks
/// `cancel_flag` cooperatively between entries.
pub fn scan_and_probe_paths(paths: &[PathBuf], cancel_flag: &AtomicBool) -> ScannedImportBatch {
    let mut batch = ScannedImportBatch::default();
    let mut candidate_files: Vec<PathBuf> = Vec::new();

    for root in paths {
        if cancel_flag.load(Ordering::Acquire) {
            return batch;
        }
        if root.is_dir() {
            for entry_res in WalkDir::new(root).follow_links(false) {
                if cancel_flag.load(Ordering::Acquire) {
                    return batch;
                }
                match entry_res {
                    Ok(entry) => {
                        if entry.file_type().is_file() {
                            candidate_files.push(entry.into_path());
                        }
                    }
                    Err(err) => {
                        batch.failures.push(ImportFailure {
                            path: err.path().map_or_else(|| root.clone(), Path::to_path_buf),
                            reason: format!("Directory traversal error: {err}"),
                        });
                    }
                }
            }
        } else if root.is_file() {
            candidate_files.push(root.clone());
        } else {
            batch.failures.push(ImportFailure {
                path: root.clone(),
                reason: "Path does not exist.".to_string(),
            });
        }
    }

    for path in candidate_files {
        if cancel_flag.load(Ordering::Acquire) {
            return batch;
        }
        if !is_supported_extension(&path) {
            batch.ignored_unsupported += 1;
            continue;
        }

        let hash = match compute_file_sha256(&path) {
            Ok(h) => h,
            Err(e) => {
                batch.failures.push(ImportFailure {
                    path,
                    reason: format!("Could not read file: {e}"),
                });
                continue;
            }
        };

        match probe_audio_file(&path) {
            Ok(metadata) => {
                batch.probed.push(ProbedImportFile {
                    path,
                    content_hash: hash,
                    metadata,
                });
            }
            Err(e) => {
                batch.failures.push(ImportFailure {
                    path,
                    reason: e.to_string(),
                });
            }
        }
    }

    batch
}

/// Commits a pre-scanned [`ScannedImportBatch`] into `db`, handling unchanged
/// files, content-hash relinking, and new track records.
pub fn commit_scanned_batch(
    db: &LibraryDb,
    batch: ScannedImportBatch,
) -> Result<ImportReport, DbError> {
    let mut report = ImportReport {
        imported: Vec::new(),
        skipped_unchanged: 0,
        ignored_unsupported: batch.ignored_unsupported,
        failures: batch.failures,
    };

    for item in batch.probed {
        let path_str = item.path.to_string_lossy().to_string();

        // Check if path already exists with identical content hash -> skip unchanged (LIB-02).
        if let Some(mut existing) = db.find_track_by_path(&path_str)?
            && existing.content_hash == item.content_hash
        {
            if !existing.available {
                existing.available = true;
                db.upsert_track(&existing)?;
            }
            report.skipped_unchanged += 1;
            continue;
        }

        // Check if identical audio content moved to a new path -> auto-relink preserving history!
        if let Some(mut moved) = db.find_track_by_hash(&item.content_hash)?
            && !Path::new(&moved.source_path).exists()
        {
            moved.source_path = path_str;
            moved.available = true;
            db.upsert_track(&moved)?;
            report.skipped_unchanged += 1;
            continue;
        }

        let record = TrackRecord {
            id: Uuid::new_v4().to_string(),
            source_path: path_str,
            content_hash: item.content_hash,
            title: item.metadata.title,
            artist: item.metadata.artist,
            album: item.metadata.album,
            duration_sec: item.metadata.duration_sec,
            sample_rate_hz: item.metadata.sample_rate_hz,
            format_label: item.metadata.format_label,
            available: true,
            analysis_status: TrackAnalysisStatus::Unanalysed,
            subjective_comfort_rating: None,
        };
        db.upsert_track(&record)?;
        report.imported.push(record);
    }

    Ok(report)
}

/// Imports one or more files or folders recursively into `db` (LIB-01, LIB-02).
///
/// Handles nested Unicode paths, skips unrelated documents, skips unchanged content
/// on rescan, and reports corrupt/unplayable audio files and traversal errors individually.
pub fn import_paths(db: &LibraryDb, paths: &[PathBuf]) -> Result<ImportReport, DbError> {
    let never_cancel = AtomicBool::new(false);
    let batch = scan_and_probe_paths(paths, &never_cancel);
    commit_scanned_batch(db, batch)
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
