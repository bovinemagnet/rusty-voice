//! Native desktop entry point for Rusty Voice.

use std::path::PathBuf;
use std::process::ExitCode;

use eframe::egui;
use rusty_voice_desktop::RustyVoiceApp;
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
    if let Some(pos) = args.iter().position(|a| a == "--smoke-check-offline") {
        let data_dir = args
            .get(pos + 1)
            .filter(|a| !a.starts_with("--"))
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("rusty-voice-smoke-check"));
        return match run_offline_smoke_check(data_dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Smoke check failed: {e}");
                ExitCode::from(1)
            }
        };
    }

    #[cfg(feature = "ui-test")]
    if args.first().is_some_and(|s| s == "--ui-test-data-dir") {
        if args.len() != 2 {
            eprintln!("Usage: rusty-voice --ui-test-data-dir <isolated-directory>");
            return ExitCode::from(2);
        }
        let app = match rusty_voice_desktop::ui_testing::NativeTestApp::new(std::path::Path::new(
            &args[1],
        )) {
            Ok(app) => app,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(2);
            }
        };
        return match eframe::run_native(
            "Rusty Voice UI Test",
            eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default().with_inner_size([1360.0, 860.0]),
                ..Default::default()
            },
            Box::new(move |_| Ok(Box::new(app))),
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Native UI test launch failed: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if !args.is_empty() {
        eprintln!("Unknown arguments (native UI testing requires the ui-test build feature)");
        return ExitCode::from(2);
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Rusty Voice")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([960.0, 640.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    match eframe::run_native(
        "Rusty Voice",
        options,
        Box::new(|cc| Ok(Box::new(RustyVoiceApp::new(cc)))),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Rusty Voice exited with error: {e}");
            ExitCode::from(1)
        }
    }
}
