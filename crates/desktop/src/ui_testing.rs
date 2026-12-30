//! Opt-in UI automation. No test builds open real audio devices or user storage.
//! Application actions always traverse rendered widgets; environment stimulation
//! is limited to simulated audio. The worker, decoder, analysis and DB are real.
use crate::{
    AppController, DeterministicClock, FakeAudioHandle, FakeAudioPort, FakeFilePicker,
    FakeFilePickerHandle, RustyVoiceApp,
    worker::{BackgroundWorker, WORKER_EVENT_BOUND},
};
use egui::{
    Event, Key, Modifiers, RawInput, Rect, ViewportCommand, ViewportEvent, ViewportId,
    accesskit::{Action as AxAction, ActionRequest, Node, NodeId, Toggled, TreeId},
    pos2,
};
use rusty_voice_analysis::{
    SegmentationConfig, SeparatedStems, SeparationError, SongAnalyzer,
    SpectralCenterVocalSeparator, VocalSeparator,
};
use rusty_voice_audio::{AudioCommand, AudioEvent, AudioTelemetry, LivePitchPoint, MicStatus};
use rusty_voice_library::{LibraryDb, StemCache, TakeStore, compute_file_sha256};
use rusty_voice_pitch::StreamingPitchTracker;
use rusty_voice_ui_test::{Action, Element, Evidence, UiDriver};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

/// With this file in the test folder, the app starts as a later version that separates
/// vocals in a new way. Only the version differs; the analysis is real (Plan 20).
pub const NEWER_APP_MARKER: &str = "newer-app";

struct NewerSeparator;

impl VocalSeparator for NewerSeparator {
    fn algorithm_version(&self) -> &str {
        "ui-test-newer-separator"
    }

    fn separate_stereo(
        &self,
        stereo_interleaved: &[f32],
        sample_rate_hz: u32,
        cancel_flag: &AtomicBool,
        on_progress: &mut dyn FnMut(f32),
    ) -> Result<SeparatedStems, SeparationError> {
        let stems = SpectralCenterVocalSeparator.separate_stereo(
            stereo_interleaved,
            sample_rate_hz,
            cancel_flag,
            on_progress,
        )?;
        Ok(SeparatedStems {
            algorithm_version: self.algorithm_version().into(),
            ..stems
        })
    }
}

