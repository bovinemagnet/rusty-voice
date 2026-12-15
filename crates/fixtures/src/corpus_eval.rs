//! Full offline corpus evaluation runner verifying SHA-256 integrity, real
//! Symphonia audio decoding, `SongAnalyzer` separation + melody tracking,
//! PRD Section 9 metrics, and release-gate evaluation (Plan 3).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use rusty_voice_analysis::{
    AnalysisInputMode, CorpusCategory, CorpusManifest, CorpusSplit, SongAnalyzer, TrackEvalMetrics,
    evaluate_track, sustained_range_pass_rate,
};
use rusty_voice_library::{compute_file_sha256, decode_audio_file};
use serde::{Deserialize, Serialize};

/// Per-track evaluation result emitted by [`evaluate_corpus_manifest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackEvaluationReport {
    pub track_id: String,
    pub singer_id: String,
    pub split: CorpusSplit,
    pub category: CorpusCategory,
    pub audio_duration_sec: f64,
    pub cpu_elapsed_sec: f64,
    /// PRD Section 9 metrics; `None` when the track could not be analysed.
    pub metrics: Option<TrackEvalMetrics>,
    /// Why analysis failed (for example a separator backend error); `None` on success.
    #[serde(default)]
    pub failure: Option<String>,
}

/// Summary of PRD Section 9 / Plan 3 release gate checks against evaluated tracks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseGateSummary {
    pub eval_single_lead_mix_count: usize,
    pub eval_challenge_count: usize,
    pub corpus_size_gate_passed: bool,
    pub metrics_gate_passed: bool,
    pub all_gates_passed: bool,
    pub failures: Vec<String>,
}

/// Complete aggregate report produced by evaluating a corpus manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusEvalReport {
    pub description: String,
    /// `algorithm_version` of the separation backend used for `FullMix` tracks.
    pub separator_version: String,
    pub track_count: usize,
    pub total_audio_duration_sec: f64,
    pub total_cpu_elapsed_sec: f64,
    pub realtime_factor: f64,
    pub mean_live_pitch_accuracy: Option<f64>,
    pub mean_accepted_melody_precision: Option<f64>,
    pub mean_accepted_melody_coverage: Option<f64>,
    pub mean_non_vocal_false_target_rate: Option<f64>,
    pub mean_octave_error_rate: Option<f64>,
    pub sustained_range_pass_rate_1st: Option<f64>,
    pub gates: ReleaseGateSummary,
    pub tracks: Vec<TrackEvaluationReport>,
}

impl CorpusEvalReport {
    /// Number of tracks that could not be analysed.
    #[must_use]
    pub fn failed_tracks(&self) -> usize {
        self.tracks.iter().filter(|t| t.failure.is_some()).count()
    }
}

fn mean_some(vals: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let mut sum = 0.0;
    let mut count = 0usize;
    for v in vals.flatten() {
        sum += v;
        count += 1;
    }
    (count > 0).then(|| sum / count as f64)
}

/// Loads, validates, hashes, decodes, analyzes, and scores every track in `manifest_path`.
///
/// Fails with a descriptive error if:
/// - manifest is missing or invalid JSON
/// - manifest has zero tracks, empty annotations, missing files, invalid SHA-256 format,
///   or tuning/evaluation singer overlap
/// - any file's actual SHA-256 does not match `entry.sha256`
/// - any audio file fails Symphonia decoding (e.g. a text file named `.wav`)
///
/// A track whose analysis fails (for example a separator backend error) does
/// not abort the run: it is recorded with a `failure`, left out of the
/// metrics and corpus-size counts, and fails the release gates.
pub fn evaluate_corpus_manifest(manifest_path: &Path) -> Result<CorpusEvalReport, String> {
    evaluate_corpus_manifest_with(manifest_path, &SongAnalyzer::default())
}

/// A CLI-level failure with its process exit code (bad command line, backend
/// blocked or unusable, or the corpus evaluation itself failed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalCliError {
    /// 2 for a command-line error or when the capability is blocked in this
    /// build, 1 when the model is unusable.
    pub exit_code: u8,
    pub message: String,
}

/// Command-line usage of the `eval_corpus` example.
pub const EVAL_CORPUS_USAGE: &str = "Usage: eval_corpus <manifest.json> [--check-gates] [--separator-model <separator-manifest.json>]";

