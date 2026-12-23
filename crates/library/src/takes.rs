//! Recordings of scored passes the singer chose to keep, one WAV file per attempt
//! (Plan 14). They are the singer's data, so they live outside the disposable cache.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, ErrorKind, Write};
use std::path::PathBuf;

const PREFIX: &str = "take-";
const SUFFIX: &str = ".wav";
const UNFINISHED_SUFFIX: &str = ".wav.tmp";

/// Folder of takes, each named after the attempt it belongs to.
#[derive(Debug, Clone)]
pub struct TakeStore {
    root: PathBuf,
}

impl TakeStore {
    /// Creates the folder if needed and removes takes a previous run left unfinished.
    pub fn open(root: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        let store = Self { root };
        for (name, _) in store.files()? {
            if name.starts_with(PREFIX) && name.ends_with(UNFINISHED_SUFFIX) {
                fs::remove_file(store.root.join(name))?;
            }
        }
        Ok(store)
    }

    /// Writes a mono 16-bit WAV. The take appears only once it is complete.
    pub fn save(&self, attempt_id: &str, sample_rate_hz: u32, samples: &[i16]) -> io::Result<()> {
        let path = self.file_for(attempt_id).ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "attempt ID is not a file name")
        })?;
        let unfinished = path.with_extension("wav.tmp");
        write_wav(&unfinished, sample_rate_hz, samples)
            .and_then(|()| fs::rename(&unfinished, &path))
            .inspect_err(|_| {
                let _ = fs::remove_file(&unfinished);
            })
    }

    /// The take's file, if the attempt has one.
    #[must_use]
    pub fn path(&self, attempt_id: &str) -> Option<PathBuf> {
        self.file_for(attempt_id).filter(|p| p.is_file())
    }

    /// Removes an attempt's take. An attempt without one is not an error.
    pub fn delete(&self, attempt_id: &str) -> io::Result<()> {
        match self.file_for(attempt_id).map(fs::remove_file) {
            Some(Err(e)) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// IDs of the attempts that have a take.
    pub fn attempt_ids(&self) -> io::Result<HashSet<String>> {
        let files = self.files()?;
        Ok(files
            .iter()
            .filter_map(|(name, _)| attempt_id_of(name))
            .map(str::to_owned)
            .collect())
    }

    /// Removes every take whose attempt is not in `attempt_ids`, returning how many. One
    /// that cannot be removed does not stop the rest, and its error is returned at the end.
    pub fn retain(&self, attempt_ids: &HashSet<String>) -> io::Result<usize> {
        let mut removed = 0;
        let mut failure = None;
        for id in self.attempt_ids()?.difference(attempt_ids) {
            match self.delete(id) {
                Ok(()) => removed += 1,
                Err(e) => failure = Some(e),
            }
        }
        failure.map_or(Ok(removed), Err)
    }

    /// Space used by all takes.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.files().map_or(0, |files| {
            files
                .iter()
                .filter(|(name, _)| attempt_id_of(name).is_some())
                .map(|(_, bytes)| bytes)
                .sum()
        })
    }

    fn file_for(&self, attempt_id: &str) -> Option<PathBuf> {
        is_plain(attempt_id).then(|| self.root.join(format!("{PREFIX}{attempt_id}{SUFFIX}")))
    }

    fn files(&self) -> io::Result<Vec<(String, u64)>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_file()
                && let Ok(name) = entry.file_name().into_string()
            {
                out.push((name, meta.len()));
            }
        }
        Ok(out)
    }
}

fn is_plain(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn attempt_id_of(file_name: &str) -> Option<&str> {
    file_name
        .strip_prefix(PREFIX)?
        .strip_suffix(SUFFIX)
        .filter(|id| is_plain(id))
}

fn write_wav(path: &std::path::Path, sample_rate_hz: u32, samples: &[i16]) -> io::Result<()> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut f = BufWriter::new(File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_bytes).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16_u32.to_le_bytes())?;
    f.write_all(&1_u16.to_le_bytes())?; // PCM
    f.write_all(&1_u16.to_le_bytes())?; // mono
    f.write_all(&sample_rate_hz.to_le_bytes())?;
    f.write_all(&(sample_rate_hz * 2).to_le_bytes())?;
    f.write_all(&2_u16.to_le_bytes())?; // block align
    f.write_all(&16_u16.to_le_bytes())?; // bits per sample
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    for s in samples {
        f.write_all(&s.to_le_bytes())?;
    }
    f.flush()?;
    f.get_ref().sync_all()
}
