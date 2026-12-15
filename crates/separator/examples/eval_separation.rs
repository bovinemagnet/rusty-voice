//! Evaluates a separation backend against an aligned-vocal corpus.
//!
//! Usage: `eval_separation <corpus.json> [--model <manifest.json>]`; prints a
//! JSON report (per-track and evaluation-split aggregate chunked median SDR,
//! wall time, real-time factor, backend version, runtime OS/CPU).
//! Exit codes: 0 success, 1 failure or any failed track, 2 usage error,
//! empty corpus or blocked.

use std::process::ExitCode;

use rusty_voice_separator::corpus::{exit_code, run_cli};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let report = match run_cli(&args) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(exit_code(&error));
        }
    };
    match serde_json::to_string_pretty(&report) {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("error: cannot serialise report: {e}");
            return ExitCode::FAILURE;
        }
    }
    if report.failed_tracks() > 0 {
        eprintln!(
            "error: {} track(s) could not be scored",
            report.failed_tracks()
        );
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
