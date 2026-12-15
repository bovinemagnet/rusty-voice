//! Separation evaluation corpus: aligned mixture and isolated-vocal reference
//! files, pinned by SHA-256, scored with chunked median SDR (PRD 9).
//!
//! A missing asset, a hash mismatch or a decode failure marks that track as
//! failed in the report; it is never skipped, and an empty corpus is an error.
//! Peak memory is not measured here: wrap the CLI in `/usr/bin/time -l`
//! (macOS) or `/usr/bin/time -v` (Linux).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::manifest::{FileCheck, check_file_sha256};
use crate::metrics::chunked_median_sdr_db;
use crate::{SeparationError, SpectralCenterVocalSeparator, VocalSeparator, decode_file};

/// Corpus manifest schema this crate understands.
const SCHEMA_VERSION: u32 = 1;

const USAGE: &str = "usage: eval_separation <corpus.json> [--model <manifest.json>]";

/// Which part of the corpus a track belongs to. Only `Evaluation` tracks
/// contribute to aggregate statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Split {
    Tuning,
    Evaluation,
}

/// One mixture with its aligned isolated-vocal reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeparationTrack {
    pub id: String,
    pub singer_id: String,
    pub mixture_rel_path: PathBuf,
    pub vocals_rel_path: PathBuf,
    pub mixture_sha256: String,
    pub vocals_sha256: String,
    pub licence: String,
    pub provenance: String,
    pub split: Split,
    pub style: String,
}

/// JSON corpus manifest. Asset paths are relative to the manifest's directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeparationCorpusManifest {
    pub schema_version: u32,
    pub description: String,
    pub tracks: Vec<SeparationTrack>,
}

/// Outcome for one track. `failure` is set when the track could not be scored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackResult {
    pub id: String,
    pub singer_id: String,
    pub split: Split,
    pub style: String,
    pub vocal_sdr_db: Option<f64>,
    pub accompaniment_sdr_db: Option<f64>,
    pub audio_duration_sec: Option<f64>,
    pub wall_time_sec: Option<f64>,
    pub realtime_factor: Option<f64>,
    pub failure: Option<String>,
}

/// Statistics over `Evaluation` split tracks only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Aggregate {
    pub evaluation_tracks: usize,
    pub evaluation_tracks_failed: usize,
    pub median_vocal_sdr_db: Option<f64>,
    pub median_accompaniment_sdr_db: Option<f64>,
    pub total_audio_duration_sec: f64,
    pub total_wall_time_sec: f64,
    pub realtime_factor: Option<f64>,
}

/// Where the run happened.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub os: String,
    pub arch: String,
    pub cpu: String,
    pub logical_cores: usize,
}

/// Complete evaluation report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusReport {
    pub description: String,
    pub algorithm_version: String,
    pub runtime: RuntimeInfo,
    pub tracks: Vec<TrackResult>,
    pub aggregate: Aggregate,
}

impl CorpusReport {
    /// Number of tracks (any split) that could not be scored.
    #[must_use]
    pub fn failed_tracks(&self) -> usize {
        self.tracks.iter().filter(|t| t.failure.is_some()).count()
    }
}

/// Why an evaluation could not run at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorpusError {
    /// Bad command line.
    Usage(String),
    /// The corpus lists no tracks; an empty success is never reported.
    Empty,
    /// The corpus manifest is unreadable or invalid.
    Manifest(String),
    /// A requested capability is not available in this build.
    Blocked(String),
    /// The model could not be loaded.
    Model(SeparationError),
}

