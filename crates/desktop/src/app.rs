//! Thin egui/eframe shell around [`AppController`].
//!
//! All domain orchestration, persistence, audio messaging, and worker
//! scheduling live in [`crate::controller::AppController`]. Separating
//! [`RustyVoiceApp::render_ui`] from [`eframe::Frame`] allows headless semantic
//! UI testing via `egui::Context::run_ui`.

use std::path::PathBuf;

use egui::{Context, ViewportCommand};
use rusty_voice_audio::MicStatus;
use rusty_voice_scoring::VocalRange;

use crate::controller::{ActiveTab, AppController};

pub struct RustyVoiceApp {
    pub ctrl: AppController,
}

impl RustyVoiceApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        Self {
            ctrl: AppController::new_default(),
        }
    }

    /// Constructs the egui app wrapper around an injected [`AppController`]
    /// without opening windows, hardware streams, or user databases (Plan 1).
    #[must_use]
    pub fn from_controller(ctrl: AppController) -> Self {
        Self { ctrl }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &Context) {
        if ctx.egui_wants_keyboard_input() || self.ctrl.active_tab != ActiveTab::Practice {
            return;
        }
        let mut toggle_play = false;
        let mut restart = false;
        let mut seek_delta = 0.0_f64;
        let mut shift_delta = 0_i8;
        let mut toggle_loop = false;

        ctx.input(|i| {
            if i.key_pressed(egui::Key::Space) {
                toggle_play = true;
            }
            if i.key_pressed(egui::Key::R) {
                restart = true;
            }
            if i.key_pressed(egui::Key::ArrowLeft) {
                seek_delta -= 2.0;
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                seek_delta += 2.0;
            }
            if i.key_pressed(egui::Key::ArrowUp) {
                shift_delta = 1;
            }
            if i.key_pressed(egui::Key::ArrowDown) {
                shift_delta = -1;
            }
            if i.key_pressed(egui::Key::L) {
                toggle_loop = true;
            }
        });

        if toggle_play {
            self.ctrl.toggle_play_pause();
        }
        if restart {
            self.ctrl.restart_phrase();
        }
        if seek_delta != 0.0 {
            let target = (self.ctrl.telemetry.position_sec + seek_delta).max(0.0);
            self.ctrl.seek_seconds(target);
        }
        if shift_delta != 0 {
            let next = (self.ctrl.telemetry.semitone_shift + shift_delta).clamp(-6, 6);
            self.ctrl.set_semitone_shift(next);
        }
        if toggle_loop && self.ctrl.active_loop.is_some() {
            self.ctrl.toggle_loop();
        }
    }

    fn handle_dropped_files(&mut self, ctx: &Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.ctrl.handle_import_paths(&dropped);
        }
    }

    /// Refuses to close the window while the app asks about unsaved melody edits, and closes
    /// it once they are settled (Plan 24).
    fn handle_close(&mut self, ctx: &Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.ctrl.request_close() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                // The question cannot be seen in a minimised window.
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
        } else if self.ctrl.close_confirmed {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// Renders one complete application frame into `ui` (callable both from
    /// `eframe::App::ui` and from headless egui tests).
    pub fn render_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.ctrl.poll_background_events();
        self.handle_dropped_files(&ctx);
        self.handle_keyboard_shortcuts(&ctx);

        // Request smooth ~60 fps repaints while playing, capturing, or analysing.
        if self.ctrl.telemetry.playing
            || matches!(self.ctrl.telemetry.mic_status, MicStatus::Active { .. })
            || self.ctrl.analysis_queue.pending_count() > 0
            || self.ctrl.import_in_progress
            || self.ctrl.loading_track_id.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Apply high-contrast theme if toggled.
        if self.ctrl.piano_roll.high_contrast {
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = egui::Color32::BLACK;
            visuals.window_fill = egui::Color32::from_rgb(10, 10, 10);
            visuals.override_text_color = Some(egui::Color32::WHITE);
            ctx.set_visuals(visuals);
        }

        // Top Navigation Bar
        egui::Panel::top("top_nav").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Rusty Voice");
                ui.separator();

                let mut tab = self.ctrl.active_tab;
                ui.selectable_value(&mut tab, ActiveTab::Library, "Library");
                ui.selectable_value(&mut tab, ActiveTab::Practice, "Practice");
                ui.selectable_value(&mut tab, ActiveTab::Profile, "Profile & Range");
                ui.selectable_value(&mut tab, ActiveTab::Audio, "Audio & Privacy");
                self.ctrl.set_active_tab(tab);

                ui.separator();
                // Accessibility quick toggles (Section 3, persisted across restart)
                let rm_changed = ui
                    .checkbox(&mut self.ctrl.piano_roll.reduced_motion, "Reduced Motion")
                    .changed();
                let hc_changed = ui
                    .checkbox(&mut self.ctrl.piano_roll.high_contrast, "High Contrast")
                    .changed();
                if rm_changed || hc_changed {
                    self.ctrl.save_ui_preferences();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Live microphone indicator (AUD-02)
                    match &self.ctrl.telemetry.mic_status {
                        MicStatus::Active {
                            device_name,
                            channel,
                            ..
                        } => {
                            ui.colored_label(
                                egui::Color32::from_rgb(90, 235, 130),
                                format!("● MIC LIVE ({device_name} ch {})", channel + 1),
                            );
                        }
                        MicStatus::Denied { .. } => {
                            ui.colored_label(
                                egui::Color32::from_rgb(245, 110, 110),
                                "● MIC DENIED",
                            );
                        }
                        MicStatus::Inactive => {
                            ui.weak("○ Mic Off");
                        }
                    }

                    ui.separator();
                    let pending = self.ctrl.analysis_queue.pending_count();
                    if pending > 0 {
                        ui.label(format!("Queue: {pending}"));
                        ui.separator();
                    }
                    if let Some(prof) = self.ctrl.active_profile() {
                        let range_txt = prof
                            .comfortable_range
                            .map_or_else(|| "No range".into(), VocalRange::label);
                        ui.label(format!("Singer: {} ({range_txt})", prof.name));
                    }
                });
            });
        });

        // Persistent device-loss alert banner (AUD-04)
        if let Some(reason) = self.ctrl.device_loss_banner.clone() {
            egui::Panel::top("device_loss_banner").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(255, 100, 100),
                        format!("Audio Route Interrupted: {reason}"),
                    );
                    if ui.button("Open Audio Setup").clicked() {
                        self.ctrl.set_active_tab(ActiveTab::Audio);
                    }
                    if ui.button("Dismiss").clicked() {
                        self.ctrl.device_loss_banner = None;
                    }
                });
            });
        }

        // Actionable persistence / system error banner (Plan 1)
        if let Some(err) = self.ctrl.last_error.clone() {
            egui::Panel::top("error_banner").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(255, 110, 110),
                        format!("Error: {err}"),
                    );
                    if ui.button("Dismiss Error").clicked() {
                        self.ctrl.clear_error();
                    }
                });
            });
        }

        // Reanalysis review modal when an edited track was reanalysed (ANA-04)
        if let Some(prompt) = self.ctrl.review_prompt() {
            egui::Window::new("Review Reanalysis vs Your Melody Edits (ANA-04)")
                .collapsible(false)
                .show(&ctx, |ui| {
                    ui.label(prompt);
                    ui.horizontal(|ui| {
                        if self.ctrl.review_can_merge()
                            && ui.button("Keep My Edits + Merge New Regions").clicked()
                        {
                            self.ctrl.accept_reanalysis_merge();
                        }
                        if ui.button("Replace All with New Automatic").clicked() {
                            self.ctrl.accept_reanalysis_replace();
                        }
                        if ui.button("Cancel (Keep Existing)").clicked() {
                            self.ctrl.cancel_reanalysis_review();
                        }
                    });
                });
        }

        // Unsaved melody edits that opening something else or closing would drop (Plan 23)
        if let Some(prompt) = self.ctrl.unsaved_prompt() {
            egui::Window::new("Unsaved Melody Edits")
                .collapsible(false)
                .show(&ctx, |ui| {
                    ui.label(prompt);
                    ui.horizontal(|ui| {
                        if ui.button("Save Edits").clicked() {
                            self.ctrl.save_edits_and_continue();
                        }
                        if ui.button("Discard Edits").clicked() {
                            self.ctrl.discard_edits_and_continue();
                        }
                        if ui.button("Keep Editing").clicked() {
                            self.ctrl.keep_editing();
                        }
                    });
                });
        }

        // None of these deletions can be undone (Plans 30, 31, 36 and 41)
        for (title, prompt, delete, keep) in [
            (
                "Delete This Track?",
                self.ctrl.delete_prompt(),
                "Delete Track",
                "Keep Track",
            ),
            (
                "Delete This Profile?",
                self.ctrl.delete_profile_prompt(),
                "Delete Profile",
                "Keep Profile",
            ),
            (
                "Delete This Attempt?",
                self.ctrl.delete_attempt_prompt(),
                "Delete Attempt",
                "Keep Attempt",
            ),
            (
                "Delete This Take?",
                self.ctrl.delete_take_prompt(),
                "Delete Take",
                "Keep Take",
            ),
            (
                "Delete Unreadable Attempts?",
                self.ctrl.delete_unreadable_attempts_prompt(),
                "Delete Attempts",
                "Keep Attempts",
            ),
            (
                "Delete Unreadable Presets?",
                self.ctrl.delete_unreadable_presets_prompt(),
                "Delete Presets",
                "Keep Presets",
            ),
        ] {
            let Some(prompt) = prompt else { continue };
            egui::Window::new(title)
                .collapsible(false)
                .show(&ctx, |ui| {
                    ui.label(prompt);
                    ui.horizontal(|ui| {
                        if ui.button(delete).clicked() {
                            self.ctrl.discard_edits_and_continue();
                        }
                        if ui.button(keep).clicked() {
                            self.ctrl.keep_editing();
                        }
                    });
                });
        }

        // Main Central Panel
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(banner) = self.ctrl.status_banner.clone() {
                ui.horizontal(|ui| {
                    ui.label(&banner);
                    if ui.small_button("×").clicked() {
                        self.ctrl.status_banner = None;
                    }
                });
                ui.separator();
            }

            match self.ctrl.active_tab {
                ActiveTab::Library => crate::views_library::show_library_view(&mut self.ctrl, ui),
                ActiveTab::Practice => {
                    crate::views_practice::show_practice_view(&mut self.ctrl, ui);
                }
                ActiveTab::Profile => crate::views_profile::show_profile_view(&mut self.ctrl, ui),
                ActiveTab::Audio => crate::views_audio::show_audio_view(&mut self.ctrl, ui),
            }
        });

        // Last, so that it counts what was just clicked (Plan 25).
        #[cfg(target_os = "macos")]
        crate::macos_quit::set_asks(self.ctrl.asks_before_closing());
    }
}

impl eframe::App for RustyVoiceApp {
    /// Unlike `ui`, this also runs while the window is minimised.
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.handle_close(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui(ui);
    }
}
