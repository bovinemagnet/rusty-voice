//! Headless GPUI [`UiDriver`] driving real rendered GPUI elements via
//! [`gpui::TestAppContext`] and [`gpui::VisualTestContext`].
//!
//! Every user interaction (click, pointer click, overview drag, text entry,
//! keyboard shortcut, file drop) dispatches real GPUI platform events to the
//! layout-computed bounds of rendered elements—never calling controller methods
//! directly.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Entity, ExternalPaths, FileDropEvent, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers,
    MouseButton, TestAppContext, VisualTestContext, point, px, size,
};
use rusty_voice_ui_test::{Action, Element, Evidence, UiDriver};

use crate::ui_testing::{ButtonTestDriver, UiTestEnvironment};

use super::GpuiRustyVoiceView;
use super::semantic::RenderedElement;

/// Headless GPUI test driver implementing [`UiDriver`] for the shared `crates/ui-test` journeys.
pub struct GpuiDriver {
    // Drop order: visual context holds references to test window; drop before env.
    visual: VisualTestContext,
    view: Entity<GpuiRustyVoiceView>,
    env: UiTestEnvironment,
    closed: bool,
}

impl GpuiDriver {
    pub fn new(root: &Path) -> Result<Self, String> {
        let (env, ctrl) = UiTestEnvironment::new(root)?;
        let mut cx = TestAppContext::single();
        let window_handle = cx.open_window(size(px(1600.0), px(1200.0)), |window, cx| {
            GpuiRustyVoiceView::from_controller(ctrl, window, cx)
        });
        let view = window_handle
            .root(&mut cx)
            .map_err(|e| format!("failed to obtain GPUI root view: {e}"))?;
        let visual = VisualTestContext::from_window(window_handle.into(), &cx);

        let mut driver = Self {
            visual,
            view,
            env,
            closed: false,
        };
        driver.tick();
        driver.tick();
        Ok(driver)
    }

    fn tick(&mut self) {
        if self.window_closed() {
            return;
        }
        self.env.pump();
        let view = self.view.clone();
        self.visual.update(|_window, cx| {
            view.update(cx, |v, cx| {
                v.poll_background_events();
                cx.notify();
            });
        });
        self.visual.run_until_parked();
        let _ = self.visual.refresh();
        self.visual.run_until_parked();
    }

    fn snapshot(&self) -> Vec<RenderedElement> {
        self.visual
            .read(|cx| self.view.read(cx).rendered_elements())
    }

    fn find(
        &self,
        name: &str,
        contains: bool,
        text_input_only: bool,
    ) -> Result<RenderedElement, String> {
        let snapshot = self.snapshot();
        let matches: Vec<_> = snapshot
            .into_iter()
            .filter(|el| {
                let role_ok = if text_input_only {
                    el.role == "TextInput"
                } else {
                    matches!(
                        el.role.as_str(),
                        "Button" | "ToggleButton" | "CheckBox" | "TextInput"
                    )
                };
                role_ok
                    && if contains {
                        el.name.contains(name)
                    } else {
                        el.name == name
                    }
            })
            .collect();

        if matches.len() != 1 {
            return Err(format!(
                "expected one actionable control {name:?}, found {}",
                matches.len()
            ));
        }
        let el = matches.into_iter().next().expect("length checked");
        if !el.enabled {
            return Err(format!("control {name:?} is disabled/hidden"));
        }
        Ok(el)
    }

    fn click_bounds(&mut self, bounds: Bounds<gpui::Pixels>) {
        let center = bounds.center();
        self.visual
            .simulate_mouse_move(center, None, Modifiers::none());
        self.visual
            .simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
        self.visual
            .simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
        self.tick();
    }

    fn send_key(&mut self, key: &str, key_char: Option<String>, modifiers: Modifiers) {
        let keystroke = Keystroke {
            modifiers,
            key: key.to_string(),
            key_char,
        };
        self.visual.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        self.visual.simulate_event(KeyUpEvent { keystroke });
    }
}

impl UiDriver for GpuiDriver {
    fn frontend(&self) -> &str {
        "gpui"
    }

