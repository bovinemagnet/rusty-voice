//! Toolkit-independent user journeys. Drivers must dispatch through rendered
//! controls, never call controller actions. Environment commands simulate only
//! external inputs; evidence is read-only, obtained from persistent storage.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Action {
    Click(String),
    ClickContaining(String),
    PointerClick(String),
    DragOverview {
        from: f32,
        to: f32,
    },
    Text {
        field: String,
        value: String,
    },
    Key(String),
    DropFixture,
    Restart,
    DenyMicrophone,
    LoseDevice,
    Sing,
    /// Sing a held note by name (for example `A2`) into the microphone, without playback.
    SingNote(String),
    /// Click a button that opens a file dialogue, then answer the dialogue with
    /// `file` in the test directory. Fails when no dialogue opens.
    ChooseFile {
        button: String,
        file: String,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Element {
    pub name: String,
    pub role: String,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub value: Option<String>,
}
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub tracks: usize,
    pub attempts: usize,
    pub presets: usize,
    pub range: Option<(f64, f64)>,
    pub reduced_motion: bool,
    pub original_unchanged: bool,
    pub overall_score: Option<f64>,
    pub playing: bool,
    pub monitoring: bool,
    pub saved_loop: Option<(f64, f64)>,
    pub approved_notes: usize,
    pub pending_reviews: usize,
    /// Recordings of passes kept on disk (Plan 14).
    #[serde(default)]
    pub takes: usize,
}
pub trait UiDriver {
    fn frontend(&self) -> &str;
    fn act(&mut self, action: &Action) -> Result<(), String>;
    /// Wait for observable UI state using a finite deadline, returning a useful error.
    fn wait_visible(&mut self, text: &str) -> Result<(), String>;
    fn elements(&self) -> Vec<Element>;
    fn evidence(&self) -> Result<Evidence, String>;
}
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scenario {
    ImportTransport,
    ProfileRestart,
    ScoredHistory,
    Recovery,
    Guardrails,
    Timeline,
    Reanalysis,
    ProgressTrend,
    Warmup,
    MidiMelody,
    TakeRecording,
}
impl Scenario {
    pub const ALL: [Self; 11] = [
        Self::ImportTransport,
        Self::ProfileRestart,
        Self::ScoredHistory,
        Self::Recovery,
        Self::Guardrails,
        Self::Timeline,
        Self::Reanalysis,
        Self::ProgressTrend,
        Self::Warmup,
        Self::MidiMelody,
        Self::TakeRecording,
    ];
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub frontend: String,
    pub platform: String,
    pub duration_ms: u128,
    pub scenario: Scenario,
    pub passed: bool,
    pub error: Option<String>,
    pub actions: Vec<Action>,
    pub elements: Vec<Element>,
    pub evidence: Option<Evidence>,
    pub checkpoints: Vec<(String, Evidence)>,
}
impl Report {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report serialization")
    }
}

