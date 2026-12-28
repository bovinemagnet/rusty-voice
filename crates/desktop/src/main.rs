//! Native desktop entry point for Rusty Voice.

use std::path::PathBuf;
use std::process::ExitCode;

use eframe::egui;
use rusty_voice_desktop::RustyVoiceApp;
use rusty_voice_desktop::cli::{Frontend, LaunchMode, USAGE, parse_cli_args};
use rusty_voice_library::{CURRENT_SCHEMA_VERSION, LibraryDb, StemCache};
use rusty_voice_scoring::SingerProfile;

fn run_offline_smoke_check(data_dir: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| format!("failed to create data dir '{}': {e}", data_dir.display()))?;
    let db_path = data_dir.join("library.sqlite");
    let cache_dir = data_dir.join("disposable_stem_cache");

    let db = LibraryDb::open(&db_path).map_err(|e| {
        format!(
            "failed to initialize SQLite at '{}': {e}",
            db_path.display()
        )
    })?;
    let ver = db
        .schema_version()
        .map_err(|e| format!("failed to query schema version: {e}"))?;
    if ver != CURRENT_SCHEMA_VERSION {
        return Err(format!(
            "unexpected schema version {ver} (expected {CURRENT_SCHEMA_VERSION})"
        ));
    }

    let mut profiles = db
        .list_profiles()
        .map_err(|e| format!("failed to list profiles: {e}"))?;
    if profiles.is_empty() {
        let p = SingerProfile::new("smoke-default-profile", "Default Singer");
        db.upsert_profile(&p)
            .map_err(|e| format!("failed to persist default profile: {e}"))?;
        profiles.push(p);
    }

    let _cache = StemCache::open(cache_dir, 64 * 1024 * 1024)
        .map_err(|e| format!("failed to initialize stem cache: {e}"))?;

    println!(
        "rusty-voice offline smoke check OK (schema v{}, profiles={}, db='{}')",
        ver,
        profiles.len(),
        db_path.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = match parse_cli_args(&args, cfg!(feature = "ui-test")) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };

    match mode {
        LaunchMode::Help => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        LaunchMode::SmokeCheckOffline { data_dir } => match run_offline_smoke_check(data_dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Smoke check failed: {e}");
                ExitCode::from(1)
            }
        },
        LaunchMode::UiTestNative { frontend, data_dir } => match frontend {
            Frontend::Egui => {
                #[cfg(feature = "ui-test")]
                {
                    let app = match rusty_voice_desktop::ui_testing::NativeTestApp::new(&data_dir) {
                        Ok(app) => app,
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    };
                    match eframe::run_native(
                        "Rusty Voice UI Test (egui)",
                        eframe::NativeOptions {
                            viewport: egui::ViewportBuilder::default()
                                .with_title("Rusty Voice UI Test (egui)")
                                .with_inner_size([1360.0, 860.0]),
                            ..Default::default()
                        },
                        Box::new(move |_| {
                            #[cfg(target_os = "macos")]
                            rusty_voice_desktop::macos_quit::install();
                            Ok(Box::new(app))
                        }),
                    ) {
                        Ok(()) => ExitCode::SUCCESS,
                        Err(e) => {
                            eprintln!("Native UI test launch failed: {e}");
                            ExitCode::FAILURE
                        }
                    }
                }
                #[cfg(not(feature = "ui-test"))]
                {
                    let _ = data_dir;
                    eprintln!("Native UI testing requires the ui-test build feature");
                    ExitCode::from(2)
                }
            }
            Frontend::Gpui => {
                #[cfg(all(feature = "gpui", feature = "ui-test"))]
                {
                    match rusty_voice_desktop::gpui_app::run_gpui_native_test(&data_dir) {
                        Ok(()) => ExitCode::SUCCESS,
                        Err(e) => {
                            eprintln!("{e}");
                            ExitCode::from(2)
                        }
                    }
                }
                #[cfg(not(all(feature = "gpui", feature = "ui-test")))]
                {
                    let _ = data_dir;
                    eprintln!(
                        "GPUI native UI testing requires both the gpui and ui-test build features (rebuild with --features \"gpui,ui-test\")."
                    );
                    ExitCode::from(2)
                }
            }
        },
        LaunchMode::Native { frontend } => match frontend {
            Frontend::Egui => {
                let options = eframe::NativeOptions {
                    viewport: egui::ViewportBuilder::default()
                        .with_title("Rusty Voice (egui)")
                        .with_inner_size([1360.0, 860.0])
                        .with_min_inner_size([960.0, 640.0])
                        .with_drag_and_drop(true),
                    ..Default::default()
                };

                match eframe::run_native(
                    "Rusty Voice (egui)",
                    options,
                    Box::new(|cc| {
                        #[cfg(target_os = "macos")]
                        rusty_voice_desktop::macos_quit::install();
                        Ok(Box::new(RustyVoiceApp::new(cc)))
                    }),
                ) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("Rusty Voice exited with error: {e}");
                        ExitCode::from(1)
                    }
                }
            }
            Frontend::Gpui => {
                #[cfg(feature = "gpui")]
                {
                    match rusty_voice_desktop::gpui_app::run_gpui_native() {
                        Ok(()) => ExitCode::SUCCESS,
                        Err(e) => {
                            eprintln!("Rusty Voice (GPUI) exited with error: {e}");
                            ExitCode::from(1)
                        }
                    }
                }
                #[cfg(not(feature = "gpui"))]
                {
                    eprintln!(
                        "GPUI frontend is not enabled in this build. Rebuild with: cargo run -p rusty-voice-desktop --features gpui -- --gpui"
                    );
                    ExitCode::from(2)
                }
            }
        },
    }
}