pub struct UiTestEnvironment {
    root: PathBuf,
    pub fixture: PathBuf,
    original_hash: String,
    audio: FakeAudioHandle,
    pub file_picker: FakeFilePickerHandle,
    telemetry: AudioTelemetry,
    record_takes: bool,
}
impl UiTestEnvironment {
    pub fn new(root: &Path) -> Result<(Self, AppController), String> {
        std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let fixture = root.join("ui-guide.wav");
        if !fixture.exists() {
            let mono = rusty_voice_fixtures::synth_vocal_tone(220.0, 6.0, 44_100, 0.4, 0.0);
            let stereo: Vec<_> = mono.into_iter().flat_map(|s| [s, s]).collect();
            rusty_voice_fixtures::write_wav_pcm16(&fixture, 44_100, 2, &stereo)
                .map_err(|e| e.to_string())?;
        }
        std::fs::write(root.join("ui-melody.mid"), ui_melody_midi()).map_err(|e| e.to_string())?;
        let original_hash = compute_file_sha256(&fixture).map_err(|e| e.to_string())?;
        let db = LibraryDb::open(&root.join("library.sqlite")).map_err(|e| e.to_string())?;
        let cache =
            StemCache::open(root.join("cache"), 64 * 1024 * 1024).map_err(|e| e.to_string())?;
        let worker = if root.join(NEWER_APP_MARKER).exists() {
            let analyzer =
                SongAnalyzer::new(Box::new(NewerSeparator), SegmentationConfig::default());
            BackgroundWorker::spawn_with_analyzer(cache.clone(), WORKER_EVENT_BOUND, analyzer)
        } else {
            BackgroundWorker::spawn(cache.clone())
        };
        let (audio, handle) = FakeAudioPort::new_pair();
        let (file_picker, file_picker_handle) = FakeFilePicker::new_pair();
        let mut ctrl = AppController::new_with_ports(
            db,
            cache,
            Box::new(audio),
            Box::new(worker),
            Box::new(DeterministicClock::new()),
        );
        ctrl.file_picker = Box::new(file_picker);
        ctrl.demo_tracks_dir = Some(root.join("demo_tracks"));
        ctrl.use_take_store(TakeStore::open(root.join("takes")).map_err(|e| e.to_string())?);
        let telemetry = ctrl.telemetry.clone();
        Ok((
            Self {
                root: root.to_owned(),
                fixture,
                original_hash,
                audio: handle,
                file_picker: file_picker_handle,
                telemetry,
                record_takes: false,
            },
            ctrl,
        ))
    }
    #[must_use]
    pub fn root_path(&self) -> &Path {
        &self.root
    }
    #[must_use]
    pub fn original_hash(&self) -> &str {
        &self.original_hash
    }
    pub fn set_original_hash(&mut self, hash: String) {
        self.original_hash = hash;
    }
    /// Respond to UI-emitted audio commands. This is not a timing/hardware test.
    pub fn pump(&mut self) {
        let commands = self.audio.take_commands();
        if commands.is_empty() {
            return;
        }
        for c in commands {
            match c {
                AudioCommand::LoadSource(s) => {
                    self.telemetry.duration_sec = s.duration_sec();
                    self.telemetry.position_sec = 0.0;
                    self.telemetry.generation_id += 1;
                }
                AudioCommand::Play | AudioCommand::RestartPhrase => {
                    self.telemetry.playing = true;
                    self.telemetry.generation_id += 1;
                }
                AudioCommand::Pause => self.telemetry.playing = false,
                AudioCommand::SetTakeRecording(on) => self.record_takes = on,
                AudioCommand::PlayTake { .. } => self.telemetry.take_playing = true,
                AudioCommand::StopTake => self.telemetry.take_playing = false,
                AudioCommand::SeekSeconds(s) => {
                    self.telemetry.position_sec = s;
                    self.telemetry.generation_id += 1;
                }
                AudioCommand::SetSemitoneShift(s) => self.telemetry.semitone_shift = s,
                AudioCommand::SetPlaybackSpeed(s) => {
                    self.telemetry.playback_speed = s;
                    self.telemetry.generation_id += 1;
                }
                AudioCommand::SetMode(m) => self.telemetry.mode = m,
                AudioCommand::StartMicCapture => {
                    self.telemetry.mic_status = MicStatus::Active {
                        device_name: "Simulated microphone".into(),
                        channel: 0,
                        sample_rate_hz: 44_100,
                    }
                }
                AudioCommand::StopMicCapture => self.telemetry.mic_status = MicStatus::Inactive,
                AudioCommand::SetMonitoring { enabled, .. } => {
                    self.telemetry.monitoring_enabled = enabled
                }
                AudioCommand::SimulateDeviceLoss(reason) => {
                    self.telemetry.playing = false;
                    self.telemetry.monitoring_enabled = false;
                    self.telemetry.mic_status = MicStatus::Inactive;
                    self.audio.push_event(AudioEvent::DeviceLost { reason });
                }
                _ => {}
            }
        }
        self.publish();
    }
    fn publish(&self) {
        self.audio
            .push_event(AudioEvent::Telemetry(Box::new(self.telemetry.clone())));
    }
    pub fn stimulus(&mut self, action: &Action) -> Result<(), String> {
        match action {
            Action::DenyMicrophone => {
                self.telemetry.mic_status = MicStatus::Denied {
                    reason: "Simulated permission denial".into(),
                };
                self.publish();
            }
            Action::LoseDevice => {
                self.telemetry.playing = false;
                self.telemetry.monitoring_enabled = false;
                self.telemetry.mic_status = MicStatus::Inactive;
                self.audio.push_event(AudioEvent::DeviceLost {
                    reason: "Simulated disconnect".into(),
                });
                self.publish();
            }
            Action::Sing => {
                if !self.telemetry.playing {
                    return Err("cannot replay singing while paused".into());
                }
                let pcm = rusty_voice_fixtures::synth_vocal_tone(220.0, 6.0, 44_100, 0.4, 0.0);
                if self.record_takes {
                    self.audio.push_event(AudioEvent::TakeAudio {
                        generation_id: self.telemetry.generation_id,
                        sample_rate_hz: 44_100,
                        start_frame: 0,
                        samples: pcm.clone(),
                    });
                }
                let mut tracker = StreamingPitchTracker::new(44_100);
                tracker.push_samples(&pcm, |f| {
                    self.audio
                        .push_event(AudioEvent::PitchFrame(LivePitchPoint {
                            generation_id: self.telemetry.generation_id,
                            song_sec: f.center_frame as f64 / 44_100.0,
                            duration_sec: 0.01,
                            song_duration_sec: 0.01,
                            estimate: f.estimate,
                            scorable: true,
                        }))
                });
            }
            Action::SingNote(note) => {
                let midi = rusty_voice_scoring::parse_note_name(note)
                    .ok_or_else(|| format!("unknown note {note:?}"))?;
                let hz = rusty_voice_scoring::midi_to_hz(midi);
                let pcm = rusty_voice_fixtures::synth_vocal_tone(hz, 2.0, 44_100, 0.4, 0.0);
                let mut tracker = StreamingPitchTracker::new(44_100);
                tracker.push_samples(&pcm, |f| {
                    self.audio
                        .push_event(AudioEvent::PitchFrame(LivePitchPoint {
                            generation_id: self.telemetry.generation_id,
                            song_sec: f.center_frame as f64 / 44_100.0,
                            duration_sec: 0.01,
                            song_duration_sec: 0.01,
                            estimate: f.estimate,
                            scorable: false,
                        }))
                });
            }
            _ => return Err("unsupported environment stimulus".into()),
        }
        Ok(())
    }
    pub fn evidence(&self) -> Result<Evidence, String> {
        let db = LibraryDb::open(&self.root.join("library.sqlite")).map_err(|e| e.to_string())?;
        let tracks = db.list_tracks().map_err(|e| e.to_string())?;
        let profiles = db.list_profiles().map_err(|e| e.to_string())?;
        let mut ev = Evidence {
            tracks: tracks.len(),
            playing: self.telemetry.playing,
            monitoring: self.telemetry.monitoring_enabled,
            pending_reviews: db
                .list_pending_reanalyses()
                .map_err(|e| e.to_string())?
                .len(),
            original_unchanged: compute_file_sha256(&self.fixture).map_err(|e| e.to_string())?
                == self.original_hash,
            reduced_motion: db
                .load_ui_preferences()
                .map_err(|e| e.to_string())?
                .reduced_motion,
            takes: std::fs::read_dir(self.root.join("takes"))
                .map_err(|e| e.to_string())?
                .count(),
            ..Default::default()
        };
        for p in &profiles {
            ev.range = p.comfortable_range.map(|r| (r.low_midi, r.high_midi));
            for t in &tracks {
                let (attempts, _) = db.list_attempts(&p.id, &t.id).map_err(|e| e.to_string())?;
                ev.attempts += attempts.len();
                ev.overall_score = attempts.first().and_then(|a| a.summary.overall_score);
                let (presets, _) = db.list_presets(&p.id, &t.id).map_err(|e| e.to_string())?;
                ev.presets += presets.len();
                ev.saved_loop = presets.last().and_then(|p| {
                    p.loop_start_frame.zip(p.loop_end_frame).map(|(a, b)| {
                        (
                            a as f64 / p.loop_sample_rate_hz as f64,
                            b as f64 / p.loop_sample_rate_hz as f64,
                        )
                    })
                });
                if let Some(rev) = db
                    .get_latest_melody_revision(&t.id)
                    .map_err(|e| e.to_string())?
                {
                    ev.approved_notes += rev.notes.iter().filter(|n| n.user_approved).count();
                }
            }
        }
        Ok(ev)
    }
}