    fn act(&mut self, action: &Action) -> Result<(), String> {
        match action {
            Action::Click(n) | Action::ClickContaining(n) | Action::PointerClick(n) => {
                let el = self.find(n, matches!(action, Action::ClickContaining(_)), false)?;
                self.click_bounds(el.bounds);
            }
            Action::DragOverview { from, to } => {
                if !(0.0..=1.0).contains(from) || !(0.0..=1.0).contains(to) {
                    return Err("drag fractions outside viewport".into());
                }
                let matches: Vec<_> = self
                    .snapshot()
                    .into_iter()
                    .filter(|el| el.name == "Song overview")
                    .collect();
                if matches.len() != 1 {
                    return Err("missing or ambiguous overview".into());
                }
                let b = matches[0].bounds;
                let pos = |t: f32| {
                    let left: f32 = b.origin.x.into();
                    let w: f32 = b.size.width.into();
                    point(px(left + w * t), b.center().y)
                };
                self.visual
                    .simulate_mouse_move(pos(*from), None, Modifiers::none());
                self.tick();
                self.visual
                    .simulate_mouse_down(pos(*from), MouseButton::Left, Modifiers::none());
                self.tick();
                for t in [*from + (*to - *from) * 0.05, *to] {
                    self.visual.simulate_mouse_move(
                        pos(t),
                        Some(MouseButton::Left),
                        Modifiers::none(),
                    );
                    self.tick();
                }
                self.visual
                    .simulate_mouse_up(pos(*to), MouseButton::Left, Modifiers::none());
                self.tick();
            }
            Action::Text { field, value } => {
                let el = self.find(field, false, true)?;
                self.click_bounds(el.bounds);
                // Select all & clear any pre-populated value via keyboard events.
                self.send_key(
                    "a",
                    None,
                    Modifiers {
                        control: true,
                        platform: true,
                        ..Modifiers::none()
                    },
                );
                self.send_key("backspace", None, Modifiers::none());
                for ch in value.chars() {
                    let s = ch.to_string();
                    self.send_key(&s.to_lowercase(), Some(s), Modifiers::none());
                }
                self.tick();
            }
            Action::Key(k) => {
                let gpui_key = match k.as_str() {
                    "Space" => "space",
                    "ArrowUp" => "up",
                    "Tab" => "tab",
                    _ => return Err(format!("unknown key {k}")),
                };
                self.send_key(gpui_key, None, Modifiers::none());
                self.tick();
            }
            Action::ChooseFile { button, file } => {
                self.act(&Action::Click(button.clone()))?;
                let path = self.env.root_path().join(file);
                if self.visual.did_prompt_for_paths() {
                    self.visual.simulate_path_prompt_response(|opts| {
                        assert!(opts.files && !opts.multiple && !opts.directories);
                        Some(vec![path])
                    });
                } else if self.visual.did_prompt_for_new_path() {
                    self.visual.simulate_new_path_selection(|_| Some(path));
                } else {
                    return Err(format!("{button} did not open a file dialogue"));
                }
                self.tick();
            }
            Action::DropFixture => {
                let pos = point(px(800.0), px(600.0));
                let paths = ExternalPaths(vec![self.env.fixture.clone()].into());
                self.visual.simulate_event(FileDropEvent::Entered {
                    position: pos,
                    paths,
                });
                self.visual
                    .simulate_event(FileDropEvent::Submit { position: pos });
                self.tick();
            }
            Action::Restart => {
                let root = self.env.root_path().to_path_buf();
                let original_hash = self.env.original_hash().to_string();
                let mut new = Self::new(&root)?;
                new.env.set_original_hash(original_hash);
                *self = new;
            }
            _ => {
                self.env.pump();
                self.env.stimulus(action)?;
                self.tick();
                self.tick();
            }
        }
        Ok(())
    }

