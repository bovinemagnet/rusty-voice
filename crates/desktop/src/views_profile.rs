//! Local singer profile management, manual comfortable range entry (without
//! microphone permission), and guided microphone range exercise (PRO-01, PRO-02).

use chrono::Utc;
use egui::Ui;
use rusty_voice_audio::AudioCommand;
use rusty_voice_scoring::{
    REQUIRED_STABLE_ATTEMPTS, REQUIRED_STABLE_HOLD_SEC, RangeExerciseState, SingerProfile,
    midi_to_note_name, parse_note_name,
};
use uuid::Uuid;

use crate::app::{RustyVoiceApp, parse_manual_range};

pub fn show_profile_view(app: &mut RustyVoiceApp, ui: &mut Ui) {
    ui.heading("Singer Profiles & Vocal Range (PRO-01, PRO-02)");
    ui.separator();

    // Profile selector & creation
    ui.horizontal_wrapped(|ui| {
        ui.label("Active Profile:");
        let active_name = app
            .active_profile()
            .map_or_else(|| "None".into(), |p| p.name.clone());
        let mut switched_id: Option<String> = None;
        egui::ComboBox::from_id_salt("profile_select")
            .selected_text(active_name)
            .show_ui(ui, |ui| {
                for p in &app.profiles {
                    if ui
                        .selectable_label(p.id == app.active_profile_id, &p.name)
                        .clicked()
                    {
                        switched_id = Some(p.id.clone());
                    }
                }
            });
        if let Some(id) = switched_id {
            app.active_profile_id = id;
            app.sync_manual_range_fields();
            app.refresh_library();
        }

        ui.separator();
        ui.add(
            egui::TextEdit::singleline(&mut app.new_profile_name)
                .desired_width(140.0)
                .hint_text("New singer name"),
        );
        if ui.button("Add Profile").clicked() && !app.new_profile_name.trim().is_empty() {
            let p = SingerProfile::new(Uuid::new_v4().to_string(), app.new_profile_name.trim());
            if app.db.upsert_profile(&p).is_ok() {
                app.active_profile_id = p.id.clone();
                app.profiles.push(p);
                app.new_profile_name.clear();
                app.refresh_library();
            }
        }

        if app.profiles.len() > 1 && ui.button("Delete Active Profile").clicked() {
            let del_id = app.active_profile_id.clone();
            let _ = app.db.delete_profile_data(&del_id);
            app.profiles.retain(|p| p.id != del_id);
            app.active_profile_id = app.profiles[0].id.clone();
            app.sync_manual_range_fields();
            app.refresh_library();
        }
    });

    ui.separator();

    // Current stored ranges (Comfortable vs Observed strictly separate, PRO-01)
    if let Some(prof) = app.active_profile() {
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
            ui.label("Low note:");
            ui.add(egui::TextEdit::singleline(&mut app.manual_low_text).desired_width(64.0));
            ui.label("High note:");
            ui.add(egui::TextEdit::singleline(&mut app.manual_high_text).desired_width(64.0));

            if ui.button("Save Comfortable Range").clicked() {
                if let Some(range) = parse_manual_range(&app.manual_low_text, &app.manual_high_text)
                {
                    let now = Utc::now().to_rfc3339();
                    if let Some(prof) = app.active_profile_mut() {
                        prof.set_comfortable_range(range, Some(now));
                        let clone = prof.clone();
                        let _ = app.db.upsert_profile(&clone);
                    }
                    app.status_banner = Some(format!(
                        "Saved comfortable range {}. Library fit rankings updated.",
                        range.label()
                    ));
                    app.refresh_library();
                } else {
                    app.status_banner = Some(
                        "Invalid note range. Enter notes like A2 and C4 with low <= high.".into(),
                    );
                }
            }
            if ui.button("Clear Range (Skip Profiling)").clicked() {
                if let Some(prof) = app.active_profile_mut() {
                    prof.comfortable_range = None;
                    let clone = prof.clone();
                    let _ = app.db.upsert_profile(&clone);
                }
                app.refresh_library();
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

        let is_active = app.range_exercise.as_ref().is_some_and(|e| e.active);
        if !is_active {
            ui.horizontal(|ui| {
                ui.label("Easy starting note:");
                ui.add(
                    egui::TextEdit::singleline(&mut app.range_exercise_start_text)
                        .desired_width(64.0),
                );
                if ui.button("Start Guided Exercise").clicked() {
                    let start_midi = parse_note_name(&app.range_exercise_start_text).unwrap_or(55.0);
                    let ex = RangeExerciseState::start(start_midi);
                    app.range_exercise = Some(ex);
                    app.sync_mic_lifecycle();
                    app.audio.send(AudioCommand::TriggerReferenceTone {
                        midi: start_midi,
                        duration_sec: 1.0,
                    });
                }
            });
        } else if let Some(ex) = app.range_exercise.as_mut() {
            let target_name = midi_to_note_name(ex.current_target_midi);
            ui.heading(format!(
                "Sing {} ({:?})",
                target_name, ex.direction
            ));
            let hold_frac = (ex.current_hold_sec / REQUIRED_STABLE_HOLD_SEC).clamp(0.0, 1.0) as f32;
            ui.add(
                egui::ProgressBar::new(hold_frac).text(format!(
                    "Hold {:.1}s / {:.0}s  |  Stable attempts: {} / {}",
                    ex.current_hold_sec,
                    REQUIRED_STABLE_HOLD_SEC,
                    ex.stable_attempts_on_current,
                    REQUIRED_STABLE_ATTEMPTS
                )),
            );

            if let Some(est) = app.telemetry.latest_pitch
                && let Some(m) = est.midi
            {
                ui.label(format!("Live detected: {}", midi_to_note_name(m)));
            }

            let mut should_sync_mic = false;
            let mut apply_suggested = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button("🔊 Replay Reference Note").clicked() {
                    app.audio.send(AudioCommand::TriggerReferenceTone {
                        midi: ex.current_target_midi,
                        duration_sec: 1.0,
                    });
                }
                if ui.button("Skip / Switch Direction").clicked() {
                    ex.skip_or_switch_direction();
                    if ex.active {
                        app.audio.send(AudioCommand::TriggerReferenceTone {
                            midi: ex.current_target_midi,
                            duration_sec: 1.0,
                        });
                    } else {
                        should_sync_mic = true;
                    }
                }
                if ui.button("Stop Exercise").clicked() {
                    ex.stop();
                    should_sync_mic = true;
                }
                if let Some(sug) = ex.suggested_range
                    && ui
                        .button(format!("Confirm Suggested Range ({})", sug.label()))
                        .clicked()
                {
                    apply_suggested = Some(sug);
                    ex.stop();
                    should_sync_mic = true;
                }
            });

            if let Some(sug) = apply_suggested {
                let now = Utc::now().to_rfc3339();
                if let Some(prof) = app.active_profile_mut() {
                    prof.set_comfortable_range(sug, Some(now));
                    let clone = prof.clone();
                    let _ = app.db.upsert_profile(&clone);
                }
                app.sync_manual_range_fields();
                app.refresh_library();
            }
            if should_sync_mic {
                app.sync_mic_lifecycle();
            }
        }
    });
}
