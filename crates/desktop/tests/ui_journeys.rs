//! Shared scenarios drive real UI handlers; generated audio never touches hardware.
use rusty_voice_desktop::ui_testing::{EguiDriver, NativeTestApp};
use rusty_voice_ui_test::{Scenario, run_scenario};

fn run_egui(scenario: Scenario) {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = EguiDriver::new(dir.path()).unwrap();
    let report = run_scenario(&mut driver, scenario);
    assert!(report.passed, "{}", report.to_json());
}

#[test]
fn import_transport() {
    run_egui(Scenario::ImportTransport);
}
#[test]
fn profile_restart() {
    run_egui(Scenario::ProfileRestart);
}
#[test]
fn scored_history() {
    run_egui(Scenario::ScoredHistory);
}
#[test]
fn recovery() {
    run_egui(Scenario::Recovery);
}
#[test]
fn guardrails() {
    run_egui(Scenario::Guardrails);
}
#[test]
fn timeline() {
    run_egui(Scenario::Timeline);
}
#[test]
fn reanalysis() {
    run_egui(Scenario::Reanalysis);
}
#[test]
fn progress_trend() {
    run_egui(Scenario::ProgressTrend);
}
#[test]
fn warmup() {
    run_egui(Scenario::Warmup);
}
#[test]
fn midi_melody() {
    run_egui(Scenario::MidiMelody);
}
#[test]
fn take_recording() {
    run_egui(Scenario::TakeRecording);
}
#[test]
fn native_mode_refuses_unmarked_directory() {
    let dir = tempfile::tempdir().unwrap();
    assert!(NativeTestApp::new(dir.path()).is_err());
    assert!(!dir.path().join("library.sqlite").exists());
}

#[cfg(feature = "gpui")]
mod gpui_journeys {
    use rusty_voice_desktop::gpui_app::run_gpui_native_test;
    use rusty_voice_desktop::ui_testing::{EguiDriver, GpuiDriver};
    use rusty_voice_ui_test::{Scenario, compare_reports, run_scenario};

    fn run_gpui(scenario: Scenario) {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = GpuiDriver::new(dir.path()).unwrap();
        let report = run_scenario(&mut driver, scenario);
        assert!(report.passed, "{}", report.to_json());
    }

    #[test]
    fn gpui_import_transport() {
        run_gpui(Scenario::ImportTransport);
    }
    #[test]
    fn gpui_profile_restart() {
        run_gpui(Scenario::ProfileRestart);
    }
    #[test]
    fn gpui_scored_history() {
        run_gpui(Scenario::ScoredHistory);
    }
    #[test]
    fn gpui_recovery() {
        run_gpui(Scenario::Recovery);
    }
    #[test]
    fn gpui_guardrails() {
        run_gpui(Scenario::Guardrails);
    }
    #[test]
    fn gpui_timeline() {
        run_gpui(Scenario::Timeline);
    }
    #[test]
    fn gpui_reanalysis() {
        run_gpui(Scenario::Reanalysis);
    }
    #[test]
    fn gpui_progress_trend() {
        run_gpui(Scenario::ProgressTrend);
    }
    #[test]
    fn gpui_warmup() {
        run_gpui(Scenario::Warmup);
    }
    #[test]
    fn gpui_midi_melody() {
        run_gpui(Scenario::MidiMelody);
    }
    #[test]
    fn gpui_take_recording() {
        run_gpui(Scenario::TakeRecording);
    }
    #[test]
    fn gpui_native_mode_refuses_unmarked_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(run_gpui_native_test(dir.path()).is_err());
        assert!(!dir.path().join("library.sqlite").exists());
    }
    #[test]
    fn egui_and_gpui_outcomes_match_across_all_shared_scenarios() {
        let mut egui_reports = Vec::new();
        let mut gpui_reports = Vec::new();
        for scenario in Scenario::ALL {
            let egui_dir = tempfile::tempdir().unwrap();
            let mut egui_driver = EguiDriver::new(egui_dir.path()).unwrap();
            egui_reports.push(run_scenario(&mut egui_driver, scenario));

            let gpui_dir = tempfile::tempdir().unwrap();
            let mut gpui_driver = GpuiDriver::new(gpui_dir.path()).unwrap();
            gpui_reports.push(run_scenario(&mut gpui_driver, scenario));
        }
        compare_reports(&egui_reports, &gpui_reports)
            .expect("egui and gpui shared journey outcomes should match");
    }
}