/// Two parts at 120 BPM: `Melody`, C4 D4 E4 for half a second each from 1.0 s, and
/// `Bass`, one C2.
fn ui_melody_midi() -> Vec<u8> {
    let name = |text: &str| {
        let mut event = vec![0xFF, 0x03, text.len() as u8];
        event.extend(text.as_bytes());
        (0, event)
    };
    let on = |delta, key| (delta, vec![0x90, key, 100]);
    let off = |delta, key| (delta, vec![0x80, key, 0]);
    let melody = vec![
        name("Melody"),
        on(960, 60),
        off(480, 60),
        on(0, 62),
        off(480, 62),
        on(0, 64),
        off(480, 64),
    ];
    let bass = vec![name("Bass"), on(0, 36), off(1_920, 36)];
    rusty_voice_fixtures::smf_bytes(1, 480, &[melody, bass])
}

#[cfg(feature = "gpui")]
pub use crate::gpui_app::ui_driver::GpuiDriver;

/// Extended test-driver hooks for E2E button-press suites that also exercise
/// file/folder picker dialogs through each frontend's real rendered buttons.
pub trait ButtonTestDriver: UiDriver {
    fn click_add_files_and_select(&mut self, paths: Option<Vec<PathBuf>>) -> Result<(), String>;
    fn click_scan_folder_and_select(&mut self, folder: Option<PathBuf>) -> Result<(), String>;
    fn click_relink_and_select(&mut self, file: Option<PathBuf>) -> Result<(), String>;
    fn fixture_path(&self) -> PathBuf;
    fn root_dir(&self) -> PathBuf;
    fn pump_frame(&mut self);
    /// Asks the window to close, as its close button does. The app may refuse.
    fn close_window(&mut self);
    /// The same while the window is minimised, when egui draws nothing.
    fn close_minimised_window(&mut self);
    fn window_closed(&self) -> bool;
}