/// Parsed `eval_corpus` command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalCorpusArgs {
    /// Corpus manifest to evaluate.
    pub manifest: PathBuf,
    /// Exit non-zero when a release gate fails.
    pub check_gates: bool,
    /// Separator model manifest; `None` uses the default spectral backend.
    pub separator_model: Option<PathBuf>,
}

/// Parses the `eval_corpus` arguments (program name excluded).
///
/// # Errors
///
/// Exit code 2 with the usage text for an unknown `--` flag, a missing
/// `--separator-model` value or a missing corpus manifest path, so a misspelt
/// flag never silently runs the default backend.
pub fn parse_eval_corpus_args(args: &[String]) -> Result<EvalCorpusArgs, EvalCliError> {
    let usage = |message: &str| EvalCliError {
        exit_code: 2,
        message: format!("{EVAL_CORPUS_USAGE}\nError: {message}"),
    };
    let mut check_gates = false;
    let mut separator_model: Option<PathBuf> = None;
    let mut manifest: Option<PathBuf> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--check-gates" => check_gates = true,
            "--separator-model" => {
                let value = iter
                    .next()
                    .ok_or_else(|| usage("--separator-model needs a manifest path"))?;
                separator_model = Some(PathBuf::from(value));
            }
            flag if flag.starts_with("--") => {
                return Err(usage(&format!("unknown flag {flag}")));
            }
            path if manifest.is_none() => manifest = Some(PathBuf::from(path)),
            _ => {}
        }
    }
    let manifest = manifest.ok_or_else(|| {
        usage("corpus manifest path is required; refusing to report empty success.")
    })?;
    Ok(EvalCorpusArgs {
        manifest,
        check_gates,
        separator_model,
    })
}

/// Builds the analyzer for `--separator-model <manifest.json>`. The manifest is
/// read and validated first in every build, so an unknown or invalid manifest
/// fails fast (exit 1). Without the `separator-onnx` feature a valid manifest
/// is then blocked (exit 2); there is no fallback to the spectral backend.
pub fn analyzer_for_separator_manifest(manifest_path: &Path) -> Result<SongAnalyzer, EvalCliError> {
    let manifest =
        rusty_voice_separator::load_manifest(manifest_path).map_err(|e| EvalCliError {
            exit_code: 1,
            message: e.to_string(),
        })?;
    analyzer_for_manifest(&manifest)
}

#[cfg(feature = "separator-onnx")]
fn analyzer_for_manifest(
    manifest: &rusty_voice_separator::ModelManifest,
) -> Result<SongAnalyzer, EvalCliError> {
    let separator =
        rusty_voice_separator::load_onnx_separator(manifest).map_err(|e| EvalCliError {
            exit_code: 1,
            message: e.to_string(),
        })?;
    Ok(SongAnalyzer::new(
        Box::new(separator),
        rusty_voice_analysis::SegmentationConfig::default(),
    ))
}

#[cfg(not(feature = "separator-onnx"))]
fn analyzer_for_manifest(
    _manifest: &rusty_voice_separator::ModelManifest,
) -> Result<SongAnalyzer, EvalCliError> {
    Err(EvalCliError {
        exit_code: 2,
        message: "blocked: built without the separator-onnx feature".to_string(),
    })
}

/// Evaluates the corpus with the backend named by `separator_model`, or the
/// default analyzer when `None`. The backend is set up before the corpus is
/// opened, so an unusable model fails before any track is processed.
pub fn evaluate_with_optional_separator(
    manifest_path: &Path,
    separator_model: Option<&Path>,
) -> Result<CorpusEvalReport, EvalCliError> {
    let analyzer = match separator_model {
        Some(model) => analyzer_for_separator_manifest(model)?,
        None => SongAnalyzer::default(),
    };
    evaluate_corpus_manifest_with(manifest_path, &analyzer).map_err(|message| EvalCliError {
        exit_code: 1,
        message,
    })
}

