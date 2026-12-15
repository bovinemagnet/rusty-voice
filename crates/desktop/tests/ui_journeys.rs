//! Shared scenarios drive real UI handlers; generated audio never touches hardware.
use rusty_voice_desktop::ui_testing::{EguiDriver, NativeTestApp};
use rusty_voice_ui_test::{Scenario, run_scenario};

fn run(scenario: Scenario) {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = EguiDriver::new(dir.path()).unwrap();
    let report = run_scenario(&mut driver, scenario);
    assert!(report.passed, "{}", report.to_json());
}
#[test]
fn import_transport() {
    run(Scenario::ImportTransport);
}
#[test]
fn profile_restart() {
    run(Scenario::ProfileRestart);
}
#[test]
fn scored_history() {
    run(Scenario::ScoredHistory);
}
#[test]
fn recovery() {
    run(Scenario::Recovery);
}
#[test]
fn guardrails() {
    run(Scenario::Guardrails);
}
#[test]
fn timeline() {
    run(Scenario::Timeline);
}
#[test]
fn reanalysis() {
    run(Scenario::Reanalysis);
}
#[test]
fn native_mode_refuses_unmarked_directory() {
    let dir = tempfile::tempdir().unwrap();
    assert!(NativeTestApp::new(dir.path()).is_err());
    assert!(!dir.path().join("library.sqlite").exists());
}
