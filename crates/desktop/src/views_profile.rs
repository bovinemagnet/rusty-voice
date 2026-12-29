//! Local singer profile management, manual comfortable range entry (without
//! microphone permission), guided microphone range exercise (PRO-01, PRO-02) and
//! range warm-ups (Plan 12).

use egui::Ui;
use rusty_voice_scoring::{
    REQUIRED_STABLE_ATTEMPTS, REQUIRED_STABLE_HOLD_SEC, WARMUP_HOLD_SEC, midi_to_note_name,
    warmup_prompt, warmup_summary,
};

use crate::controller::AppController;

pub fn show_profile_view(ctrl: &mut AppController, ui: &mut Ui) {
    ui.heading("Singer Profiles & Vocal Range (PRO-01, PRO-02)");
    ui.separator();

    // Profile selector & creation
    ui.horizontal_wrapped(|ui| {
        ui.label("Active Profile:");
        let active_name = ctrl
            .active_profile()
            .map_or_else(|| "None".into(), |p| p.name.clone());
        let mut switched_id: Option<String> = None;
        egui::ComboBox::from_id_salt("profile_select")
            .selected_text(active_name)
            .show_ui(ui, |ui| {
                for p in &ctrl.profiles {
                    if ui
                        .selectable_label(p.id == ctrl.active_profile_id, &p.name)
                        .clicked()
                    {
                        switched_id = Some(p.id.clone());
                    }
                }
            });
        if let Some(id) = switched_id {
            ctrl.switch_profile(id);
        }

        ui.separator();
        let new_prof_label = ui.label("New singer name");
        ui.add(
            egui::TextEdit::singleline(&mut ctrl.new_profile_name)
                .desired_width(140.0)
                .hint_text("New singer name"),
        )
        .labelled_by(new_prof_label.id);
        if ui.button("Add Profile").clicked() {
            let name = ctrl.new_profile_name.clone();
            ctrl.add_profile(&name);
        }

        if ctrl.profiles.len() > 1 && ui.button("Delete Active Profile").clicked() {
            ctrl.request_delete_profile();
        }
    });

    ui.separator();

    // Current stored ranges (Comfortable vs Observed strictly separate, PRO-01)
    if let Some(prof) = ctrl.active_profile() {
        ui.columns(2, |cols| {
            cols[0].group(|ui| {
                ui.strong("Confirmed Comfortable Range");
                if let Some(r) = prof.comfortable_range {
                    ui.heading(r.label());
                    ui.label(format!("Span: {:.0} semitones", r.span_semitones()));
                } else {
                    ui.weak("Not set (library remains browsable without fit rankings).");
                }
                if let Some(date) = &prof.assessment_date_utc {
                    ui.weak(format!("Assessed: {date}"));
                }
            });

            cols[1].group(|ui| {
                ui.strong("Observed Singing Span (Read-Only)");
                if let Some(r) = prof.observed_range {
                    ui.heading(r.label());
                    ui.weak(
                        "Observed extremes are tracked separately; a single outlier never expands your comfortable range.",
                    );
                } else {
                    ui.weak("No live singing observations recorded yet.");
                }
            });
        });
    }

    ui.separator();

    // Manual Comfortable Range Entry (works without microphone permission, PRO-01)
    ui.group(|ui| {
        ui.strong("Manual Comfortable Range Entry (No Microphone Required)");
        ui.horizontal_wrapped(|ui| {
            let low_label = ui.label("Low note");
            ui.add(egui::TextEdit::singleline(&mut ctrl.manual_low_text).desired_width(64.0))
                .labelled_by(low_label.id);
            let high_label = ui.label("High note");
            ui.add(egui::TextEdit::singleline(&mut ctrl.manual_high_text).desired_width(64.0))
                .labelled_by(high_label.id);

            if ui.button("Save Comfortable Range").clicked() {
                ctrl.save_manual_range();
            }
            if ui.button("Clear Range (Skip Profiling)").clicked() {
                ctrl.clear_comfortable_range();
            }
        });
    });

    ui.separator();

    // Guided Microphone Range Exercise (PRO-02)
    ui.group(|ui| {
        ui.strong("Guided Microphone Range Exercise (PRO-02)");
        ui.label(format!(
            "Plays reference notes stepping ascending then descending by semitones. Requires {} stable {:.0}-second holds within ±50 cents before suggesting a boundary.",
            REQUIRED_STABLE_ATTEMPTS, REQUIRED_STABLE_HOLD_SEC
        ));

        let is_active = ctrl.range_exercise.as_ref().is_some_and(|e| e.active);
        if !is_active {
            ui.horizontal(|ui| {
                let start_label = ui.label("Easy starting note");
                ui.add(
                    egui::TextEdit::singleline(&mut ctrl.range_exercise_start_text)
                        .desired_width(64.0),
                )
                .labelled_by(start_label.id);
                if ui.button("Start Guided Exercise").clicked() {
                    ctrl.start_range_exercise();
                }
            });
        } else if let Some(ex) = ctrl.range_exercise.clone() {
            let target_name = midi_to_note_name(ex.current_target_midi);
            ui.heading(format!("Sing {} ({:?})", target_name, ex.direction));
            let hold_frac = (ex.current_hold_sec / REQUIRED_STABLE_HOLD_SEC).clamp(0.0, 1.0) as f32;
            ui.add(egui::ProgressBar::new(hold_frac).text(format!(
                "Hold {:.1}s / {:.0}s  |  Stable attempts: {} / {}",
                ex.current_hold_sec,
                REQUIRED_STABLE_HOLD_SEC,
                ex.stable_attempts_on_current,
                REQUIRED_STABLE_ATTEMPTS
            )));

            if let Some(est) = ctrl.telemetry.latest_pitch
                && let Some(m) = est.midi
            {
                ui.label(format!("Live detected: {}", midi_to_note_name(m)));
            }

            ui.horizontal_wrapped(|ui| {
                if ui.button("🔊 Replay Reference Note").clicked() {
                    ctrl.replay_range_reference();
                }
                if ui.button("Skip / Switch Direction").clicked() {
                    ctrl.skip_or_switch_range_exercise();
                }
                if ui.button("Stop Exercise").clicked() {
                    ctrl.stop_range_exercise();
                }
                if let Some(sug) = ex.suggested_range
                    && ui
                        .button(format!("Confirm Suggested Range ({})", sug.label()))
                        .clicked()
                {
                    ctrl.confirm_suggested_range();
                }
            });
        }
    });

    ui.separator();

    // Range warm-up generated from the comfortable range (Plan 12)
    ui.group(|ui| {
        ui.strong("Range Warm-up");
        ui.label(format!(
            "Climbs a five-note scale one semitone at a time inside your comfortable range. Hold each note within ±50 cents for {WARMUP_HOLD_SEC:.1} s to move on."
        ));
        let running = ctrl.warmup.as_ref().is_some_and(|w| w.active);
        if let Some(w) = ctrl.warmup.clone().filter(|_| running) {
            ui.heading(warmup_prompt(&w));
            let hold_frac = (w.hold_sec / WARMUP_HOLD_SEC).clamp(0.0, 1.0) as f32;
            ui.add(egui::ProgressBar::new(hold_frac).text(format!(
                "Warm-up hold {:.1}s / {WARMUP_HOLD_SEC:.1}s",
                w.hold_sec
            )));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Replay Warm-up Note").clicked() {
                    ctrl.replay_warmup_note();
                }
                if ui.button("Skip Warm-up Note").clicked() {
                    ctrl.skip_warmup_note();
                }
                if ui.button("Stop Warm-up").clicked() {
                    ctrl.stop_warmup();
                }
            });
        } else {
            let reason = ctrl.warmup_unavailable_reason();
            if ui
                .add_enabled(reason.is_none(), egui::Button::new("Start Warm-up"))
                .clicked()
            {
                ctrl.start_warmup();
            }
            if let Some(reason) = reason {
                ui.label(reason);
            }
            if let Some(w) = &ctrl.warmup {
                ui.label(warmup_summary(w));
            }
        }
    });
}