/// As [`evaluate_corpus_manifest`], with the analyzer (and so the separation
/// backend) supplied by the caller.
pub fn evaluate_corpus_manifest_with(
    manifest_path: &Path,
    analyzer: &SongAnalyzer,
) -> Result<CorpusEvalReport, String> {
    let raw = std::fs::read_to_string(manifest_path).map_err(|e| {
        format!(
            "failed to read corpus manifest '{}': {e}",
            manifest_path.display()
        )
    })?;
    let manifest: CorpusManifest =
        serde_json::from_str(&raw).map_err(|e| format!("invalid corpus manifest JSON: {e}"))?;

    let root = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    manifest.validate_assets(root)?;

    let mut track_reports = Vec::with_capacity(manifest.tracks.len());
    let mut total_audio_sec = 0.0_f64;
    let mut total_cpu_sec = 0.0_f64;

    for entry in &manifest.tracks {
        let full_path = root.join(&entry.audio_rel_path);

        // 1. Verify exact SHA-256 content hash against manifest.
        let actual_hash = compute_file_sha256(&full_path).map_err(|e| {
            format!(
                "failed to hash corpus asset '{}' for track '{}': {e}",
                full_path.display(),
                entry.id
            )
        })?;
        if !actual_hash.eq_ignore_ascii_case(&entry.sha256) {
            return Err(format!(
                "SHA-256 mismatch for track '{}' ('{}'): manifest expected {}, actual {}",
                entry.id,
                full_path.display(),
                entry.sha256,
                actual_hash
            ));
        }

        // 2. Decode real audio via Symphonia (rejects text/corrupt files disguised as audio).
        let decoded = decode_audio_file(&full_path).map_err(|e| {
            format!(
                "failed to decode audio for track '{}' ('{}'): {e}",
                entry.id,
                full_path.display()
            )
        })?;
        let audio_duration_sec = (decoded.stereo_interleaved.len() / 2) as f64
            / f64::from(decoded.sample_rate_hz.max(1));

        // 3. Run real SongAnalyzer inference and measure CPU elapsed wall time.
        let mode = match entry.category {
            CorpusCategory::IsolatedVocal => AnalysisInputMode::IsolatedVocal,
            CorpusCategory::SingleLeadMix | CorpusCategory::ChallengeHarmonyOrInstrumental => {
                AnalysisInputMode::FullMix
            }
        };
        let t0 = Instant::now();
        let never = AtomicBool::new(false);
        let analysis = analyzer.analyze_stereo_cancellable(
            &decoded.stereo_interleaved,
            decoded.sample_rate_hz,
            mode,
            &never,
            |_| {},
        );
        let cpu_elapsed_sec = t0.elapsed().as_secs_f64();
        let result = match analysis {
            Ok((result, _stems)) => result,
            Err(e) => {
                track_reports.push(TrackEvaluationReport {
                    track_id: entry.id.clone(),
                    singer_id: entry.singer_id.clone(),
                    split: entry.split,
                    category: entry.category,
                    audio_duration_sec,
                    cpu_elapsed_sec,
                    metrics: None,
                    failure: Some(format!("analysis failed: {e}")),
                });
                continue;
            }
        };

        // 4. Score predictions against ground-truth annotations using PRD Section 9 definitions.
        let metrics = evaluate_track(
            &entry.annotations,
            entry.expected_sustained_range,
            &result.contour,
            &result.notes,
            &result.range_summary,
        );

        total_audio_sec += audio_duration_sec;
        total_cpu_sec += cpu_elapsed_sec;
        track_reports.push(TrackEvaluationReport {
            track_id: entry.id.clone(),
            singer_id: entry.singer_id.clone(),
            split: entry.split,
            category: entry.category,
            audio_duration_sec,
            cpu_elapsed_sec,
            metrics: Some(metrics),
            failure: None,
        });
    }

    // Aggregate metrics across evaluation split (falling back to all tracks if no eval split tracks).
    // Failed tracks have no metrics and are left out of the aggregates and counts.
    let analysed: Vec<&TrackEvaluationReport> = track_reports
        .iter()
        .filter(|t| t.failure.is_none())
        .collect();
    let eval_tracks: Vec<&TrackEvaluationReport> = {
        let ev: Vec<_> = analysed
            .iter()
            .copied()
            .filter(|t| t.split == CorpusSplit::Evaluation)
            .collect();
        if ev.is_empty() { analysed.clone() } else { ev }
    };

    let eval_metrics: Vec<TrackEvalMetrics> = eval_tracks
        .iter()
        .filter_map(|t| t.metrics.clone())
        .collect();
    let mean_live_pitch_accuracy = mean_some(eval_metrics.iter().map(|m| m.live_pitch_accuracy));
    let mean_accepted_melody_precision =
        mean_some(eval_metrics.iter().map(|m| m.accepted_melody_precision));
    let mean_accepted_melody_coverage =
        mean_some(eval_metrics.iter().map(|m| m.accepted_melody_coverage));
    let mean_non_vocal_false_target_rate =
        mean_some(eval_metrics.iter().map(|m| m.non_vocal_false_target_rate));
    let mean_octave_error_rate = mean_some(eval_metrics.iter().map(|m| m.octave_error_rate));
    let sustained_range_pass_rate_1st = sustained_range_pass_rate(&eval_metrics, 1.0);

    // Evaluate PRD Section 9 / Plan 3 release gates honestly.
    let eval_single_lead_mix_count = analysed
        .iter()
        .filter(|t| {
            t.split == CorpusSplit::Evaluation && t.category == CorpusCategory::SingleLeadMix
        })
        .count();
    let eval_challenge_count = analysed
        .iter()
        .filter(|t| {
            t.split == CorpusSplit::Evaluation
                && t.category == CorpusCategory::ChallengeHarmonyOrInstrumental
        })
        .count();

    let mut gate_failures = Vec::new();
    let corpus_size_gate_passed = eval_single_lead_mix_count >= 30 && eval_challenge_count >= 10;
    if !corpus_size_gate_passed {
        gate_failures.push(format!(
            "corpus size gate failed: requires >=30 held-out single-lead mixes and >=10 challenge tracks (found {eval_single_lead_mix_count} mixes, {eval_challenge_count} challenge)"
        ));
    }

    let mut metrics_gate_passed = true;
    if mean_accepted_melody_precision.is_none_or(|p| p < 0.85) {
        metrics_gate_passed = false;
        gate_failures.push(format!(
            "accepted melody precision gate failed: {:?} < 0.85",
            mean_accepted_melody_precision
        ));
    }
    if mean_accepted_melody_coverage.is_none_or(|c| c < 0.75) {
        metrics_gate_passed = false;
        gate_failures.push(format!(
            "accepted melody coverage gate failed: {:?} < 0.75",
            mean_accepted_melody_coverage
        ));
    }
    if mean_non_vocal_false_target_rate.is_some_and(|r| r > 0.05) {
        metrics_gate_passed = false;
        gate_failures.push(format!(
            "non-vocal false target gate failed: {:?} > 0.05",
            mean_non_vocal_false_target_rate
        ));
    }
    if mean_octave_error_rate.is_some_and(|r| r > 0.03) {
        metrics_gate_passed = false;
        gate_failures.push(format!(
            "octave error rate gate failed: {:?} > 0.03",
            mean_octave_error_rate
        ));
    }
    if sustained_range_pass_rate_1st.is_some_and(|r| r < 0.85) {
        metrics_gate_passed = false;
        gate_failures.push(format!(
            "sustained range endpoint gate failed: {:?} < 0.85 within ±1 semitone",
            sustained_range_pass_rate_1st
        ));
    }

    let failed: Vec<&str> = track_reports
        .iter()
        .filter(|t| t.failure.is_some())
        .map(|t| t.track_id.as_str())
        .collect();
    if !failed.is_empty() {
        gate_failures.push(format!(
            "{} track(s) could not be analysed: {}",
            failed.len(),
            failed.join(", ")
        ));
    }

    let all_gates_passed = corpus_size_gate_passed && metrics_gate_passed && failed.is_empty();
    let realtime_factor = if total_audio_sec > 0.0 {
        total_cpu_sec / total_audio_sec
    } else {
        0.0
    };

    Ok(CorpusEvalReport {
        description: manifest.description,
        separator_version: analyzer.separator_version().to_string(),
        track_count: track_reports.len(),
        total_audio_duration_sec: total_audio_sec,
        total_cpu_elapsed_sec: total_cpu_sec,
        realtime_factor,
        mean_live_pitch_accuracy,
        mean_accepted_melody_precision,
        mean_accepted_melody_coverage,
        mean_non_vocal_false_target_rate,
        mean_octave_error_rate,
        sustained_range_pass_rate_1st,
        gates: ReleaseGateSummary {
            eval_single_lead_mix_count,
            eval_challenge_count,
            corpus_size_gate_passed,
            metrics_gate_passed,
            all_gates_passed,
            failures: gate_failures,
        },
        tracks: track_reports,
    })
}
