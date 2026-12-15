//! Run shared UI scenarios and preserve machine-readable diagnostics.
use rusty_voice_desktop::ui_testing::EguiDriver;
use rusty_voice_ui_test::{Report, Scenario, compare_reports, run_scenario};
use std::{path::PathBuf, process::ExitCode};
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() == 3 && args[0] == "compare" {
        let load = |path: &str| -> Result<Vec<Report>, String> {
            serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())
        };
        return match load(&args[1])
            .and_then(|a| load(&args[2]).and_then(|b| compare_reports(&a, &b)))
        {
            Ok(()) => {
                println!("PASS: all shared scenario outcomes match");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("FAIL: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.len() != 3 || args[0] != "egui" || args[1] != "--output" {
        eprintln!(
            "Usage: ui_compare egui --output <artifact-directory>\n       ui_compare compare <baseline-suite.json> <candidate-suite.json>\nGPUI driver is not yet available; unavailable frontends never count as passing."
        );
        return ExitCode::from(2);
    }
    let output = PathBuf::from(&args[2]);
    std::fs::create_dir_all(&output).expect("create artifact directory");
    let mut passed = true;
    let mut reports = Vec::new();
    for scenario in Scenario::ALL {
        let root = tempfile::tempdir().expect("isolated data directory");
        let mut driver = EguiDriver::new(root.path()).expect("initialize egui driver");
        let report = run_scenario(&mut driver, scenario);
        std::fs::write(
            output.join(format!("egui-{scenario:?}.json")),
            report.to_json(),
        )
        .expect("write report");
        println!(
            "egui {scenario:?}: {}",
            if report.passed { "PASS" } else { "FAIL" }
        );
        passed &= report.passed;
        reports.push(report);
    }
    std::fs::write(
        output.join("suite.json"),
        serde_json::to_string_pretty(&reports).expect("serialize suite"),
    )
    .expect("write suite");
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