impl std::fmt::Display for CorpusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Usage(msg) => write!(f, "{msg}\n{USAGE}"),
            Self::Empty => write!(
                f,
                "corpus lists no tracks; refusing to report an empty success"
            ),
            Self::Manifest(msg) => write!(f, "invalid corpus: {msg}"),
            Self::Blocked(msg) => write!(f, "blocked: {msg}"),
            Self::Model(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CorpusError {}

/// Process exit code: 2 for usage errors, an empty corpus or a blocked
/// capability; 1 for an unreadable corpus or an unusable model.
#[must_use]
pub fn exit_code(error: &CorpusError) -> u8 {
    match error {
        CorpusError::Usage(_) | CorpusError::Empty | CorpusError::Blocked(_) => 2,
        CorpusError::Manifest(_) | CorpusError::Model(_) => 1,
    }
}

/// Parses `<corpus.json> [--model <manifest.json>]`, loads the backend and
/// evaluates. Without `--model` the spectral backend is used; `--model` never
/// falls back to it.
pub fn run_cli(args: &[String]) -> Result<CorpusReport, CorpusError> {
    let mut corpus: Option<&str> = None;
    let mut model: Option<&str> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--model" {
            let value = iter
                .next()
                .ok_or_else(|| CorpusError::Usage("--model needs a manifest path".into()))?;
            model = Some(value);
        } else if arg.starts_with("--") || corpus.is_some() {
            return Err(CorpusError::Usage(format!("unexpected argument {arg}")));
        } else {
            corpus = Some(arg);
        }
    }
    let corpus = corpus.ok_or_else(|| CorpusError::Usage("corpus path is required".into()))?;
    let separator: Box<dyn VocalSeparator> = match model {
        None => Box::new(SpectralCenterVocalSeparator),
        Some(manifest) => load_model(Path::new(manifest))?,
    };
    evaluate_corpus(Path::new(corpus), separator.as_ref())
}

#[cfg(feature = "onnx")]
fn load_model(manifest: &Path) -> Result<Box<dyn VocalSeparator>, CorpusError> {
    let manifest = crate::load_manifest(manifest).map_err(CorpusError::Model)?;
    let separator = crate::load_onnx_separator(&manifest).map_err(CorpusError::Model)?;
    Ok(Box::new(separator))
}

#[cfg(not(feature = "onnx"))]
fn load_model(_manifest: &Path) -> Result<Box<dyn VocalSeparator>, CorpusError> {
    Err(CorpusError::Blocked(
        "built without the onnx feature".into(),
    ))
}

/// Evaluates every track of the corpus at `corpus_path` with `separator`.
///
/// Per-track problems (missing asset, hash mismatch, decode failure, length
/// or sample-rate disagreement) are recorded in the report, not skipped.
pub fn evaluate_corpus(
    corpus_path: &Path,
    separator: &dyn VocalSeparator,
) -> Result<CorpusReport, CorpusError> {
    let raw = std::fs::read_to_string(corpus_path).map_err(|e| {
        CorpusError::Manifest(format!("cannot read {}: {e}", corpus_path.display()))
    })?;
    let manifest: SeparationCorpusManifest =
        serde_json::from_str(&raw).map_err(|e| CorpusError::Manifest(e.to_string()))?;
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(CorpusError::Manifest(format!(
            "unsupported schema_version {}, expected {SCHEMA_VERSION}",
            manifest.schema_version
        )));
    }
    if manifest.tracks.is_empty() {
        return Err(CorpusError::Empty);
    }
    check_singer_disjoint(&manifest.tracks)?;

    let root = corpus_path.parent().unwrap_or_else(|| Path::new("."));
    let tracks: Vec<TrackResult> = manifest
        .tracks
        .iter()
        .map(|track| match evaluate_track(root, track, separator) {
            Ok(scored) => result_for(track, Some(scored), None),
            Err(failure) => result_for(track, None, Some(failure)),
        })
        .collect();
    let aggregate = aggregate(&tracks);
    Ok(CorpusReport {
        description: manifest.description,
        algorithm_version: separator.algorithm_version().to_string(),
        runtime: runtime_info(),
        tracks,
        aggregate,
    })
}

fn check_singer_disjoint(tracks: &[SeparationTrack]) -> Result<(), CorpusError> {
    let singers = |split: Split| -> Vec<&str> {
        tracks
            .iter()
            .filter(|t| t.split == split)
            .map(|t| t.singer_id.as_str())
            .collect()
    };
    let tuning = singers(Split::Tuning);
    match singers(Split::Evaluation)
        .into_iter()
        .find(|s| tuning.contains(s))
    {
        Some(singer) => Err(CorpusError::Manifest(format!(
            "singer {singer} appears in both the tuning and evaluation splits"
        ))),
        None => Ok(()),
    }
}

struct Scored {
    vocal_sdr_db: Option<f64>,
    accompaniment_sdr_db: Option<f64>,
    audio_duration_sec: f64,
    wall_time_sec: f64,
}