pub struct EguiDriver {
    app: RustyVoiceApp,
    env: UiTestEnvironment,
    ctx: egui::Context,
    nodes: HashMap<NodeId, Node>,
    root: Option<NodeId>,
    frame: u64,
    /// The app asked for its window to be closed, which reaches it as a request next frame.
    closing: bool,
    closed: bool,
}
impl EguiDriver {
    pub fn new(root: &Path) -> Result<Self, String> {
        let (env, ctrl) = UiTestEnvironment::new(root)?;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut d = Self {
            app: RustyVoiceApp::from_controller(ctrl),
            env,
            ctx,
            nodes: HashMap::new(),
            root: None,
            frame: 0,
            closing: false,
            closed: false,
        };
        d.tick(vec![], false);
        d.tick(vec![], false);
        Ok(d)
    }
    /// Closes the window unless the app refuses, as eframe does.
    fn settle_close(&mut self, requested: bool, commands: &[ViewportCommand]) {
        self.closed |= requested && !commands.contains(&ViewportCommand::CancelClose);
        self.closing = commands.contains(&ViewportCommand::Close);
    }
    fn tick(&mut self, events: Vec<Event>, drop_fixture: bool) {
        if self.closed {
            return;
        }
        self.env.pump();
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1600.0, 1200.0))),
            time: Some(self.frame as f64 / 60.0),
            events,
            ..Default::default()
        };
        if drop_fixture {
            input
                .dropped_files
                .push(Arc::new(FixtureDrop(self.env.fixture.clone())));
        }
        let close = std::mem::take(&mut self.closing);
        if close {
            request_close(&mut input);
        }
        self.frame += 1;
        let mut frame = eframe::Frame::_new_kittest();
        let mut output = self.ctx.run_ui(input, |ui| {
            eframe::App::logic(&mut self.app, ui.ctx(), &mut frame);
            eframe::App::ui(&mut self.app, ui, &mut frame);
        });
        output.textures_delta.clear();
        self.settle_close(close, &output.viewport_output[&ViewportId::ROOT].commands);
        if let Some(update) = output.platform_output.accesskit_update {
            if let Some(tree) = update.tree {
                self.root = Some(tree.root);
            }
            self.nodes.extend(update.nodes);
        }
        // Prune removed subtrees: AccessKit updates are incremental, not full snapshots.
        let reachable = self.reachable();
        self.nodes.retain(|id, _| reachable.contains(id));
    }
    fn reachable(&self) -> Vec<NodeId> {
        let mut found = Vec::new();
        let mut pending: Vec<_> = self.root.into_iter().collect();
        while let Some(id) = pending.pop() {
            if found.contains(&id) {
                continue;
            }
            found.push(id);
            if let Some(n) = self.nodes.get(&id) {
                pending.extend_from_slice(n.children());
            }
        }
        found
    }
    fn name(&self, n: &Node) -> Option<String> {
        n.label()
            .map(str::to_owned)
            .or_else(|| {
                let labels: Vec<_> = n
                    .labelled_by()
                    .iter()
                    .filter_map(|id| self.nodes.get(id))
                    .filter_map(|label| label.label().or(label.value()))
                    .collect();
                (!labels.is_empty()).then(|| labels.join(" "))
            })
            .or_else(|| n.value().map(str::to_owned))
    }
    fn find(&self, name: &str, contains: bool, action: AxAction) -> Result<NodeId, String> {
        let ids: Vec<_> = self
            .nodes
            .iter()
            .filter(|(_, n)| {
                n.supports_action(action)
                    && self.name(n).is_some_and(|s| {
                        if contains {
                            s.contains(name)
                        } else {
                            s == name
                        }
                    })
            })
            .map(|(id, _)| *id)
            .collect();
        if ids.len() != 1 {
            return Err(format!(
                "expected one actionable control {name:?}, found {}",
                ids.len()
            ));
        }
        let n = &self.nodes[&ids[0]];
        if n.is_disabled() || n.is_hidden() {
            return Err(format!("control {name:?} is disabled/hidden"));
        }
        Ok(ids[0])
    }
    fn ax(&mut self, id: NodeId, action: AxAction) {
        self.tick(
            vec![Event::AccessKitActionRequest(ActionRequest {
                action,
                target_tree: TreeId::ROOT,
                target_node: id,
                data: None,
            })],
            false,
        );
        self.tick(vec![], false);
    }
    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.tick(
                vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                }],
                false,
            );
        }
    }
}
impl UiDriver for EguiDriver {
    fn frontend(&self) -> &str {
        "egui"
    }
    fn act(&mut self, a: &Action) -> Result<(), String> {
        match a {
            Action::Click(n) | Action::ClickContaining(n) => {
                let id = self.find(n, matches!(a, Action::ClickContaining(_)), AxAction::Click)?;
                self.ax(id, AxAction::Click);
            }
            Action::PointerClick(n) => {
                let id = self.find(n, false, AxAction::Click)?;
                let b = self.nodes[&id].bounds().ok_or("control has no bounds")?;
                let pos = pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32);
                for pressed in [true, false] {
                    self.tick(
                        vec![
                            Event::PointerMoved(pos),
                            Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                        false,
                    );
                }
                self.tick(vec![], false);
            }
            Action::DragOverview { from, to } => {
                if !(0.0..=1.0).contains(from) || !(0.0..=1.0).contains(to) {
                    return Err("drag fractions outside viewport".into());
                }
                let ids: Vec<_> = self
                    .nodes
                    .iter()
                    .filter(|(_, n)| self.name(n).as_deref() == Some("Song overview"))
                    .map(|(id, _)| *id)
                    .collect();
                if ids.len() != 1 {
                    return Err("missing or ambiguous overview".into());
                }
                let b = self.nodes[&ids[0]]
                    .bounds()
                    .ok_or("overview bounds missing")?;
                let pos = |t: f32| {
                    pos2(
                        (b.x0 + (b.x1 - b.x0) * t as f64) as f32,
                        ((b.y0 + b.y1) / 2.0) as f32,
                    )
                };
                self.tick(vec![Event::PointerMoved(pos(*from))], false);
                self.tick(
                    vec![Event::PointerButton {
                        pos: pos(*from),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    }],
                    false,
                );
                // Cross the drag threshold before moving to the final position.
                for t in [*from + (*to - *from) * 0.05, *to] {
                    self.tick(vec![Event::PointerMoved(pos(t))], false);
                }
                self.tick(
                    vec![Event::PointerButton {
                        pos: pos(*to),
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    }],
                    false,
                );
                self.tick(vec![], false);
            }
            Action::Text { field, value } => {
                let id = self.find(field, false, AxAction::Focus)?;
                self.ax(id, AxAction::Focus);
                self.key(
                    Key::A,
                    Modifiers {
                        command: true,
                        ctrl: true,
                        ..Default::default()
                    },
                );
                self.tick(vec![Event::Text(value.clone())], false);
                self.tick(vec![], false);
            }
            Action::Key(k) => self.key(
                match k.as_str() {
                    "Space" => Key::Space,
                    "ArrowUp" => Key::ArrowUp,
                    "Tab" => Key::Tab,
                    _ => return Err(format!("unknown key {k}")),
                },
                Modifiers::NONE,
            ),
            Action::ChooseFile { button, file } => {
                let before = self.env.file_picker.midi_prompt_count();
                self.env
                    .file_picker
                    .queue_midi_path(Some(self.env.root.join(file)));
                self.act(&Action::Click(button.clone()))?;
                if self.env.file_picker.midi_prompt_count() != before + 1 {
                    return Err(format!("{button} did not open a file dialogue"));
                }
                self.tick(vec![], false);
            }
            Action::DropFixture => {
                self.tick(vec![], true);
                self.tick(vec![], false);
            }
            Action::Restart => {
                let mut new = Self::new(&self.env.root)?;
                // Preserve the initial digest across restarts so a rewritten
                // original cannot become the new expected fixture.
                new.env.original_hash = self.env.original_hash.clone();
                *self = new;
            }
            _ => {
                self.env.pump();
                self.env.stimulus(a)?;
                self.tick(vec![], false);
                self.tick(vec![], false);
            }
        }
        Ok(())
    }
    fn wait_visible(&mut self, text: &str) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            self.tick(vec![], false);
            if self.nodes.values().any(|n| {
                !n.is_hidden() && n.label().or(n.value()).is_some_and(|s| s.contains(text))
            }) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(format!(
            "timed out waiting for visible {text:?}; tree: {:?}",
            self.elements()
        ))
    }
    fn elements(&self) -> Vec<Element> {
        let mut v: Vec<_> = self
            .nodes
            .values()
            .filter(|n| !n.is_hidden())
            .filter_map(|n| {
                self.name(n).map(|name| Element {
                    name,
                    role: format!("{:?}", n.role()),
                    enabled: !n.is_disabled(),
                    checked: n.toggled().map(|t| t == Toggled::True),
                    value: n.value().map(str::to_owned),
                })
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
    fn evidence(&self) -> Result<Evidence, String> {
        self.env.evidence()
    }
}

impl ButtonTestDriver for EguiDriver {
    fn click_add_files_and_select(&mut self, paths: Option<Vec<PathBuf>>) -> Result<(), String> {
        let before = self.env.file_picker.files_prompt_count();
        self.env.file_picker.queue_files(paths);
        self.act(&Action::Click("Add Files…".into()))?;
        if self.env.file_picker.files_prompt_count() != before + 1 {
            return Err("Add Files… did not invoke file picker".into());
        }
        self.tick(vec![], false);
        Ok(())
    }

    fn click_scan_folder_and_select(&mut self, folder: Option<PathBuf>) -> Result<(), String> {
        let before = self.env.file_picker.folder_prompt_count();
        self.env.file_picker.queue_folder(folder);
        self.act(&Action::Click("Scan Folder…".into()))?;
        if self.env.file_picker.folder_prompt_count() != before + 1 {
            return Err("Scan Folder… did not invoke folder picker".into());
        }
        self.tick(vec![], false);
        Ok(())
    }

    fn click_relink_and_select(&mut self, file: Option<PathBuf>) -> Result<(), String> {
        let before = self.env.file_picker.relink_prompt_count();
        self.env.file_picker.queue_relink_file(file);
        self.act(&Action::Click("Relink File…".into()))?;
        if self.env.file_picker.relink_prompt_count() != before + 1 {
            return Err("Relink File… did not invoke relink file picker".into());
        }
        self.tick(vec![], false);
        Ok(())
    }

    fn fixture_path(&self) -> PathBuf {
        self.env.fixture.clone()
    }

    fn root_dir(&self) -> PathBuf {
        self.env.root.clone()
    }

    fn pump_frame(&mut self) {
        self.tick(vec![], false);
    }

    fn close_window(&mut self) {
        self.closing = true;
        self.tick(vec![], false);
        self.tick(vec![], false);
    }

    fn close_minimised_window(&mut self) {
        let mut input = RawInput::default();
        request_close(&mut input);
        let mut frame = eframe::Frame::_new_kittest();
        let output = self.ctx.run_logic(&input, |ctx| {
            eframe::App::logic(&mut self.app, ctx, &mut frame);
        });
        let commands = output.viewport_commands.get(&ViewportId::ROOT);
        let commands = commands.map_or(&[][..], Vec::as_slice);
        self.settle_close(true, commands);
        if !self.closed {
            assert!(
                commands.contains(&ViewportCommand::Minimized(false)),
                "a question nobody can see"
            );
        }
        self.tick(vec![], false);
    }

    fn window_closed(&self) -> bool {
        self.closed
    }
}

fn request_close(input: &mut RawInput) {
    let window = input.viewports.get_mut(&ViewportId::ROOT);
    window
        .expect("root window")
        .events
        .push(ViewportEvent::Close);
}
#[derive(Debug)]
struct FixtureDrop(PathBuf);
impl egui::DroppedFile for FixtureDrop {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Real native window, production view tree, isolated store and simulated audio.
/// OS accessibility automation drives this shell, not the headless adapter.
pub struct NativeTestApp {
    app: RustyVoiceApp,
    env: UiTestEnvironment,
}
impl NativeTestApp {
    pub fn new(root: &Path) -> Result<Self, String> {
        if !root.join(".rusty-voice-ui-test").is_file() {
            return Err("native UI tests require an explicit isolated directory containing .rusty-voice-ui-test".into());
        }
        let (env, ctrl) = UiTestEnvironment::new(root)?;
        Ok(Self {
            app: RustyVoiceApp::from_controller(ctrl),
            env,
        })
    }
}
impl eframe::App for NativeTestApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.env.pump();
        ui.label("AUTOMATED TEST — SIMULATED AUDIO");
        self.app.render_ui(ui);
    }
}
