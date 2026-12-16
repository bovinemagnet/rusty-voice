//! Run shared UI scenarios and preserve machine-readable diagnostics for both
//! `egui` and `gpui` frontends, and compare their business outcomes.
use rusty_voice_desktop::ui_testing::EguiDriver;
#[cfg(feature = "gpui")]
use rusty_voice_desktop::ui_testing::GpuiDriver;
use rusty_voice_ui_test::{Report, Scenario, UiDriver, compare_reports, run_scenario};
use std::{path::PathBuf, process::ExitCode};

fn run_suite(
    frontend: &str,
    output: &std::path::Path,
    make_driver: impl Fn(&std::path::Path) -> Result<Box<dyn UiDriver>, String>,
) -> ExitCode {
    std::fs::create_dir_all(output).expect("create artifact directory");
    let mut passed = true;
    let mut reports = Vec::new();
    for scenario in Scenario::ALL {
        let root = tempfile::tempdir().expect("isolated data directory");
        let mut driver = make_driver(root.path()).expect("initialize UI driver");
        let report = run_scenario(driver.as_mut(), scenario);
        std::fs::write(
            output.join(format!("{frontend}-{scenario:?}.json")),
            report.to_json(),
        )
        .expect("write report");
        println!(
            "{frontend} {scenario:?}: {}",
            if report.passed { "PASS" } else { "FAIL" }
        );
        if let Some(err) = &report.error {
            eprintln!("  error: {err}");
        }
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

    if args.len() == 3 && args[1] == "--output" {
        let output = PathBuf::from(&args[2]);
        return match args[0].as_str() {
            "egui" => run_suite("egui", &output, |root| Ok(Box::new(EguiDriver::new(root)?))),
            "gpui" => {
                #[cfg(feature = "gpui")]
                {
                    run_suite("gpui", &output, |root| Ok(Box::new(GpuiDriver::new(root)?)))
                }
                #[cfg(not(feature = "gpui"))]
                {
                    eprintln!(
                        "GPUI driver is not enabled in this build. Rebuild with --features \"gpui,ui-test\"."
                    );
                    ExitCode::from(2)
                }
            }
            other => {
                eprintln!(
                    "Unknown frontend {other:?}.\nUsage: ui_compare <egui|gpui> --output <artifact-directory>\n       ui_compare compare <baseline-suite.json> <candidate-suite.json>"
                );
                ExitCode::from(2)
            }
        };
    }

    eprintln!(
        "Usage: ui_compare <egui|gpui> --output <artifact-directory>\n       ui_compare compare <baseline-suite.json> <candidate-suite.json>"
    );
    ExitCode::from(2)
}
