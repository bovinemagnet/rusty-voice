//! Full GPUI desktop frontend around [`AppController`].
//!
//! Shares all domain orchestration, audio/worker ports, persistence, and pure
//! piano-roll geometry with the `egui` frontend so `--egui` and `--gpui` produce
//! equivalent application behavior and pass the same `crates/ui-test` journeys.

pub mod piano_roll_gpui;
pub mod semantic;
#[cfg(feature = "ui-test")]
pub mod ui_driver;
pub mod views;
pub mod widgets;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Application, Bounds, Context, ExternalPaths, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, Pixels, QuitMode, Render, Window, WindowBounds, WindowOptions, div, prelude::*,
    px, size,
};
use rusty_voice_audio::MicStatus;
use rusty_voice_scoring::VocalRange;

use crate::controller::{ActiveTab, AppController};

use semantic::{RenderedElement, SemanticRegistry, Theme};
use widgets::{TextFieldId, apply_text_key_event, button, checkbox, label, toggle_button, vsep};

/// Root GPUI view wrapping [`AppController`] and exposing rendered control bounds
/// via [`SemanticRegistry`].
pub struct GpuiRustyVoiceView {
    pub ctrl: AppController,
    pub semantics: SemanticRegistry,
    pub root_focus: FocusHandle,
    field_focus: HashMap<TextFieldId, FocusHandle>,
    field_select_all: HashMap<TextFieldId, bool>,
    pub piano_roll_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub overview_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub overview_dragged: bool,
    pub queue_expanded: bool,
    pub test_banner: Option<String>,
}