fn result_for(
    track: &SeparationTrack,
    scored: Option<Scored>,
    failure: Option<String>,
) -> TrackResult {
    TrackResult {
        id: track.id.clone(),
        singer_id: track.singer_id.clone(),
        split: track.split,
        style: track.style.clone(),
        vocal_sdr_db: scored.as_ref().and_then(|s| s.vocal_sdr_db),
        accompaniment_sdr_db: scored.as_ref().and_then(|s| s.accompaniment_sdr_db),
        audio_duration_sec: scored.as_ref().map(|s| s.audio_duration_sec),
        wall_time_sec: scored.as_ref().map(|s| s.wall_time_sec),
        realtime_factor: scored
            .as_ref()
            .filter(|s| s.audio_duration_sec > 0.0)
            .map(|s| s.wall_time_sec / s.audio_duration_sec),
        failure,
    }
}

/// Resolves `rel` under `root`, checks the file exists and matches `expected`.
fn verified_asset(root: &Path, rel: &Path, expected: &str, role: &str) -> Result<PathBuf, String> {
    let path = root.join(rel);
    match check_file_sha256(&path, expected) {
        FileCheck::Matches => Ok(path),
        FileCheck::Missing(_) => Err(format!("missing {role} asset {}", path.display())),
        FileCheck::Unreadable(e) => {
            Err(format!("cannot read {role} asset {}: {e}", path.display()))
        }
        FileCheck::Mismatch { actual } => Err(format!(
            "{role} asset {} sha256 mismatch: manifest expects {expected}, file has {actual}",
            path.display()
        )),
    }
}

fn evaluate_track(
    root: &Path,
    track: &SeparationTrack,
    separator: &dyn VocalSeparator,
) -> Result<Scored, String> {
    let mixture_path = verified_asset(
        root,
        &track.mixture_rel_path,
        &track.mixture_sha256,
        "mixture",
    )?;
    let vocals_path = verified_asset(root, &track.vocals_rel_path, &track.vocals_sha256, "vocals")?;
    let never = AtomicBool::new(false);
    let mixture = decode_file(&mixture_path, &never).map_err(|e| e.to_string())?;
    let vocals = decode_file(&vocals_path, &never).map_err(|e| e.to_string())?;
    if mixture.sample_rate_hz != vocals.sample_rate_hz {
        return Err(format!(
            "mixture is {} Hz but vocals are {} Hz",
            mixture.sample_rate_hz, vocals.sample_rate_hz
        ));
    }
    if mixture.stereo_interleaved.len() != vocals.stereo_interleaved.len() {
        return Err(format!(
            "mixture has {} frames but vocals have {}",
            mixture.stereo_interleaved.len() / 2,
            vocals.stereo_interleaved.len() / 2
        ));
    }
    let rate = mixture.sample_rate_hz;

    let started = Instant::now();
    let stems = separator
        .separate_stereo(&mixture.stereo_interleaved, rate, &never, &mut |_| {})
        .map_err(|e| e.to_string())?;
    let wall_time_sec = started.elapsed().as_secs_f64();

    let reference_vocal: Vec<f32> = vocals
        .stereo_interleaved
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[l, r]| (l + r) / 2.0)
        .collect();
    let reference_accompaniment: Vec<f32> = mixture
        .stereo_interleaved
        .iter()
        .zip(&vocals.stereo_interleaved)
        .map(|(m, v)| m - v)
        .collect();
    if stems.vocal_mono.len() != reference_vocal.len()
        || stems.accompaniment_stereo.len() != reference_accompaniment.len()
    {
        return Err("separator returned stems of the wrong length".into());
    }
    let chunk_frames = rate as usize;
    Ok(Scored {
        vocal_sdr_db: chunked_median_sdr_db(&reference_vocal, &stems.vocal_mono, chunk_frames),
        accompaniment_sdr_db: chunked_median_sdr_db(
            &reference_accompaniment,
            &stems.accompaniment_stereo,
            chunk_frames * 2,
        ),
        audio_duration_sec: reference_vocal.len() as f64 / f64::from(rate),
        wall_time_sec,
    })
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    })
}

/// Statistics over `Evaluation` tracks only; failed tracks are counted, not hidden.
fn aggregate(tracks: &[TrackResult]) -> Aggregate {
    let evaluation: Vec<&TrackResult> = tracks
        .iter()
        .filter(|t| t.split == Split::Evaluation)
        .collect();
    let total_audio_duration_sec: f64 =
        evaluation.iter().filter_map(|t| t.audio_duration_sec).sum();
    let total_wall_time_sec: f64 = evaluation.iter().filter_map(|t| t.wall_time_sec).sum();
    Aggregate {
        evaluation_tracks: evaluation.len(),
        evaluation_tracks_failed: evaluation.iter().filter(|t| t.failure.is_some()).count(),
        median_vocal_sdr_db: median(evaluation.iter().filter_map(|t| t.vocal_sdr_db).collect()),
        median_accompaniment_sdr_db: median(
            evaluation
                .iter()
                .filter_map(|t| t.accompaniment_sdr_db)
                .collect(),
        ),
        total_audio_duration_sec,
        total_wall_time_sec,
        realtime_factor: (total_audio_duration_sec > 0.0)
            .then(|| total_wall_time_sec / total_audio_duration_sec),
    }
}

