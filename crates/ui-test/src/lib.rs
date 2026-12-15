//! Toolkit-independent user journeys. Drivers must dispatch through rendered
//! controls, never call controller actions. Environment commands simulate only
//! external inputs; evidence is read-only, obtained from persistent storage.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Action {
    Click(String),
    ClickContaining(String),
    PointerClick(String),
    Text { field: String, value: String },
    Key(String),
    DropFixture,
    Restart,
    DenyMicrophone,
    LoseDevice,
    Sing,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Element {
    pub name: String,
    pub role: String,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub value: Option<String>,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub tracks: usize,
    pub attempts: usize,
    pub presets: usize,
    pub range: Option<(f64, f64)>,
    pub reduced_motion: bool,
    pub original_unchanged: bool,
    pub overall_score: Option<f64>,
}
pub trait UiDriver {
    fn frontend(&self) -> &str;
    fn act(&mut self, action: &Action) -> Result<(), String>;
    /// Wait for observable UI state using a finite deadline, returning a useful error.
    fn wait_visible(&mut self, text: &str) -> Result<(), String>;
    fn elements(&self) -> Vec<Element>;
    fn evidence(&self) -> Result<Evidence, String>;
}
#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
pub enum Scenario {
    ImportTransport,
    ProfileRestart,
    ScoredHistory,
    Recovery,
    Guardrails,
}
impl Scenario {
    pub const ALL: [Self; 5] = [
        Self::ImportTransport,
        Self::ProfileRestart,
        Self::ScoredHistory,
        Self::Recovery,
        Self::Guardrails,
    ];
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub frontend: String,
    pub scenario: Scenario,
    pub passed: bool,
    pub error: Option<String>,
    pub actions: Vec<Action>,
    pub elements: Vec<Element>,
    pub evidence: Option<Evidence>,
}
impl Report {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report serialization")
    }
}

pub fn run_scenario(driver: &mut dyn UiDriver, scenario: Scenario) -> Report {
    let mut actions = Vec::new();
    let result = journey(driver, scenario, &mut actions);
    Report {
        frontend: driver.frontend().into(),
        scenario,
        passed: result.is_ok(),
        error: result.err(),
        actions,
        elements: driver.elements(),
        evidence: driver.evidence().ok(),
    }
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn act(d: &mut dyn UiDriver, log: &mut Vec<Action>, a: Action) -> Result<(), String> {
    log.push(a.clone());
    d.act(&a)
}
fn click(d: &mut dyn UiDriver, log: &mut Vec<Action>, name: &str) -> Result<(), String> {
    act(d, log, Action::Click(name.into()))
}
fn open_fixture(d: &mut dyn UiDriver, log: &mut Vec<Action>) -> Result<(), String> {
    click(d, log, "Isolated Vocal")?;
    act(d, log, Action::DropFixture)?;
    d.wait_visible("Analysis Queue (0 active/pending")?;
    act(d, log, Action::ClickContaining("ui-guide —".into()))?;
    click(d, log, "▶ Start Practice")?;
    d.wait_visible("▶ Play (Space)")
}
fn journey(d: &mut dyn UiDriver, s: Scenario, log: &mut Vec<Action>) -> Result<(), String> {
    match s {
        Scenario::ProfileRestart => {
            click(d, log, "Profile & Range")?;
            for (field, value) in [("Low note", "A2"), ("High note", "C4")] {
                act(
                    d,
                    log,
                    Action::Text {
                        field: field.into(),
                        value: value.into(),
                    },
                )?;
            }
            click(d, log, "Save Comfortable Range")?;
            click(d, log, "Reduced Motion")?;
            check(
                d.evidence()?.range == Some((45.0, 60.0)),
                "range not saved by UI",
            )?;
            act(d, log, Action::Restart)?;
            check(
                d.evidence()?.reduced_motion,
                "reduced motion lost on restart",
            )?;
            check(
                d.elements()
                    .iter()
                    .any(|e| e.name == "Reduced Motion" && e.checked == Some(true)),
                "restarted UI does not show saved preference",
            )?;
        }
        Scenario::ImportTransport => {
            open_fixture(d, log)?;
            act(d, log, Action::PointerClick("▶ Play (Space)".into()))?;
            d.wait_visible("⏸ Pause (Space)")?;
            act(d, log, Action::Key("Space".into()))?;
            d.wait_visible("▶ Play (Space)")?;
            act(d, log, Action::Key("ArrowUp".into()))?;
            d.wait_visible("Key: +1 st")?;
            click(d, log, "Save Loop / Key")?;
            check(d.evidence()?.presets == 1, "UI did not save preset")?;
            check(
                d.evidence()?.original_unchanged,
                "original fixture was changed",
            )?;
        }
        Scenario::ScoredHistory => {
            open_fixture(d, log)?;
            // The synthetic harmonic guide is currently marked uncertain by the
            // production estimator. Review it through the UI, never seed targets.
            act(d, log, Action::ClickContaining("Note #1 ".into()))?;
            click(d, log, "Edit Melody (ANA-04)")?;
            click(d, log, "Approve Reliable")?;
            click(d, log, "Save Revision")?;
            click(d, log, "Edit Melody (ANA-04)")?;
            click(d, log, "2s Count-In")?;
            click(d, log, "▶ Play (Space)")?;
            act(d, log, Action::Sing)?;
            click(d, log, "⏸ Pause (Space)")?;
            d.wait_visible("Overall:")?;
            let e = d.evidence()?;
            check(
                e.attempts == 1 && e.overall_score.is_some_and(|x| x > 80.0),
                "expected one accurate persisted replay attempt",
            )?;
            click(d, log, "Reopen")?;
            d.wait_visible("Overall:")?;
            click(d, log, "Delete")?;
            check(
                d.evidence()?.attempts == 0,
                "Delete did not remove saved attempt",
            )?;
        }
        Scenario::Recovery => {
            open_fixture(d, log)?;
            act(d, log, Action::DenyMicrophone)?;
            d.wait_visible("Retry Mic")?;
            click(d, log, "Retry Mic")?;
            d.wait_visible("MIC LIVE")?;
            click(d, log, "▶ Play (Space)")?;
            act(d, log, Action::LoseDevice)?;
            d.wait_visible("Audio Route Interrupted")?;
            d.wait_visible("▶ Play (Space)")?;
        }
        Scenario::Guardrails => {
            check(
                d.act(&Action::Click("not a control".into())).is_err(),
                "missing control must fail",
            )?;
            open_fixture(d, log)?;
            check(
                d.act(&Action::Click("Reduced Vocal".into())).is_err(),
                "disabled control must fail",
            )?;
            click(d, log, "Library")?;
            act(
                d,
                log,
                Action::Text {
                    field: "Search".into(),
                    value: "ui-guide".into(),
                },
            )?;
            act(d, log, Action::Key("Space".into()))?;
            check(d.evidence()?.attempts == 0, "text input triggered scoring")?;
        }
    }
    Ok(())
}