impl GpuiRustyVoiceView {
    pub fn from_controller(
        ctrl: AppController,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let root_focus = cx.focus_handle();
        let mut field_focus = HashMap::new();
        let mut field_select_all = HashMap::new();
        for id in TextFieldId::ALL {
            field_focus.insert(id, cx.focus_handle());
            field_select_all.insert(id, false);
        }
        window.focus(&root_focus, cx);
        // Refuses to close while the app asks about unsaved melody edits (Plan 24).
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| {
                let close = this.ctrl.request_close();
                if !close {
                    // The question cannot be seen in a minimised window.
                    window.activate_window();
                    cx.notify();
                }
                close
            })
            .unwrap_or(true)
        });
        Self {
            ctrl,
            semantics: SemanticRegistry::new(),
            root_focus,
            field_focus,
            field_select_all,
            piano_roll_bounds: Rc::new(Cell::new(None)),
            overview_bounds: Rc::new(Cell::new(None)),
            overview_dragged: false,
            queue_expanded: false,
            test_banner: None,
        }
    }

    #[must_use]
    pub fn focus_for(&self, id: TextFieldId) -> FocusHandle {
        self.field_focus[&id].clone()
    }

    pub fn focus_text_field(
        &mut self,
        id: TextFieldId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = self.field_focus.get(&id) {
            window.focus(handle, cx);
        }
        self.field_select_all.insert(id, false);
        cx.notify();
    }

    pub fn blur_text_inputs(&mut self, window: &mut Window, cx: &mut App) {
        for flag in self.field_select_all.values_mut() {
            *flag = false;
        }
        window.focus(&self.root_focus, cx);
    }

    fn any_text_field_focused(&self, window: &Window) -> bool {
        self.field_focus.values().any(|h| h.is_focused(window))
    }

    pub fn handle_text_key(
        &mut self,
        id: TextFieldId,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let select_all = self.field_select_all.entry(id).or_insert(false);
        let root_focus = self.root_focus.clone();
        let buf = match id {
            TextFieldId::Search => &mut self.ctrl.library_filter.search_query,
            TextFieldId::LowNote => &mut self.ctrl.manual_low_text,
            TextFieldId::HighNote => &mut self.ctrl.manual_high_text,
            TextFieldId::RangeExerciseStart => &mut self.ctrl.range_exercise_start_text,
            TextFieldId::NewProfileName => &mut self.ctrl.new_profile_name,
            TextFieldId::LoopName => &mut self.ctrl.loop_preset_name,
        };
        apply_text_key_event(buf, select_all, ev, &root_focus, window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn handle_global_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.any_text_field_focused(window) || self.ctrl.active_tab != ActiveTab::Practice {
            return;
        }
        match ev.keystroke.key.as_str() {
            "space" => {
                self.ctrl.toggle_play_pause();
                cx.notify();
            }
            "r" => {
                self.ctrl.restart_phrase();
                cx.notify();
            }
            "left" => {
                let target = (self.ctrl.telemetry.position_sec - 2.0).max(0.0);
                self.ctrl.seek_seconds(target);
                cx.notify();
            }
            "right" => {
                let target = (self.ctrl.telemetry.position_sec + 2.0).max(0.0);
                self.ctrl.seek_seconds(target);
                cx.notify();
            }
            "up" => {
                let next = (self.ctrl.telemetry.semitone_shift + 1).clamp(-6, 6);
                self.ctrl.set_semitone_shift(next);
                cx.notify();
            }
            "down" => {
                let next = (self.ctrl.telemetry.semitone_shift - 1).clamp(-6, 6);
                self.ctrl.set_semitone_shift(next);
                cx.notify();
            }
            "l" if self.ctrl.active_loop.is_some() => {
                self.ctrl.toggle_loop();
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn poll_background_events(&mut self) {
        self.ctrl.poll_background_events();
    }

    #[must_use]
    pub fn rendered_elements(&self) -> Vec<RenderedElement> {
        self.semantics.snapshot()
    }
}

impl Render for GpuiRustyVoiceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ctrl.poll_background_events();
        #[cfg(target_os = "macos")]
        crate::macos_quit::set_asks(self.ctrl.asks_before_closing());
        self.semantics.clear();

        let theme = Theme::for_contrast(self.ctrl.piano_roll.high_contrast);
        let reg = self.semantics.clone();
        let active_tab = self.ctrl.active_tab;
        let reduced_motion = self.ctrl.piano_roll.reduced_motion;
        let high_contrast = self.ctrl.piano_roll.high_contrast;

        // Top Navigation Bar
        let mut nav_left = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(label(&reg, "Rusty Voice", theme.text, 15.0, true))
            .child(vsep(&theme))
            .child(toggle_button(
                &reg,
                &theme,
                "nav-library",
                "Library",
                active_tab == ActiveTab::Library,
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.set_active_tab(ActiveTab::Library);
                    cx.notify();
                },
            ))
            .child(toggle_button(
                &reg,
                &theme,
                "nav-practice",
                "Practice",
                active_tab == ActiveTab::Practice,
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.set_active_tab(ActiveTab::Practice);
                    cx.notify();
                },
            ))
            .child(toggle_button(
                &reg,
                &theme,
                "nav-profile",
                "Profile & Range",
                active_tab == ActiveTab::Profile,
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.set_active_tab(ActiveTab::Profile);
                    cx.notify();
                },
            ))
            .child(toggle_button(
                &reg,
                &theme,
                "nav-audio",
                "Audio & Privacy",
                active_tab == ActiveTab::Audio,
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.set_active_tab(ActiveTab::Audio);
                    cx.notify();
                },
            ))
            .child(vsep(&theme))
            .child(checkbox(
                &reg,
                &theme,
                "nav-reduced-motion",
                "Reduced Motion",
                reduced_motion,
                cx,
                |this, _, _, cx| {
                    this.ctrl.piano_roll.reduced_motion = !this.ctrl.piano_roll.reduced_motion;
                    this.ctrl.save_ui_preferences();
                    cx.notify();
                },
            ))
            .child(checkbox(
                &reg,
                &theme,
                "nav-high-contrast",
                "High Contrast",
                high_contrast,
                cx,
                |this, _, _, cx| {
                    this.ctrl.piano_roll.high_contrast = !this.ctrl.piano_roll.high_contrast;
                    this.ctrl.save_ui_preferences();
                    cx.notify();
                },
            ));

        if let Some(tb) = &self.test_banner {
            nav_left = nav_left.child(label(&reg, tb.clone(), theme.warning, 11.0, true));
        }

        let mut nav_right = div().flex().flex_row().items_center().gap(px(8.0));
        if let Some(prof) = self.ctrl.active_profile() {
            let range_txt = prof
                .comfortable_range
                .map_or_else(|| "No range".into(), VocalRange::label);
            nav_right = nav_right.child(label(
                &reg,
                format!("Singer: {} ({range_txt})", prof.name),
                theme.muted_text,
                12.0,
                false,
            ));
        }
        let pending = self.ctrl.analysis_queue.pending_count();
        if pending > 0 {
            nav_right = nav_right.child(label(
                &reg,
                format!("Queue: {pending}"),
                theme.warning,
                12.0,
                false,
            ));
        }
        match &self.ctrl.telemetry.mic_status {
            MicStatus::Active {
                device_name,
                channel,
                ..
            } => {
                nav_right = nav_right.child(label(
                    &reg,
                    format!("● MIC LIVE ({device_name} ch {})", channel + 1),
                    theme.success,
                    12.0,
                    true,
                ));
            }
            MicStatus::Denied { .. } => {
                nav_right = nav_right.child(label(&reg, "● MIC DENIED", theme.danger, 12.0, true));
            }
            MicStatus::Inactive => {
                nav_right =
                    nav_right.child(label(&reg, "○ Mic Off", theme.muted_text, 12.0, false));
            }
        }

        let top_nav = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .py(px(6.0))
            .bg(theme.panel_bg)
            .border_b_1()
            .border_color(theme.border)
            .child(nav_left)
            .child(nav_right);

        let mut body = div()
            .id("gpui-root")
            .track_focus(&self.root_focus)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.app_bg)
            .text_color(theme.text)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, window, cx| {
                    this.blur_text_inputs(window, cx);
                }),
            )
            .on_key_down(cx.listener(Self::handle_global_key_down))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                if !paths.paths().is_empty() {
                    this.ctrl.handle_import_paths(paths.paths());
                    cx.notify();
                }
            }))
            .child(top_nav);

        // Persistent device-loss alert banner (AUD-04)
        if let Some(reason) = self.ctrl.device_loss_banner.clone() {
            body = body.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .bg(theme.banner_bg)
                    .border_b_1()
                    .border_color(theme.danger)
                    .child(label(
                        &reg,
                        format!("Audio Route Interrupted: {reason}"),
                        theme.danger,
                        12.0,
                        true,
                    ))
                    .child(button(
                        &reg,
                        &theme,
                        "banner-open-audio",
                        "Open Audio Setup",
                        true,
                        cx,
                        |this, _, _, cx| {
                            this.ctrl.set_active_tab(ActiveTab::Audio);
                            cx.notify();
                        },
                    ))
                    .child(button(
                        &reg,
                        &theme,
                        "banner-dismiss-loss",
                        "Dismiss",
                        true,
                        cx,
                        |this, _, _, cx| {
                            this.ctrl.device_loss_banner = None;
                            cx.notify();
                        },
                    )),
            );
        }

        // Persistence / system error banner
        if let Some(err) = self.ctrl.last_error.clone() {
            body = body.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .bg(theme.banner_bg)
                    .border_b_1()
                    .border_color(theme.danger)
                    .child(label(
                        &reg,
                        format!("Error: {err}"),
                        theme.danger,
                        12.0,
                        true,
                    ))
                    .child(button(
                        &reg,
                        &theme,
                        "banner-dismiss-err",
                        "Dismiss Error",
                        true,
                        cx,
                        |this, _, _, cx| {
                            this.ctrl.clear_error();
                            cx.notify();
                        },
                    )),
            );
        }

        // Main central area
        let mut central = div()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .p(px(10.0))
            .gap(px(6.0))
            .overflow_hidden();

        if let Some(banner) = self.ctrl.status_banner.clone() {
            central = central.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(label(&reg, banner, theme.muted_text, 12.0, false))
                    .child(button(
                        &reg,
                        &theme,
                        "status-dismiss",
                        "×",
                        true,
                        cx,
                        |this, _, _, cx| {
                            this.ctrl.status_banner = None;
                            cx.notify();
                        },
                    )),
            );
        }

        let tab_content = match self.ctrl.active_tab {
            ActiveTab::Library => views::render_library_view(self, &theme, window, cx),
            ActiveTab::Practice => views::render_practice_view(self, &theme, window, cx),
            ActiveTab::Profile => views::render_profile_view(self, &theme, window, cx),
            ActiveTab::Audio => views::render_audio_view(self, &theme, window, cx),
        };
        central = central.child(div().flex().flex_col().flex_1().w_full().child(tab_content));
        body = body.child(central);

        // Reanalysis review modal (ANA-04) rendered on top when active
        if let Some(prompt) = self.ctrl.review_prompt() {
            let title = "Review Reanalysis vs Your Melody Edits (ANA-04)";
            let answers: [(_, _, Answer); 3] = [
                (
                    "reana-merge",
                    "Keep My Edits + Merge New Regions",
                    AppController::accept_reanalysis_merge,
                ),
                (
                    "reana-replace",
                    "Replace All with New Automatic",
                    AppController::accept_reanalysis_replace,
                ),
                (
                    "reana-cancel",
                    "Cancel (Keep Existing)",
                    AppController::cancel_reanalysis_review,
                ),
            ];
            // Merging comes first, and is not always possible.
            let can_merge = self.ctrl.review_can_merge();
            let answers = answers.into_iter().skip(usize::from(!can_merge));
            body = body.child(modal(&reg, &theme, title, prompt, answers, cx));
        }

        // Unsaved melody edits that opening something else or closing would drop (Plan 23)
        if let Some(prompt) = self.ctrl.unsaved_prompt() {
            let answers: [(_, _, Answer); 3] = [
                (
                    "unsaved-save",
                    "Save Edits",
                    AppController::save_edits_and_continue,
                ),
                (
                    "unsaved-discard",
                    "Discard Edits",
                    AppController::discard_edits_and_continue,
                ),
                ("unsaved-keep", "Keep Editing", AppController::keep_editing),
            ];
            body = body.child(modal(
                &reg,
                &theme,
                "Unsaved Melody Edits",
                prompt,
                answers,
                cx,
            ));
        }

        // None of these deletions can be undone (Plans 30, 31, 36 and 41)
        for (title, prompt, (delete_id, delete), (keep_id, keep)) in [
            (
                "Delete This Track?",
                self.ctrl.delete_prompt(),
                ("delete-track", "Delete Track"),
                ("delete-keep", "Keep Track"),
            ),
            (
                "Delete This Profile?",
                self.ctrl.delete_profile_prompt(),
                ("delete-profile", "Delete Profile"),
                ("profile-keep", "Keep Profile"),
            ),
            (
                "Delete This Attempt?",
                self.ctrl.delete_attempt_prompt(),
                ("delete-attempt", "Delete Attempt"),
                ("attempt-keep", "Keep Attempt"),
            ),
            (
                "Delete This Take?",
                self.ctrl.delete_take_prompt(),
                ("delete-take", "Delete Take"),
                ("take-keep", "Keep Take"),
            ),
            (
                "Delete Unreadable Attempts?",
                self.ctrl.delete_unreadable_attempts_prompt(),
                ("delete-attempts", "Delete Attempts"),
                ("attempts-keep", "Keep Attempts"),
            ),
            (
                "Delete Unreadable Presets?",
                self.ctrl.delete_unreadable_presets_prompt(),
                ("delete-presets", "Delete Presets"),
                ("presets-keep", "Keep Presets"),
            ),
        ] {
            let Some(prompt) = prompt else { continue };
            let answers: [(_, _, Answer); 2] = [
                (delete_id, delete, AppController::discard_edits_and_continue),
                (keep_id, keep, AppController::keep_editing),
            ];
            body = body.child(modal(&reg, &theme, title, prompt, answers, cx));
        }

        body
    }
}