fn runtime_info() -> RuntimeInfo {
    RuntimeInfo {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu: cpu_model().unwrap_or_else(|| "unknown".to_string()),
        logical_cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
    }
}

/// Best-effort CPU model name; `None` where the platform does not expose one cheaply.
fn cpu_model() -> Option<String> {
    if cfg!(target_os = "macos") {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "machdep.cpu.brand_string"])
            .output()
            .ok()?;
        let name = String::from_utf8(out.stdout).ok()?.trim().to_string();
        (!name.is_empty()).then_some(name)
    } else if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/cpuinfo")
            .ok()?
            .lines()
            .find_map(|l| l.strip_prefix("model name"))
            .and_then(|l| l.split_once(':'))
            .map(|(_, name)| name.trim().to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    const RATE: u32 = 8_000;

    /// Reports the downmixed input as the vocal and the remainder as accompaniment.
    struct MonoMixSeparator;

    impl VocalSeparator for MonoMixSeparator {
        fn algorithm_version(&self) -> &str {
            "mono-mix-test"
        }

        fn separate_stereo(
            &self,
            stereo: &[f32],
            sample_rate_hz: u32,
            _cancel: &AtomicBool,
            on_progress: &mut dyn FnMut(f32),
        ) -> Result<crate::SeparatedStems, SeparationError> {
            let vocal_mono: Vec<f32> = stereo.chunks(2).map(|f| (f[0] + f[1]) / 2.0).collect();
            let accompaniment_stereo = stereo
                .chunks(2)
                .zip(&vocal_mono)
                .flat_map(|(f, v)| [f[0] - v, f[1] - v])
                .collect();
            on_progress(1.0);
            Ok(crate::SeparatedStems {
                sample_rate_hz,
                vocal_mono,
                accompaniment_stereo,
                center_dominance_hop_frames: Vec::new(),
                hop_size: 0,
                algorithm_version: "mono-mix-test".into(),
            })
        }
    }

    fn tone(freq_hz: f32, amplitude: f32) -> Vec<f32> {
        (0..RATE as usize * 3)
            .map(|n| amplitude * (TAU * freq_hz * n as f32 / RATE as f32).sin())
            .collect()
    }

    fn write_wav(path: &Path, samples: &[f32]) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for &s in samples {
            writer.write_sample(s).unwrap();
        }
        writer.finalize().unwrap();
    }

    fn sha(path: &Path) -> String {
        crate::manifest::sha256_file(path).unwrap()
    }

    /// Writes mixture and vocals WAVs and returns the manifest entry.
    fn add_track(
        dir: &TempDir,
        id: &str,
        singer: &str,
        split: Split,
        mixture: &[f32],
        vocals: &[f32],
    ) -> SeparationTrack {
        let (m, v) = (format!("{id}-mix.wav"), format!("{id}-vox.wav"));
        write_wav(&dir.path().join(&m), mixture);
        write_wav(&dir.path().join(&v), vocals);
        SeparationTrack {
            id: id.into(),
            singer_id: singer.into(),
            mixture_sha256: sha(&dir.path().join(&m)),
            vocals_sha256: sha(&dir.path().join(&v)),
            mixture_rel_path: m.into(),
            vocals_rel_path: v.into(),
            licence: "synthetic".into(),
            provenance: "generated in test".into(),
            split,
            style: "test".into(),
        }
    }

    fn write_corpus(dir: &TempDir, tracks: Vec<SeparationTrack>) -> PathBuf {
        let path = dir.path().join("corpus.json");
        let manifest = SeparationCorpusManifest {
            schema_version: SCHEMA_VERSION,
            description: "test corpus".into(),
            tracks,
        };
        fs::write(&path, serde_json::to_string(&manifest).unwrap()).unwrap();
        path
    }

    #[test]
    fn empty_corpus_exits_with_code_2() {
        let dir = TempDir::new().unwrap();
        let path = write_corpus(&dir, Vec::new());
        let error = run_cli(&[path.display().to_string()]).unwrap_err();
        assert_eq!(error, CorpusError::Empty);
        assert_eq!(exit_code(&error), 2);
        assert_eq!(exit_code(&CorpusError::Usage(String::new())), 2);
        assert_eq!(exit_code(&CorpusError::Blocked(String::new())), 2);
        assert_eq!(exit_code(&CorpusError::Manifest(String::new())), 1);
    }

    #[test]
    fn missing_asset_is_reported_not_skipped() {
        let dir = TempDir::new().unwrap();
        let vocal = tone(440.0, 0.5);
        let good = add_track(&dir, "good", "a", Split::Evaluation, &vocal, &vocal);
        let lost = add_track(&dir, "lost", "b", Split::Evaluation, &vocal, &vocal);
        fs::remove_file(dir.path().join(&lost.vocals_rel_path)).unwrap();
        let path = write_corpus(&dir, vec![good, lost]);

        let report = evaluate_corpus(&path, &MonoMixSeparator).unwrap();
        assert_eq!(report.tracks.len(), 2);
        let lost = report.tracks.iter().find(|t| t.id == "lost").unwrap();
        let failure = lost.failure.as_deref().expect("missing asset must fail");
        assert!(failure.contains("missing"), "{failure}");
        assert!(lost.vocal_sdr_db.is_none());
        assert_eq!(report.failed_tracks(), 1);
        assert_eq!(report.aggregate.evaluation_tracks_failed, 1);
    }

    #[test]
    fn hash_mismatch_fails_track() {
        let dir = TempDir::new().unwrap();
        let vocal = tone(440.0, 0.5);
        let mut track = add_track(&dir, "bad", "a", Split::Evaluation, &vocal, &vocal);
        track.mixture_sha256 = "0".repeat(64);
        let path = write_corpus(&dir, vec![track]);

        let report = evaluate_corpus(&path, &MonoMixSeparator).unwrap();
        let failure = report.tracks[0].failure.as_deref().expect("must fail");
        assert!(failure.contains("sha256 mismatch"), "{failure}");
        assert!(report.tracks[0].vocal_sdr_db.is_none());
        assert_eq!(report.aggregate.median_vocal_sdr_db, None);
    }

    #[test]
    fn identity_vocal_reference_scores_high() {
        let dir = TempDir::new().unwrap();
        let vocal = tone(440.0, 0.5);
        let track = add_track(&dir, "same", "a", Split::Evaluation, &vocal, &vocal);
        let path = write_corpus(&dir, vec![track]);

        let report = evaluate_corpus(&path, &MonoMixSeparator).unwrap();
        let sdr = report.tracks[0].vocal_sdr_db.expect("scored");
        assert!(sdr > 60.0, "vocal SDR {sdr}");
        assert_eq!(report.algorithm_version, "mono-mix-test");
        assert_eq!(report.failed_tracks(), 0);
        assert!(report.tracks[0].realtime_factor.is_some());
    }

    /// Knows the true vocal and reports `scale * vocal` as the vocal estimate and
    /// the rest of the mixture as the accompaniment estimate.
    struct KnownVocalSeparator {
        vocal: Vec<f32>,
        scale: f32,
    }

    impl VocalSeparator for KnownVocalSeparator {
        fn algorithm_version(&self) -> &str {
            "known-vocal-test"
        }

        fn separate_stereo(
            &self,
            stereo: &[f32],
            sample_rate_hz: u32,
            _cancel: &AtomicBool,
            _on_progress: &mut dyn FnMut(f32),
        ) -> Result<crate::SeparatedStems, SeparationError> {
            let vocal_mono: Vec<f32> = self.vocal.iter().map(|v| self.scale * v).collect();
            let accompaniment_stereo = stereo
                .chunks(2)
                .zip(&vocal_mono)
                .flat_map(|(f, v)| [f[0] - v, f[1] - v])
                .collect();
            Ok(crate::SeparatedStems {
                sample_rate_hz,
                vocal_mono,
                accompaniment_stereo,
                center_dominance_hop_frames: Vec::new(),
                hop_size: 0,
                algorithm_version: "known-vocal-test".into(),
            })
        }
    }

    /// Mixture = 0.5 vocal tone + 0.25 accompaniment tone (whole cycles per
    /// 1 s chunk, so the tones are orthogonal). An exact vocal estimate gives an
    /// exact accompaniment estimate; half the vocal leaves 0.25 of the vocal in
    /// the accompaniment error, which is hand-computable:
    /// vocal SDR = 10 log10(0.125 / 0.03125) = 6.02 dB and
    /// accompaniment SDR = 10 log10(0.03125 / 0.03125) = 0 dB.
    #[test]
    fn accompaniment_sdr_scores_known_split() {
        let dir = TempDir::new().unwrap();
        let vocal = tone(440.0, 0.5);
        let accompaniment = tone(1_000.0, 0.25);
        let mixture: Vec<f32> = vocal
            .iter()
            .zip(&accompaniment)
            .map(|(v, a)| v + a)
            .collect();
        let track = add_track(&dir, "split", "a", Split::Evaluation, &mixture, &vocal);
        let path = write_corpus(&dir, vec![track]);

        let exact = KnownVocalSeparator {
            vocal: vocal.clone(),
            scale: 1.0,
        };
        let report = evaluate_corpus(&path, &exact).unwrap();
        let (v, a) = (
            report.tracks[0].vocal_sdr_db.unwrap(),
            report.tracks[0].accompaniment_sdr_db.unwrap(),
        );
        assert!(
            v > 60.0 && a > 60.0,
            "exact split: vocal {v}, accompaniment {a}"
        );

        let half = KnownVocalSeparator { vocal, scale: 0.5 };
        let report = evaluate_corpus(&path, &half).unwrap();
        let (v, a) = (
            report.tracks[0].vocal_sdr_db.unwrap(),
            report.tracks[0].accompaniment_sdr_db.unwrap(),
        );
        assert!((v - 6.02).abs() < 0.05, "half vocal: vocal SDR {v}");
        assert!(a.abs() < 0.05, "half vocal: accompaniment SDR {a}");
    }

    #[test]
    fn evaluation_split_only_in_aggregate() {
        let dir = TempDir::new().unwrap();
        let vocal = tone(440.0, 0.5);
        let noisy: Vec<f32> = vocal
            .iter()
            .zip(tone(1_000.0, 0.5))
            .map(|(a, b)| a + b)
            .collect();
        let tuning = add_track(&dir, "tune", "a", Split::Tuning, &noisy, &vocal);
        let eval = add_track(&dir, "eval", "b", Split::Evaluation, &vocal, &vocal);
        let path = write_corpus(&dir, vec![tuning, eval]);

        let report = evaluate_corpus(&path, &MonoMixSeparator).unwrap();
        assert_eq!(report.tracks.len(), 2);
        assert_eq!(report.tracks[0].split, Split::Tuning);
        assert_eq!(report.tracks[1].split, Split::Evaluation);
        assert!(report.tracks[0].vocal_sdr_db.unwrap() < 30.0);
        assert_eq!(report.aggregate.evaluation_tracks, 1);
        assert_eq!(
            report.aggregate.median_vocal_sdr_db,
            report.tracks[1].vocal_sdr_db
        );
    }

    #[test]
    fn singer_shared_between_splits_is_rejected() {
        let dir = TempDir::new().unwrap();
        let vocal = tone(440.0, 0.5);
        let a = add_track(&dir, "a", "same", Split::Tuning, &vocal, &vocal);
        let b = add_track(&dir, "b", "same", Split::Evaluation, &vocal, &vocal);
        let path = write_corpus(&dir, vec![a, b]);
        let error = evaluate_corpus(&path, &MonoMixSeparator).unwrap_err();
        assert!(matches!(error, CorpusError::Manifest(m) if m.contains("singer")));
    }

    #[cfg(not(feature = "onnx"))]
    #[test]
    fn model_without_onnx_feature_is_blocked() {
        let error =
            run_cli(&["corpus.json".into(), "--model".into(), "m.json".into()]).unwrap_err();
        assert_eq!(exit_code(&error), 2);
        assert!(error.to_string().contains("built without the onnx feature"));
    }

    #[test]
    fn usage_errors_exit_with_code_2() {
        for args in [
            vec![],
            vec!["--model".to_string()],
            vec!["a".into(), "b".into()],
            vec!["corpus.json".into(), "--modle".into(), "m.json".into()],
        ] {
            let error = run_cli(&args).unwrap_err();
            assert_eq!(exit_code(&error), 2, "{args:?}");
        }
    }
}
