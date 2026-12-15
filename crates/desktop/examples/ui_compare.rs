//! Run shared UI scenarios and preserve machine-readable diagnostics.
use rusty_voice_desktop::ui_testing::EguiDriver;
use rusty_voice_ui_test::{Scenario, run_scenario};
use std::{path::PathBuf, process::ExitCode};
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 3 || args[0] != "egui" || args[1] != "--output" {
        eprintln!(
            "Usage: ui_compare egui --output <artifact-directory>\nGPUI driver is not yet available; unavailable frontends never count as passing."
        );
        return ExitCode::from(2);
    }
    let output = PathBuf::from(&args[2]);
    std::fs::create_dir_all(&output).expect("create artifact directory");
    let mut passed = true;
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
    }
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