/// What a button in a [`modal`] does.
type Answer = fn(&mut AppController);

/// A question over the whole window, each answer given as its button's ID, label and action.
fn modal(
    reg: &SemanticRegistry,
    theme: &Theme,
    title: &str,
    prompt: String,
    answers: impl IntoIterator<Item = (&'static str, &'static str, Answer)>,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> impl IntoElement {
    let mut buttons = div().flex().flex_row().flex_wrap().gap(px(8.0));
    for (id, text, answer) in answers {
        buttons = buttons.child(button(
            reg,
            theme,
            id,
            text,
            true,
            cx,
            move |this, _, window, cx| {
                answer(&mut this.ctrl);
                if this.ctrl.close_confirmed {
                    // Nothing is drawn again, and the app quits with its window (Plan 25).
                    #[cfg(target_os = "macos")]
                    crate::macos_quit::set_asks(false);
                    window.remove_window();
                }
                cx.notify();
            },
        ));
    }
    div()
        .id("modal-backdrop")
        .absolute()
        .inset_0()
        // Keeps clicks from reaching the controls behind it.
        .occlude()
        .bg(theme.modal_backdrop)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .p(px(16.0))
                .rounded(px(8.0))
                .bg(theme.panel_bg)
                .border_1()
                .border_color(theme.accent)
                .child(label(reg, title, theme.text, 15.0, true))
                .child(label(reg, prompt, theme.text, 12.0, false))
                .child(buttons),
        )
}

