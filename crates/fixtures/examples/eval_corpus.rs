//! Offline corpus evaluation CLI runner for PRD Section 9 analysis gates (Plan 3).
//!
//! Usage:
//!   cargo run --release -p rusty-voice-fixtures --example eval_corpus -- <manifest.json> [--check-gates] [--separator-model <separator-manifest.json>]
//!
//! Verifies SHA-256 hashes, decodes every audio asset via Symphonia, runs
//! `SongAnalyzer` separation and melody tracking, reports PRD Section 9 metrics
//! as JSON, and exits non-zero on missing/corrupt assets, on any track whose
//! analysis failed (exit 1, after the report), or on failed release gates
//! when `--check-gates` is passed. `--separator-model` swaps in the local ONNX
//! separation backend (needs the `separator-onnx` feature, otherwise exits 2
//! as blocked) so the gates can be compared across backends.

use std::process::ExitCode;

use rusty_voice_fixtures::corpus_eval::{evaluate_with_optional_separator, parse_eval_corpus_args};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_eval_corpus_args(&args) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{}", e.message);
            return ExitCode::from(e.exit_code);
        }
    };

    let report =
        match evaluate_with_optional_separator(&args.manifest, args.separator_model.as_deref()) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("Error: {}", e.message);
                return ExitCode::from(e.exit_code);
            }
        };

    match serde_json::to_string_pretty(&report) {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("Error serializing evaluation report: {e}");
            return ExitCode::from(1);
        }
    }

    if report.failed_tracks() > 0 {
        eprintln!(
            "Error: {} track(s) could not be analysed",
            report.failed_tracks()
        );
        return ExitCode::from(1);
    }

    if args.check_gates && !report.gates.all_gates_passed {
        eprintln!(
            "Release gates FAILED:\n - {}",
            report.gates.failures.join("\n - ")
        );
        return ExitCode::from(3);
    }

    ExitCode::SUCCESS
}