pub fn run_scenario(driver: &mut dyn UiDriver, scenario: Scenario) -> Report {
    let started = std::time::Instant::now();
    let mut actions = Vec::new();
    let mut checkpoints = Vec::new();
    let result = journey(driver, scenario, &mut actions, &mut checkpoints);
    Report {
        schema_version: 1,
        platform: std::env::consts::OS.into(),
        duration_ms: started.elapsed().as_millis(),
        frontend: driver.frontend().into(),
        scenario,
        passed: result.is_ok(),
        error: result.err(),
        actions,
        elements: driver.elements(),
        evidence: driver.evidence().ok(),
        checkpoints,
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
fn choose_file(
    d: &mut dyn UiDriver,
    log: &mut Vec<Action>,
    button: &str,
    file: &str,
) -> Result<(), String> {
    act(
        d,
        log,
        Action::ChooseFile {
            button: button.into(),
            file: file.into(),
        },
    )
}
/// One scored pass from Play to Pause.
fn sing_pass(d: &mut dyn UiDriver, log: &mut Vec<Action>) -> Result<(), String> {
    click(d, log, "▶ Play (Space)")?;
    act(d, log, Action::Sing)?;
    click(d, log, "⏸ Pause (Space)")?;
    d.wait_visible("Overall:")
}
/// Checks how many attempts and recordings are stored.
fn expect_kept(d: &dyn UiDriver, attempts: usize, takes: usize, claim: &str) -> Result<(), String> {
    let e = d.evidence()?;
    check(
        (e.attempts, e.takes) == (attempts, takes),
        &format!(
            "{claim}: found {} attempts and {} takes",
            e.attempts, e.takes
        ),
    )
}
fn open_fixture(d: &mut dyn UiDriver, log: &mut Vec<Action>) -> Result<(), String> {
    click(d, log, "Isolated Vocal")?;
    act(d, log, Action::DropFixture)?;
    d.wait_visible("Analysis Queue (0 active/pending")?;
    act(d, log, Action::ClickContaining("ui-guide —".into()))?;
    click(d, log, "▶ Start Practice")?;
    d.wait_visible("▶ Play (Space)")
}
fn journey(
    d: &mut dyn UiDriver,
    s: Scenario,
    log: &mut Vec<Action>,
    checkpoints: &mut Vec<(String, Evidence)>,
) -> Result<(), String> {
    match s {
        Scenario::Warmup => {
            // Warm-ups come from the saved comfortable range (Plan 12).
            click(d, log, "Profile & Range")?;
            d.wait_visible("Save a comfortable range to generate a warm-up.")?;
            check(
                d.elements()
                    .iter()
                    .any(|e| e.name == "Start Warm-up" && !e.enabled),
                "warm-up must be unavailable without a range",
            )?;
            for (field, value) in [("Low note", "A2"), ("High note", "E3")] {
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
            check(
                d.evidence()?.range == Some((45.0, 52.0)),
                "range not saved by UI",
            )?;
            click(d, log, "Start Warm-up")?;
            d.wait_visible("Warm-up: sing A2 (repetition 1 of 1, note 1 of 9)")?;
            act(d, log, Action::SingNote("A2".into()))?;
            d.wait_visible("Warm-up: sing B2 (repetition 1 of 1, note 2 of 9)")?;
            click(d, log, "Skip Warm-up Note")?;
            d.wait_visible("Warm-up: sing C#3 (repetition 1 of 1, note 3 of 9)")?;
            click(d, log, "Stop Warm-up")?;
            d.wait_visible("Warm-up: 1 of 9 notes matched, 1 skipped")?;
            check(
                d.evidence()?.range == Some((45.0, 52.0)),
                "warm-up changed the comfortable range",
            )?;
        }
        Scenario::MidiMelody => {
            // Replace the extracted melody from a file with two parts, line it up,
            // save it, export it and read the export back (Plan 13).
            open_fixture(d, log)?;
            click(d, log, "Edit Melody (ANA-04)")?;
            choose_file(d, log, "Import MIDI…", "ui-melody.mid")?;
            click(d, log, "Use part 1: Melody (3 notes, C4–E4)")?;
            d.wait_visible("Imported 3 notes from \"Melody\"")?;
            d.wait_visible("C4 @ 00:01")?;
            click(d, log, "Start Melody at Playhead")?;
            d.wait_visible("C4 @ 00:00")?;
            click(d, log, "Undo")?;
            d.wait_visible("C4 @ 00:01")?;
            check(
                d.evidence()?.approved_notes == 0,
                "import was stored before it was saved",
            )?;
            click(d, log, "Save Revision")?;
            check(
                d.evidence()?.approved_notes == 3,
                "imported melody was not saved",
            )?;
            choose_file(d, log, "Export MIDI…", "ui-export.mid")?;
            d.wait_visible("Exported 3 notes to ui-export.mid")?;
            choose_file(d, log, "Import MIDI…", "ui-export.mid")?;
            d.wait_visible("Imported 3 notes from \"ui-guide\"")?;
            d.wait_visible("C4 @ 00:01")?;
            check(
                d.evidence()?.original_unchanged,
                "original fixture was changed",
            )?;
        }
        Scenario::TakeRecording => {
            // Keep, play and delete recordings of scored passes (Plan 14). A take is
            // offered once its file is written, so each step waits for that first.
            open_fixture(d, log)?;
            act(d, log, Action::ClickContaining("Note #1 ".into()))?;
            click(d, log, "Edit Melody (ANA-04)")?;
            click(d, log, "Approve Reliable")?;
            click(d, log, "Save Revision")?;
            click(d, log, "Edit Melody (ANA-04)")?;
            click(d, log, "Audio & Privacy")?;
            click(d, log, "Record Takes")?;
            click(d, log, "Practice")?;
            d.wait_visible("Recording takes")?;

            sing_pass(d, log)?;
            d.wait_visible("Play Take 1")?;
            expect_kept(d, 1, 1, "a saved pass keeps its recording")?;
            click(d, log, "Play Take 1")?;
            d.wait_visible("Stop Take")?;
            click(d, log, "Stop Take")?;
            click(d, log, "Delete")?;
            d.wait_visible("This deletes its score and its recorded take.")?;
            expect_kept(d, 1, 1, "Delete asks first")?;
            click(d, log, "Delete Attempt")?;
            expect_kept(d, 0, 0, "Delete Attempt removes the recording too")?;

            sing_pass(d, log)?;
            d.wait_visible("Play Take 1")?;
            click(d, log, "Delete Take 1")?;
            d.wait_visible("Delete the recorded take of attempt #1")?;
            expect_kept(d, 1, 1, "Delete Take 1 asks first")?;
            click(d, log, "Keep Take")?;
            expect_kept(d, 1, 1, "Keep Take keeps the recording")?;
            click(d, log, "Delete Take 1")?;
            click(d, log, "Delete Take")?;
            expect_kept(d, 1, 0, "Delete Take keeps the score")?;

            click(d, log, "Audio & Privacy")?;
            click(d, log, "Record Takes")?;
            click(d, log, "Practice")?;
            sing_pass(d, log)?;
            expect_kept(d, 2, 0, "nothing is recorded once switched off")?;
            check(
                !d.elements()
                    .iter()
                    .any(|e| e.name.contains("Recording takes")),
                "the notice stayed after switching off",
            )?;
        }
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
            click(d, log, "Slower")?;
            d.wait_visible("Speed: 95%")?;
            click(d, log, "Faster")?;
            d.wait_visible("Speed: 100%")?;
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
            // Entry timing is shown beside the pitch score (Plan 9).
            d.wait_visible("Timing:")?;
            let e = d.evidence()?;
            check(
                e.attempts == 1 && e.overall_score.is_some_and(|x| x > 80.0),
                "expected one accurate persisted replay attempt",
            )?;
            let visible_score = format!("Overall: {:.0}/100", e.overall_score.unwrap());
            check(
                d.elements()
                    .iter()
                    .any(|element| element.name == visible_score),
                "visible score disagrees with persisted summary",
            )?;
            checkpoints.push(("scored attempt".into(), e));
            click(d, log, "Reopen")?;
            d.wait_visible("Overall:")?;
            click(d, log, "Delete")?;
            d.wait_visible("Delete attempt #1 (Overall ")?;
            click(d, log, "Delete Attempt")?;
            check(
                d.evidence()?.attempts == 0,
                "Delete Attempt did not remove saved attempt",
            )?;
        }
        Scenario::ProgressTrend => {
            open_fixture(d, log)?;
            act(d, log, Action::ClickContaining("Note #1 ".into()))?;
            click(d, log, "Edit Melody (ANA-04)")?;
            click(d, log, "Approve Reliable")?;
            click(d, log, "Save Revision")?;
            click(d, log, "Edit Melody (ANA-04)")?;
            // Four sung passes through the transport give the repeated evidence
            // a pitch trend needs (Plan 10).
            for pass in 1..=4 {
                click(d, log, "▶ Play (Space)")?;
                act(d, log, Action::Sing)?;
                click(d, log, "⏸ Pause (Space)")?;
                d.wait_visible(&format!("#{pass}: Overall"))?;
                if pass < 4 {
                    d.wait_visible("Pitch trend: needs 4 comparable attempts")?;
                }
            }
            d.wait_visible("Pitch trend: steady")?;
            d.wait_visible("Timing trend:")?;
            d.wait_visible("Tempo reached: 100%")?;
            let e = d.evidence()?;
            check(e.attempts == 4, "expected four persisted attempts")?;
            checkpoints.push(("four scored attempts".into(), e));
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
            check(
                !d.evidence()?.monitoring && !d.evidence()?.playing,
                "device loss left playback or monitoring active",
            )?;
        }
        Scenario::Timeline => {
            open_fixture(d, log)?;
            // Octave practice moves the targets, not the playback key (Plan 11).
            d.wait_visible("Note #1 A3")?;
            click(d, log, "Octave Up")?;
            d.wait_visible("Sing: 1 octave higher")?;
            d.wait_visible("Note #1 A4")?;
            click(d, log, "Octave Down")?;
            d.wait_visible("Sing: as written")?;
            click(d, log, "Octave Down")?;
            d.wait_visible("Sing: 1 octave lower")?;
            d.wait_visible("Note #1 A2")?;
            d.wait_visible("st, 1 octave lower, and")?;
            act(d, log, Action::DragOverview { from: 0.2, to: 0.8 })?;
            d.wait_visible("Loop A–B: ON")?;
            click(d, log, "Save Loop / Key")?;
            checkpoints.push(("saved loop".into(), d.evidence()?));
            let original = d.evidence()?.saved_loop.ok_or("saved loop missing")?;
            check(
                original.0 > 0.5 && original.1 > original.0 + 2.0,
                "overview drag did not select expected phrase",
            )?;
            act(d, log, Action::Key("ArrowUp".into()))?;
            d.wait_visible("Key: +1 st")?;
            d.wait_visible("Note #1 A#2")?;
            click(d, log, "Save Loop / Key")?;
            check(
                d.evidence()?.saved_loop == Some(original),
                "key change moved loop boundaries",
            )?;
        }
        Scenario::Reanalysis => {
            open_fixture(d, log)?;
            act(d, log, Action::ClickContaining("Note #1 ".into()))?;
            click(d, log, "Edit Melody (ANA-04)")?;
            click(d, log, "Approve Reliable")?;
            click(d, log, "Save Revision")?;
            click(d, log, "Library")?;
            click(d, log, "Re-analyse (Isolated)")?;
            d.wait_visible("Keep My Edits + Merge New Regions")?;
            check(
                d.evidence()?.pending_reviews == 1,
                "pending reanalysis is not durable",
            )?;
            act(d, log, Action::Restart)?;
            d.wait_visible("Keep My Edits + Merge New Regions")?;
            click(d, log, "Keep My Edits + Merge New Regions")?;
            check(
                d.evidence()?.pending_reviews == 0 && d.evidence()?.approved_notes > 0,
                "review did not preserve approved notes",
            )?;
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
            check(
                d.elements()
                    .iter()
                    .any(|e| e.name == "Reduced Vocal" && !e.enabled),
                "disabled Reduced Vocal control must be exposed",
            )?;
            act(
                d,
                log,
                Action::Text {
                    field: "Loop name".into(),
                    value: "ui-guide".into(),
                },
            )?;
            act(d, log, Action::Key("Space".into()))?;
            check(
                !d.evidence()?.playing,
                "text input triggered playback shortcut",
            )?;
            check(
                d.elements()
                    .iter()
                    .any(|e| e.name == "Loop name" && e.value.as_deref() == Some("ui-guide")),
                "named text field did not accept input",
            )?;
        }
    }
    Ok(())
}

/// Compare business outcomes, not pixels or framework-specific accessibility roles.
/// Requires every scenario exactly once on both sides; unavailable/failed suites
/// cannot be mistaken for parity. Scores allow 0.01 points of numeric tolerance.
pub fn compare_reports(baseline: &[Report], candidate: &[Report]) -> Result<(), String> {
    for reports in [baseline, candidate] {
        if reports.len() != Scenario::ALL.len() {
            return Err("incomplete scenario suite".into());
        }
        for scenario in Scenario::ALL {
            let entries: Vec<_> = reports.iter().filter(|r| r.scenario == scenario).collect();
            if entries.len() != 1
                || !entries[0].passed
                || entries[0].schema_version != 1
                || entries[0].evidence.is_none()
            {
                return Err(format!(
                    "missing, duplicate, failed or unsupported report: {scenario:?}"
                ));
            }
        }
    }
    for a in baseline {
        let b = candidate
            .iter()
            .find(|r| r.scenario == a.scenario)
            .expect("validated suite");
        if !equivalent(a.evidence.as_ref().unwrap(), b.evidence.as_ref().unwrap())
            || a.checkpoints.len() != b.checkpoints.len()
        {
            return Err(format!("different outcomes: {:?}", a.scenario));
        }
        for ((name, av), (other, bv)) in a.checkpoints.iter().zip(&b.checkpoints) {
            if name != other || !equivalent(av, bv) {
                return Err(format!("different checkpoint {name}: {:?}", a.scenario));
            }
        }
    }
    Ok(())
}
fn equivalent(a: &Evidence, b: &Evidence) -> bool {
    let scores_match = match (a.overall_score, b.overall_score) {
        (Some(a), Some(b)) => a.is_finite() && b.is_finite() && (a - b).abs() <= 0.01,
        (None, None) => true,
        _ => false,
    };
    let mut a = a.clone();
    let mut b = b.clone();
    a.overall_score = None;
    b.overall_score = None;
    scores_match && a == b
}

#[cfg(test)]
mod comparison_tests {
    use super::*;
    #[test]
    fn comparison_rejects_missing_failed_and_changed_outcomes() {
        assert!(compare_reports(&[], &[]).is_err());
        let reports = || {
            Scenario::ALL
                .into_iter()
                .map(|scenario| Report {
                    schema_version: 1,
                    frontend: "test-driver".into(),
                    platform: "test".into(),
                    duration_ms: 0,
                    scenario,
                    passed: true,
                    error: None,
                    actions: vec![],
                    elements: vec![],
                    evidence: Some(Evidence::default()),
                    checkpoints: vec![(
                        "score".into(),
                        Evidence {
                            overall_score: Some(99.0),
                            ..Default::default()
                        },
                    )],
                })
                .collect::<Vec<_>>()
        };
        assert!(compare_reports(&reports(), &reports()).is_ok());
        let mut other = reports();
        other[0].passed = false;
        assert!(compare_reports(&reports(), &other).is_err());
        let mut other = reports();
        other[1].evidence.as_mut().unwrap().attempts = 3;
        assert!(compare_reports(&reports(), &other).is_err());
        let mut other = reports();
        other[2].checkpoints[0].1.overall_score = Some(82.0);
        assert!(compare_reports(&reports(), &other).is_err());
        let mut other = reports();
        other[2].scenario = other[0].scenario;
        assert!(compare_reports(&reports(), &other).is_err());
    }
}
