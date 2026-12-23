//! Disposable stem cache kept strictly outside user edits and practice history,
//! with atomic file writes, separator-version key validation, configurable byte
//! budget, and clear-cache action (PRD Section 8, Plan 3).

use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusty_voice_analysis::SeparatedStems;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("cache I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid cached stem file header")]
    InvalidFormat,
    #[error("cached stem separator version mismatch (expected '{expected}', found '{found}')")]
    VersionMismatch { expected: String, found: String },
}

const MAGIC_V1: &[u8; 8] = b"RVSTEM01";
const MAGIC_V2: &[u8; 8] = b"RVSTEM02";
static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Manages disposable cached stems on local disk.
#[derive(Debug, Clone)]
pub struct StemCache {
    root_dir: PathBuf,
    budget_bytes: u64,
}

impl StemCache {
    /// Opens or creates a stem cache directory with the given byte budget (default e.g. 512 MiB).
    pub fn open(root_dir: PathBuf, budget_bytes: u64) -> Result<Self, CacheError> {
        fs::create_dir_all(&root_dir)?;
        Ok(Self {
            root_dir,
            budget_bytes: budget_bytes.max(16 * 1024 * 1024),
        })
    }

    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    #[must_use]
    pub const fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    pub fn set_budget_bytes(&mut self, budget_bytes: u64) {
        self.budget_bytes = budget_bytes.max(16 * 1024 * 1024);
    }

    /// Computes a deterministic stem cache path keyed by content hash + separator version.
    #[must_use]
    pub fn stem_path(&self, content_hash: &str, separator_version: &str) -> PathBuf {
        let safe_ver: String = separator_version
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.root_dir.join(format!(
            "{}_{}.rvstem",
            &content_hash[..content_hash.len().min(24)],
            safe_ver
        ))
    }

    /// Saves separated stems atomically (write temp file + flush + rename) to the
    /// disposable cache and enforces the byte budget (Plan 3).
    pub fn save_stems(
        &self,
        content_hash: &str,
        stems: &SeparatedStems,
    ) -> Result<PathBuf, CacheError> {
        let path = self.stem_path(content_hash, &stems.algorithm_version);
        let tmp_seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path =
            self.root_dir
                .join(format!(".tmp_{}_{}.rvstem", std::process::id(), tmp_seq));

        let write_res: Result<(), CacheError> = (|| {
            // Buffered: a song has millions of samples, each a separate write here.
            let mut f = BufWriter::new(File::create(&tmp_path)?);
            f.write_all(MAGIC_V2)?;
            let ver_bytes = stems.algorithm_version.as_bytes();
            f.write_all(&(ver_bytes.len() as u32).to_le_bytes())?;
            f.write_all(ver_bytes)?;
            f.write_all(&stems.sample_rate_hz.to_le_bytes())?;
            f.write_all(&(stems.vocal_mono.len() as u64).to_le_bytes())?;
            for &s in &stems.vocal_mono {
                f.write_all(&s.to_le_bytes())?;
            }
            for &s in &stems.accompaniment_stereo {
                f.write_all(&s.to_le_bytes())?;
            }
            f.flush()?;
            f.get_ref().sync_all()?;
            Ok(())
        })();

        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }

        fs::rename(&tmp_path, &path)?;
        let _ = self.enforce_budget();
        Ok(path)
    }

    /// Loads cached stems if present, valid, and matching `algorithm_version`.
    pub fn load_stems(
        &self,
        path: &Path,
        algorithm_version: &str,
    ) -> Result<SeparatedStems, CacheError> {
        let mut f = File::open(path)?;
        let mut magic = [0u8; 8];
        f.read_exact(&mut magic)?;

        let stored_version = if &magic == MAGIC_V2 {
            let mut vlen_buf = [0u8; 4];
            f.read_exact(&mut vlen_buf)?;
            let vlen = u32::from_le_bytes(vlen_buf) as usize;
            if vlen > 256 {
                return Err(CacheError::InvalidFormat);
            }
            let mut ver_bytes = vec![0u8; vlen];
            f.read_exact(&mut ver_bytes)?;
            let ver = String::from_utf8(ver_bytes).map_err(|_| CacheError::InvalidFormat)?;
            if ver != algorithm_version {
                return Err(CacheError::VersionMismatch {
                    expected: algorithm_version.to_string(),
                    found: ver,
                });
            }
            ver
        } else if &magic == MAGIC_V1 {
            algorithm_version.to_string()
        } else {
            return Err(CacheError::InvalidFormat);
        };

        let mut u32_buf = [0u8; 4];
        let mut u64_buf = [0u8; 8];
        f.read_exact(&mut u32_buf)?;
        let sample_rate_hz = u32::from_le_bytes(u32_buf);
        f.read_exact(&mut u64_buf)?;
        let frames = u64::from_le_bytes(u64_buf) as usize;

        let mut vocal_bytes = vec![0u8; frames * 4];
        f.read_exact(&mut vocal_bytes)?;
        let vocal_mono: Vec<f32> = vocal_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();

        let mut acc_bytes = vec![0u8; frames * 2 * 4];
        f.read_exact(&mut acc_bytes)?;
        let accompaniment_stereo: Vec<f32> = acc_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();

        Ok(SeparatedStems {
            sample_rate_hz,
            vocal_mono,
            accompaniment_stereo,
            center_dominance_hop_frames: Vec::new(),
            hop_size: 512,
            algorithm_version: stored_version,
        })
    }

    /// Total disk usage of disposable cached stems in bytes.
    pub fn total_bytes(&self) -> u64 {
        let Ok(entries) = fs::read_dir(&self.root_dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter_map(|e| e.metadata().ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum()
    }

    /// Evicts oldest cached stem files until disk usage is within `budget_bytes`.
    pub fn enforce_budget(&self) -> Result<(), CacheError> {
        let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
        let mut total = 0u64;
        for entry in fs::read_dir(&self.root_dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_file() {
                let len = meta.len();
                let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                total += len;
                files.push((entry.path(), len, mtime));
            }
        }
        if total <= self.budget_bytes {
            return Ok(());
        }
        files.sort_by_key(|(_, _, mtime)| *mtime);
        for (path, len, _) in files {
            if total <= self.budget_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
        Ok(())
    }

    /// Clears all disposable stem cache files without touching SQLite edits or history.
    pub fn clear(&self) -> Result<usize, CacheError> {
        let mut removed = 0usize;
        let mut failure = None;
        for entry in fs::read_dir(&self.root_dir)? {
            let entry = entry?;
            if entry.metadata()?.is_file() {
                // One file that cannot be removed must not keep the rest.
                match fs::remove_file(entry.path()) {
                    Ok(()) => removed += 1,
                    Err(e) => failure = Some(e),
                }
            }
        }
        failure.map_or(Ok(removed), |e| Err(e.into()))
    }
}
