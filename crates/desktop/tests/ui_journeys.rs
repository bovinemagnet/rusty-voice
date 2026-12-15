//! The same scenario functions can be run against any UiDriver implementation.
use rusty_voice_desktop::ui_testing::EguiDriver;
use rusty_voice_ui_test::{Scenario, run_scenario};

#[test]
fn egui_shared_ui_journeys() {
    for scenario in Scenario::ALL {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = EguiDriver::new(dir.path()).unwrap();
        let report = run_scenario(&mut driver, scenario);
        assert!(report.passed, "{}", report.to_json());
    }
}
