//! Command-line argument parsing and frontend dispatch (`--egui` / `--gpui`).

use std::path::PathBuf;

/// Desktop GUI toolkit selected on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frontend {
    Egui,
    Gpui,
}

impl Frontend {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Egui => "egui",
            Self::Gpui => "gpui",
        }
    }
}

/// Parsed command-line launch mode for the `rusty-voice` desktop executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchMode {
    Help,
    SmokeCheckOffline {
        data_dir: PathBuf,
    },
    UiTestNative {
        frontend: Frontend,
        data_dir: PathBuf,
    },
    Native {
        frontend: Frontend,
    },
}

pub const USAGE: &str = "\
Usage: rusty-voice [--egui | --gpui]
       rusty-voice --smoke-check-offline [DATA_DIR]
       rusty-voice [--egui | --gpui] --ui-test-data-dir <ISOLATED_DIR>  (requires ui-test feature)

Options:
  --egui                        Launch with the egui/eframe frontend (default)
  --gpui                        Launch with the GPUI frontend (requires --features gpui)
  --smoke-check-offline [DIR]   Initialize SQLite schema and cache headlessly, then exit
  --ui-test-data-dir <DIR>      Launch isolated native test shell (requires --features ui-test)
  -h, --help                    Print this help message";

/// Parses command-line arguments (excluding `argv[0]`).
///
/// `--gpui` is refused here if the build has no GPUI frontend, so that this can be tested
/// without starting the app (Plan 52).
pub fn parse_cli_args(
    args: &[String],
    ui_test_enabled: bool,
    gpui_enabled: bool,
) -> Result<LaunchMode, String> {
    let mut frontend: Option<Frontend> = None;
    let mut smoke_check: Option<PathBuf> = None;
    let mut ui_test_dir: Option<PathBuf> = None;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "-h" | "--help" => return Ok(LaunchMode::Help),
            "--egui" => {
                if frontend == Some(Frontend::Gpui) {
                    return Err("Cannot specify both --egui and --gpui.".into());
                }
                frontend = Some(Frontend::Egui);
                idx += 1;
            }
            "--gpui" => {
                if frontend == Some(Frontend::Egui) {
                    return Err("Cannot specify both --egui and --gpui.".into());
                }
                frontend = Some(Frontend::Gpui);
                idx += 1;
            }
            "--smoke-check-offline" => {
                let dir = args
                    .get(idx + 1)
                    .filter(|a| !a.starts_with('-'))
                    .map(|s| {
                        idx += 1;
                        PathBuf::from(s)
                    })
                    .unwrap_or_else(|| std::env::temp_dir().join("rusty-voice-smoke-check"));
                smoke_check = Some(dir);
                idx += 1;
            }
            "--ui-test-data-dir" => {
                if !ui_test_enabled {
                    return Err(
                        "Unknown arguments (native UI testing requires the ui-test build feature)"
                            .into(),
                    );
                }
                let Some(dir) = args.get(idx + 1).filter(|a| !a.starts_with('-')) else {
                    return Err(
                        "Usage: rusty-voice [--egui | --gpui] --ui-test-data-dir <isolated-directory>"
                            .into(),
                    );
                };
                ui_test_dir = Some(PathBuf::from(dir));
                idx += 2;
            }
            other => {
                return Err(format!("Unknown argument: {other}\n\n{USAGE}"));
            }
        }
    }

    if frontend == Some(Frontend::Gpui) && !gpui_enabled {
        return Err(
            "GPUI frontend is not enabled in this build. Rebuild with: cargo run -p rusty-voice-desktop --features gpui -- --gpui\n\
             For --ui-test-data-dir, rebuild with --features \"gpui,ui-test\"."
                .into(),
        );
    }

    if let Some(data_dir) = smoke_check {
        if ui_test_dir.is_some() {
            return Err("Cannot combine --smoke-check-offline with --ui-test-data-dir.".into());
        }
        return Ok(LaunchMode::SmokeCheckOffline { data_dir });
    }

    let chosen = frontend.unwrap_or(Frontend::Egui);
    if let Some(data_dir) = ui_test_dir {
        return Ok(LaunchMode::UiTestNative {
            frontend: chosen,
            data_dir,
        });
    }

    Ok(LaunchMode::Native { frontend: chosen })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn defaults_to_egui_and_supports_explicit_egui_and_gpui_flags() {
        assert_eq!(
            parse_cli_args(&[], false, true),
            Ok(LaunchMode::Native {
                frontend: Frontend::Egui
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--egui"]), false, true),
            Ok(LaunchMode::Native {
                frontend: Frontend::Egui
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--gpui"]), false, true),
            Ok(LaunchMode::Native {
                frontend: Frontend::Gpui
            })
        );
    }

    #[test]
    fn rejects_conflicting_frontend_flags_and_unknown_args() {
        assert!(parse_cli_args(&s(&["--egui", "--gpui"]), false, true).is_err());
        assert!(parse_cli_args(&s(&["--gpui", "--egui"]), false, true).is_err());
        assert!(parse_cli_args(&s(&["--bogus"]), false, true).is_err());
    }

    #[test]
    fn supports_smoke_check_and_ui_test_flags_with_frontend_selection() {
        assert_eq!(
            parse_cli_args(&s(&["--smoke-check-offline", "/tmp/rv"]), false, true),
            Ok(LaunchMode::SmokeCheckOffline {
                data_dir: PathBuf::from("/tmp/rv"),
            })
        );
        assert!(parse_cli_args(&s(&["--ui-test-data-dir", "/tmp/ui"]), false, true).is_err());
        assert_eq!(
            parse_cli_args(&s(&["--gpui", "--ui-test-data-dir", "/tmp/ui"]), true, true),
            Ok(LaunchMode::UiTestNative {
                frontend: Frontend::Gpui,
                data_dir: PathBuf::from("/tmp/ui"),
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["--ui-test-data-dir", "/tmp/ui", "--egui"]), true, true),
            Ok(LaunchMode::UiTestNative {
                frontend: Frontend::Egui,
                data_dir: PathBuf::from("/tmp/ui"),
            })
        );
    }

    #[test]
    fn refuses_gpui_in_a_build_without_it() {
        for args in [
            &["--gpui"][..],
            &["--gpui", "--ui-test-data-dir", "/tmp/ui"],
            &["--smoke-check-offline", "/tmp/rv", "--gpui"],
        ] {
            let refused = parse_cli_args(&s(args), true, false).unwrap_err();
            assert!(refused.contains("not enabled in this build"), "{refused}");
        }
        assert_eq!(
            parse_cli_args(&s(&["--gpui", "--help"]), false, false),
            Ok(LaunchMode::Help)
        );
        assert_eq!(
            parse_cli_args(&[], false, false),
            Ok(LaunchMode::Native {
                frontend: Frontend::Egui
            })
        );
    }
}
