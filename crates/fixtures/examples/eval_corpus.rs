//! Offline corpus evaluation CLI runner for PRD Section 9 analysis gates (Plan 3).
//!
//! Usage:
//!   cargo run --release -p rusty-voice-fixtures --example eval_corpus -- <manifest.json> [--check-gates]
//!
//! Verifies SHA-256 hashes, decodes every audio asset via Symphonia, runs
//! `SongAnalyzer` separation and melody tracking, reports PRD Section 9 metrics
//! as JSON, and exits non-zero on missing/corrupt assets or failed release gates
//! when `--check-gates` is passed.

use std::path::PathBuf;
use std::process::ExitCode;

use rusty_voice_fixtures::corpus_eval::evaluate_corpus_manifest;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let check_gates = args.iter().any(|a| a == "--check-gates");
    let Some(manifest_arg) = args.iter().find(|a| !a.starts_with("--")) else {
        eprintln!(
            "Usage: eval_corpus <manifest.json> [--check-gates]\nError: corpus manifest path is required; refusing to report empty success."
        );
        return ExitCode::from(2);
    };

    let report = match evaluate_corpus_manifest(&PathBuf::from(manifest_arg)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Error: {e}");
            return ExitCode::from(1);
        }
    };

    match serde_json::to_string_pretty(&report) {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("Error serializing evaluation report: {e}");
            return ExitCode::from(1);
        }
    }

    if check_gates && !report.gates.all_gates_passed {
        eprintln!(
            "Release gates FAILED:\n - {}",
            report.gates.failures.join("\n - ")
        );
        return ExitCode::from(3);
    }

    ExitCode::SUCCESS
}