    fn wait_visible(&mut self, text: &str) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            self.tick();
            if self.snapshot().iter().any(|el| {
                el.name.contains(text) || el.value.as_deref().is_some_and(|v| v.contains(text))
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
            .snapshot()
            .into_iter()
            .map(|el| Element {
                name: el.name,
                role: el.role,
                enabled: el.enabled,
                checked: el.checked,
                value: el.value,
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    fn evidence(&self) -> Result<Evidence, String> {
        self.env.evidence()
    }
}

impl ButtonTestDriver for GpuiDriver {
    fn click_add_files_and_select(&mut self, paths: Option<Vec<PathBuf>>) -> Result<(), String> {
        self.act(&Action::Click("Add Files…".into()))?;
        if !self.visual.did_prompt_for_paths() {
            return Err("Add Files… did not open GPUI async path prompt".into());
        }
        // Pump while dialog is open to verify no AppCell::borrow_mut re-entrancy panic.
        self.tick();
        self.visual.simulate_path_prompt_response(|opts| {
            assert!(opts.files && opts.multiple && !opts.directories);
            paths
        });
        self.tick();
        Ok(())
    }

    fn click_scan_folder_and_select(&mut self, folder: Option<PathBuf>) -> Result<(), String> {
        self.act(&Action::Click("Scan Folder…".into()))?;
        if !self.visual.did_prompt_for_paths() {
            return Err("Scan Folder… did not open GPUI async directory prompt".into());
        }
        self.tick();
        self.visual.simulate_path_prompt_response(|opts| {
            assert!(opts.directories && !opts.files);
            folder.map(|f| vec![f])
        });
        self.tick();
        Ok(())
    }

    fn click_relink_and_select(&mut self, file: Option<PathBuf>) -> Result<(), String> {
        self.act(&Action::Click("Relink File…".into()))?;
        if !self.visual.did_prompt_for_paths() {
            return Err("Relink File… did not open GPUI async file prompt".into());
        }
        self.tick();
        self.visual.simulate_path_prompt_response(|opts| {
            assert!(opts.files && !opts.multiple && !opts.directories);
            file.map(|f| vec![f])
        });
        self.tick();
        Ok(())
    }

    fn fixture_path(&self) -> PathBuf {
        self.env.fixture.clone()
    }

    fn root_dir(&self) -> PathBuf {
        self.env.root_path().to_path_buf()
    }

    fn pump_frame(&mut self) {
        self.tick();
    }

    fn close_window(&mut self) {
        // Reports the app's answer. No answer registered counts as a refusal, so ask for one.
        self.closed = self.visual.simulate_close();
        self.tick();
    }

    fn close_minimised_window(&mut self) {
        // The request takes the same path: GPUI asks outside drawing.
        self.close_window();
    }

    fn window_closed(&self) -> bool {
        self.closed || self.visual.windows().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_files_and_scan_folder_use_nonblocking_gpui_prompt_and_allow_polling_while_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut driver = GpuiDriver::new(dir.path()).expect("init gpui driver");
        let fixture = driver.env.fixture.clone();

        // Click "Add Files…" through rendered GPUI controls: must not block the click handler.
        driver
            .act(&Action::Click("Add Files…".into()))
            .expect("click Add Files");
        assert!(
            driver.visual.did_prompt_for_paths(),
            "Add Files should open GPUI's async platform path prompt"
        );

        // Simulate background polling ticking while the native file panel is still open
        // (this re-entrant poll panicked with AppCell::borrow_mut when rfd::FileDialog was used).
        driver.tick();
        driver.tick();

        driver.visual.simulate_path_prompt_response(|opts| {
            assert!(opts.files && opts.multiple && !opts.directories);
            Some(vec![fixture.clone()])
        });
        driver
            .wait_visible("Analysis Queue (0 active/pending")
            .expect("import completed");
        assert_eq!(driver.evidence().expect("evidence").tracks, 1);

        // Verify "Scan Folder…" also opens a non-blocking directory prompt.
        driver
            .act(&Action::Click("Scan Folder…".into()))
            .expect("click Scan Folder");
        assert!(driver.visual.did_prompt_for_paths());
        driver.tick();
        driver.visual.simulate_path_prompt_response(|opts| {
            assert!(opts.directories && !opts.files);
            None
        });
        driver.tick();
    }
}