/// Quits with its window on every system. On macOS GPUI would otherwise stay in the Dock
/// without one, even after a quit that asked about unsaved melody edits (Plan 25).
fn application() -> Application {
    Application::with_platform(gpui_platform::current_platform(false))
        .with_quit_mode(QuitMode::LastWindowClosed)
}

/// Launches the production native desktop window using the GPUI frontend.
pub fn run_gpui_native() -> Result<(), String> {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(960.0), px(640.0))),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            window.set_window_title("Rusty Voice (GPUI)");
            cx.new(|cx| {
                let view =
                    GpuiRustyVoiceView::from_controller(AppController::new_default(), window, cx);
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        let alive = this
                            .update(cx, |view, cx| {
                                view.poll_background_events();
                                cx.notify();
                            })
                            .is_ok();
                        if !alive {
                            break;
                        }
                    }
                })
                .detach();
                view
            })
        })
        .detach();
        #[cfg(target_os = "macos")]
        crate::macos_quit::install();
        cx.activate(true);
    });
    Ok(())
}

/// Launches an isolated native GPUI test window backed by simulated audio (requires `ui-test`).
#[cfg(feature = "ui-test")]
pub fn run_gpui_native_test(root: &std::path::Path) -> Result<(), String> {
    if !root.join(".rusty-voice-ui-test").is_file() {
        return Err(
            "native UI tests require an explicit isolated directory containing .rusty-voice-ui-test"
                .into(),
        );
    }
    let (env, ctrl) = crate::ui_testing::UiTestEnvironment::new(root)?;
    let env = std::rc::Rc::new(std::cell::RefCell::new(env));
    let ctrl_cell = std::cell::RefCell::new(Some(ctrl));

    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let env_for_view = env.clone();
        let ctrl = ctrl_cell
            .borrow_mut()
            .take()
            .expect("controller initialized once");
        cx.open_window(options, |window, cx| {
            window.set_window_title("Rusty Voice UI Test (GPUI)");
            cx.new(|cx| {
                let mut view = GpuiRustyVoiceView::from_controller(ctrl, window, cx);
                view.test_banner = Some("AUTOMATED TEST — SIMULATED AUDIO".into());
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        env_for_view.borrow_mut().pump();
                        let alive = this
                            .update(cx, |view, cx| {
                                view.poll_background_events();
                                cx.notify();
                            })
                            .is_ok();
                        if !alive {
                            break;
                        }
                    }
                })
                .detach();
                view
            })
        })
        .detach();
        #[cfg(target_os = "macos")]
        crate::macos_quit::install();
        cx.activate(true);
    });
    Ok(())
}
