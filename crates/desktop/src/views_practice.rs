//! Main practice screen implementing PRD Section 3, PRA-01..04, ANA-04,
//! SCO-01, and HIS-01.

use chrono::Utc;
use egui::Ui;
use rusty_voice_audio::{AudioCommand, MicStatus};
use rusty_voice_library::PracticePreset;
use rusty_voice_scoring::{Difficulty, midi_to_note_name};
use rusty_voice_transport::{LoopRegion, PracticeMode};
use uuid::Uuid;

use crate::app::{ActiveTab, RustyVoiceApp};
use crate::piano_roll::{draw_piano_roll, draw_song_overview, update_vertical_scale_for_rest};

pub fn show_practice_view(app: &mut RustyVoiceApp, ui: &mut Ui) {
    let Some(track) = app.loaded_track.clone() else {
        ui.centered_and_justified(|ui| {
            ui.vertical_centered(|ui| {
                ui.heading("No Track Loaded");
                ui.label("Select a track in the Library to start practising.");
                if ui.button("Go to Library").clicked() {
                    app.active_tab = ActiveTab::Library;
                    app.sync_mic_lifecycle();
                }
            });
        });
        return;
    };

    // Header strip (PRD Section 3)
    ui.horizontal_wrapped(|ui| {
        ui.strong(&track.title);
        ui.weak(&track.artist);
        ui.separator();
        ui.label(format!(
            "{} / {}",
            fmt_mmss(app.telemetry.position_sec),
            fmt_mmss(app.telemetry.duration_sec)
        ));
        ui.separator();
        ui.label(format!("Key: {:+} st", app.telemetry.semitone_shift));
        ui.separator();
        ui.label(format!("Out: {}", app.telemetry.output_device_name));
        if app.telemetry.count_in_active {
            ui.colored_label(egui::Color32::from_rgb(248, 212, 92), "COUNT-IN…");
        }
        if app.telemetry.input_clipped {
            ui.colored_label(egui::Color32::from_rgb(255, 80, 80), "CLIPPING!");
        }
    });

    // Microphone denial recovery banner (AUD-02)
    if let MicStatus::Denied { reason } = &app.telemetry.mic_status {
        ui.horizontal(|ui| {
            ui.colored_label(
                egui::Color32::from_rgb(245, 130, 100),
                format!("Microphone unavailable (playback & melody review still work): {reason}"),
            );
            if ui.button("Retry Mic").clicked() {
                app.audio.send(AudioCommand::StartMicCapture);
            }
        });
    }

    // Playback leakage warning banner (Section 6)
    if app.playback_leakage_warning {
        ui.horizontal(|ui| {
            ui.colored_label(
                egui::Color32::from_rgb(245, 195, 85),
                "Playback leakage detected in microphone during listen-only test. Use headphones for accurate scoring.",
            );
            if ui.small_button("Dismiss").clicked() {
                app.playback_leakage_warning = false;
            }
        });
    }

    ui.separator();

    // Update auto-fit vertical range during rests (kept stable during active phrases).
    let comfortable_range = app.active_profile().and_then(|p| p.comfortable_range);
    let notes_snapshot = app.active_notes().to_vec();
    update_vertical_scale_for_rest(
        &mut app.piano_roll,
        &notes_snapshot,
        app.telemetry.position_sec,
        app.telemetry.semitone_shift,
    );

    // Main Horizontal Scrolling Piano Roll (Section 3)
    let roll_height = (ui.available_height() * 0.48).clamp(240.0, 420.0);
    let roll_actions = draw_piano_roll(
        ui,
        &mut app.piano_roll,
        &notes_snapshot,
        &app.loaded_raw_contour,
        &app.live_trace,
        app.telemetry.position_sec,
        app.telemetry.semitone_shift,
        app.difficulty,
        comfortable_range,
        app.active_loop,
        roll_height,
    );

    if let Some(note_id) = roll_actions.clicked_note_id
        && let Some(note) = notes_snapshot.iter().find(|n| n.id == note_id)
    {
        let shifted = note.shifted_midi(app.telemetry.semitone_shift);
        app.audio.send(AudioCommand::TriggerReferenceTone {
            midi: shifted,
            duration_sec: 0.75,
        });
    }

    ui.add_space(4.0);

    // Whole-Song Overview Bar (click to seek, drag to set A–B loop)
    let overview_actions = draw_song_overview(
        ui,
        &notes_snapshot,
        app.telemetry.duration_sec,
        app.telemetry.position_sec,
        app.telemetry.semitone_shift,
        comfortable_range,
        app.active_loop,
        app.piano_roll.high_contrast,
        &mut app.overview_drag_anchor,
    );
    if let Some(sec) = overview_actions.seek_to_sec {
        app.audio.send(AudioCommand::SeekSeconds(sec));
    }
    if let Some((a, b)) = overview_actions.new_loop_sec {
        let region = LoopRegion::from_seconds(a, b, track.sample_rate_hz, true);
        app.active_loop = Some(region);
        app.audio.send(AudioCommand::SetLoopRegion(Some(region)));
    }

    ui.add_space(4.0);

    // Transport, Key Shift, Mode & Mix Controls (PRA-01..04)
    ui.horizontal_wrapped(|ui| {
        if app.telemetry.playing {
            if ui.button("⏸ Pause (Space)").clicked() {
                app.audio.send(AudioCommand::Pause);
                app.finalize_pass_score(true);
            }
        } else if ui.button("▶ Play (Space)").clicked() {
            app.audio.send(AudioCommand::Play);
        }

        if ui.button("↺ Restart Phrase (R)").clicked() {
            app.audio.send(AudioCommand::RestartPhrase);
        }

        // Loop toggle & clear
        let loop_on = app.active_loop.is_some_and(|l| l.enabled);
        if ui
            .selectable_label(
                loop_on,
                if loop_on {
                    "Loop A–B: ON"
                } else {
                    "Loop A–B: OFF"
                },
            )
            .clicked()
        {
            if let Some(mut l) = app.active_loop {
                l.enabled = !l.enabled;
                app.active_loop = Some(l);
                app.audio.send(AudioCommand::SetLoopRegion(Some(l)));
            } else {
                let start = app.telemetry.position_sec;
                let end = (start + 8.0).min(app.telemetry.duration_sec.max(start + 1.0));
                let l = LoopRegion::from_seconds(start, end, track.sample_rate_hz, true);
                app.active_loop = Some(l);
                app.audio.send(AudioCommand::SetLoopRegion(Some(l)));
            }
        }
        if app.active_loop.is_some() && ui.small_button("Clear Loop").clicked() {
            app.active_loop = None;
            app.audio.send(AudioCommand::SetLoopRegion(None));
        }

        if ui
            .checkbox(&mut app.count_in_enabled, "2s Count-In")
            .changed()
        {
            app.audio
                .send(AudioCommand::SetCountIn(app.count_in_enabled));
        }

        ui.separator();

        // Key shift ±6 semitones (PRA-03)
        ui.label("Key:");
        if ui.small_button("−").clicked() {
            let next = (app.telemetry.semitone_shift - 1).max(-6);
            app.audio.send(AudioCommand::SetSemitoneShift(next));
        }
        ui.strong(format!("{:+} st", app.telemetry.semitone_shift));
        if ui.small_button("+").clicked() {
            let next = (app.telemetry.semitone_shift + 1).min(6);
            app.audio.send(AudioCommand::SetSemitoneShift(next));
        }
        if app.telemetry.semitone_shift != 0 && ui.small_button("0").clicked() {
            app.audio.send(AudioCommand::SetSemitoneShift(0));
        }

        ui.separator();

        // Mode selector (PRA-02)
        let mut mode = app.telemetry.mode;
        let prev_mode = mode;
        ui.selectable_value(&mut mode, PracticeMode::ListenOnly, "Listen");
        ui.selectable_value(&mut mode, PracticeMode::SingAlong, "Sing Along");
        ui.add_enabled_ui(app.loaded_has_stems, |ui| {
            ui.selectable_value(&mut mode, PracticeMode::ReducedVocal, "Reduced Vocal");
        });
        if mode != prev_mode {
            app.audio.send(AudioCommand::SetMode(mode));
            app.telemetry.mode = mode;
            app.sync_mic_lifecycle();
        }

        // Guide vocal level control (PRA-02)
        if app.loaded_has_stems {
            let mut gl = app.telemetry.guide_vocal_level;
            if ui
                .add(egui::Slider::new(&mut gl, 0.0..=1.0).text("Guide Vocal"))
                .changed()
            {
                app.audio.send(AudioCommand::SetGuideVocalLevel(gl));
            }
        } else {
            ui.weak("(No separated stems — original playback active)");
        }

        ui.separator();

        // Volume
        let mut vol = app.telemetry.master_volume;
        if ui
            .add(egui::Slider::new(&mut vol, 0.0..=1.2).text("Vol"))
            .changed()
        {
            app.audio.send(AudioCommand::SetMasterVolume(vol));
        }
    });

    // Second utility bar: Difficulty, Zoom/Lock, Contour Overlay, Loop Presets, Melody Editor toggle
    ui.horizontal_wrapped(|ui| {
        ui.label("Tolerance:");
        egui::ComboBox::from_id_salt("practice_diff")
            .selected_text(app.difficulty.label())
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut app.difficulty,
                    Difficulty::Beginner,
                    Difficulty::Beginner.label(),
                );
                ui.selectable_value(
                    &mut app.difficulty,
                    Difficulty::Standard,
                    Difficulty::Standard.label(),
                );
                ui.selectable_value(
                    &mut app.difficulty,
                    Difficulty::Advanced,
                    Difficulty::Advanced.label(),
                );
            });

        ui.separator();
        ui.add(egui::Slider::new(&mut app.piano_roll.span_sec, 4.0..=20.0).text("Span (s)"));
        ui.checkbox(&mut app.piano_roll.vertical_locked, "Lock Pitch Scale");
        ui.checkbox(&mut app.piano_roll.show_raw_contour, "Vibrato Contour");
        ui.add(egui::Slider::new(&mut app.piano_roll.label_scale, 0.85..=1.5).text("Label Size"));

        ui.separator();
        ui.toggle_value(&mut app.show_melody_editor, "Edit Melody (ANA-04)");

        // Save loop & key preset (PRA-04 / Core Journey 1 & 2)
        ui.separator();
        ui.add(
            egui::TextEdit::singleline(&mut app.loop_preset_name)
                .desired_width(110.0)
                .hint_text("Loop name"),
        );
        if ui.button("Save Loop / Key").clicked() {
            let preset = PracticePreset {
                id: Uuid::new_v4().to_string(),
                profile_id: app.active_profile_id.clone(),
                track_id: track.id.clone(),
                name: if app.loop_preset_name.trim().is_empty() {
                    "Saved Loop".into()
                } else {
                    app.loop_preset_name.trim().to_string()
                },
                loop_start_frame: app.active_loop.map(|l| l.start_frame),
                loop_end_frame: app.active_loop.map(|l| l.end_frame),
                loop_sample_rate_hz: track.sample_rate_hz,
                loop_enabled: app.active_loop.is_some_and(|l| l.enabled),
                semitone_shift: app.telemetry.semitone_shift,
                guide_level: app.telemetry.guide_vocal_level,
                difficulty: app.difficulty,
                updated_at_utc: Utc::now().to_rfc3339(),
            };
            if app.db.save_preset(&preset).is_ok() {
                app.saved_presets = app
                    .db
                    .list_presets(&app.active_profile_id, &track.id)
                    .unwrap_or_default();
                app.status_banner = Some(format!("Saved preset '{}'.", preset.name));
            }
        }
        if !app.saved_presets.is_empty() {
            egui::ComboBox::from_id_salt("load_preset_combo")
                .selected_text("Load Preset…")
                .show_ui(ui, |ui| {
                    let presets = app.saved_presets.clone();
                    for p in presets {
                        if ui
                            .selectable_label(
                                false,
                                format!("{} ({:+} st)", p.name, p.semitone_shift),
                            )
                            .clicked()
                        {
                            app.difficulty = p.difficulty;
                            app.audio
                                .send(AudioCommand::SetSemitoneShift(p.semitone_shift));
                            app.audio
                                .send(AudioCommand::SetGuideVocalLevel(p.guide_level));
                            if let (Some(a), Some(b)) = (p.loop_start_frame, p.loop_end_frame) {
                                let l = LoopRegion {
                                    start_frame: a,
                                    end_frame: b,
                                    sample_rate_hz: p.loop_sample_rate_hz,
                                    enabled: p.loop_enabled,
                                };
                                app.active_loop = Some(l);
                                app.audio.send(AudioCommand::SetLoopRegion(Some(l)));
                                app.audio.send(AudioCommand::SeekSeconds(l.start_sec()));
                            }
                        }
                    }
                });
        }
    });

    ui.separator();

    // Bottom split: Melody Editor (if open) OR Phrase Summary + Like-for-like Attempt History
    ui.columns(2, |cols| {
        if app.show_melody_editor {
            show_melody_editor_panel(app, &mut cols[0], track.sample_rate_hz);
        } else {
            show_phrase_summary_panel(app, &mut cols[0], track.sample_rate_hz);
        }
        show_attempt_history_panel(app, &mut cols[1]);
    });
}

fn show_melody_editor_panel(app: &mut RustyVoiceApp, ui: &mut Ui, sr: u32) {
    ui.heading("Melody Editor (ANA-04)");
    ui.horizontal_wrapped(|ui| {
        if app.loaded_has_stems
            && ui
                .checkbox(
                    &mut app.audition_vocal_only,
                    "Audition Estimated Vocal Only",
                )
                .changed()
        {
            app.audio
                .send(AudioCommand::SetAuditionVocalOnly(app.audition_vocal_only));
        }

        if let Some(ed) = app.melody_editor.as_mut() {
            if ui
                .add_enabled(ed.can_undo(), egui::Button::new("Undo"))
                .clicked()
            {
                ed.undo();
            }
            if ui
                .add_enabled(ed.can_redo(), egui::Button::new("Redo"))
                .clicked()
            {
                ed.redo();
            }
            if ui.button("Reset to Auto").clicked() {
                ed.reset_to_automatic();
            }
        }
        if ui.button("Save Revision").clicked() {
            app.save_current_melody_revision();
        }
    });

    if let Some(note_id) = app.piano_roll.selected_note_id {
        if let Some(note) = app.active_notes().iter().find(|n| n.id == note_id).cloned() {
            ui.label(format!(
                "Selected Note #{}: {} ({:.2}s – {:.2}s, {:?})",
                note.id,
                midi_to_note_name(note.midi_center),
                note.start_sec,
                note.end_sec,
                note.confidence
            ));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Pitch −1 st").clicked()
                    && let Some(ed) = app.melody_editor.as_mut()
                {
                    ed.move_note_pitch(note.id, note.midi_center - 1.0);
                }
                if ui.button("Pitch +1 st").clicked()
                    && let Some(ed) = app.melody_editor.as_mut()
                {
                    ed.move_note_pitch(note.id, note.midi_center + 1.0);
                }
                if ui.button("Start −0.1s").clicked()
                    && let Some(ed) = app.melody_editor.as_mut()
                {
                    ed.adjust_note_bounds(note.id, (note.start_sec - 0.1).max(0.0), note.end_sec);
                }
                if ui.button("End +0.1s").clicked()
                    && let Some(ed) = app.melody_editor.as_mut()
                {
                    ed.adjust_note_bounds(note.id, note.start_sec, note.end_sec + 0.1);
                }
                if ui.button("Approve Reliable").clicked()
                    && let Some(ed) = app.melody_editor.as_mut()
                {
                    ed.approve_note(note.id);
                }
                let excl_lbl = if note.excluded {
                    "Include Target"
                } else {
                    "Mark Accompaniment"
                };
                if ui.button(excl_lbl).clicked()
                    && let Some(ed) = app.melody_editor.as_mut()
                {
                    ed.set_excluded(note.id, !note.excluded);
                }
                if ui.button("Delete Note").clicked()
                    && let Some(ed) = app.melody_editor.as_mut()
                {
                    ed.delete_note(note.id);
                    app.piano_roll.selected_note_id = None;
                }
            });
        }
    } else {
        ui.weak("Click any target bar (or striped uncertain note) on the piano roll to edit it.");
    }

    if ui.button("Insert Note at Playhead (A3, 1.0s)").clicked() {
        let start = app.telemetry.position_sec;
        if let Some(ed) = app.melody_editor.as_mut()
            && let Some(new_id) = ed.insert_note(start, start + 1.0, sr, 57.0)
        {
            app.piano_roll.selected_note_id = Some(new_id);
        }
    }
}

fn show_phrase_summary_panel(app: &mut RustyVoiceApp, ui: &mut Ui, sr: u32) {
    ui.heading("Phrase Summary & Coaching (SCO-01)");
    if let Some(sum) = app.last_score_summary.clone() {
        if sum.unscored {
            ui.colored_label(
                egui::Color32::from_rgb(240, 180, 90),
                "Unscored session (microphone unavailable/denied).",
            );
            return;
        }
        if sum.incomplete {
            ui.colored_label(
                egui::Color32::from_rgb(245, 130, 100),
                "Attempt interrupted (incomplete).",
            );
        }
        let acc = sum
            .pitch_accuracy
            .map_or_else(|| "Unavailable".into(), |v| format!("{:.0}%", v * 100.0));
        let cov = sum
            .coverage
            .map_or_else(|| "Unavailable".into(), |v| format!("{:.0}%", v * 100.0));
        let overall = sum
            .overall_score
            .map_or_else(|| "Unavailable".into(), |v| format!("{v:.0}/100"));
        let bias = sum.median_cents_bias.map_or_else(
            || "—".into(),
            |b| {
                if b < -1.0 {
                    format!("{:.0}¢ flat", b.abs())
                } else if b > 1.0 {
                    format!("{:.0}¢ sharp", b)
                } else {
                    "Centered".into()
                }
            },
        );

        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("Overall: {overall}"));
            ui.separator();
            ui.label(format!("Accuracy: {acc}"));
            ui.separator();
            ui.label(format!("Coverage: {cov}"));
            ui.separator();
            ui.label(format!("Bias: {bias}"));
        });

        if let Some((s, e)) = sum.strongest_phrase_sec {
            ui.label(format!(
                "Strongest passage: {} – {}",
                fmt_mmss(s),
                fmt_mmss(e)
            ));
        }

        if let Some(coach) = &sum.largest_repeatable_error {
            ui.colored_label(egui::Color32::from_rgb(248, 212, 92), &coach.message);
            if ui.button("↺ Retry Problem Passage").clicked() {
                let start = (coach.replay_sec - 1.5).max(0.0);
                let end = (coach.replay_sec + 4.5).min(app.telemetry.duration_sec.max(start + 2.0));
                let l = LoopRegion::from_seconds(start, end, sr, true);
                app.active_loop = Some(l);
                app.audio.send(AudioCommand::SetLoopRegion(Some(l)));
                app.audio.send(AudioCommand::RestartPhrase);
            }
        } else if !sum.missed_notes.is_empty() {
            let first = &sum.missed_notes[0];
            ui.label(format!(
                "Missed note: {} at {} (click Retry to loop it).",
                first.target_name,
                fmt_mmss(first.start_sec)
            ));
            if ui.button("↺ Retry Missed Note").clicked() {
                let start = (first.start_sec - 1.5).max(0.0);
                let end = (first.end_sec + 2.0).min(app.telemetry.duration_sec.max(start + 2.0));
                let l = LoopRegion::from_seconds(start, end, sr, true);
                app.active_loop = Some(l);
                app.audio.send(AudioCommand::SetLoopRegion(Some(l)));
                app.audio.send(AudioCommand::RestartPhrase);
            }
        }
    } else {
        ui.weak("Sing a phrase or complete a loop pass to see accuracy, coverage, bias, and repeatable coaching tips.");
    }
}

fn show_attempt_history_panel(app: &mut RustyVoiceApp, ui: &mut Ui) {
    ui.heading("Like-for-Like Attempt Comparison (HIS-01)");
    let shift = app.telemetry.semitone_shift;
    let diff = app.difficulty;
    let matching: Vec<_> = app
        .track_attempts
        .iter()
        .filter(|a| a.semitone_shift == shift && a.difficulty == diff)
        .collect();

    if matching.is_empty() {
        ui.weak(format!(
            "No saved attempts yet at {:+} st / {}.",
            shift,
            diff.label()
        ));
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("attempts_scroll")
        .max_height(150.0)
        .show(ui, |ui| {
            for (idx, att) in matching.iter().enumerate() {
                let overall = att
                    .summary
                    .overall_score
                    .map_or_else(|| "—".into(), |v| format!("{v:.0}/100"));
                let acc = att
                    .summary
                    .pitch_accuracy
                    .map_or_else(|| "—".into(), |v| format!("{:.0}%", v * 100.0));
                let cov = att
                    .summary
                    .coverage
                    .map_or_else(|| "—".into(), |v| format!("{:.0}%", v * 100.0));
                let rev_short = &att.melody_revision_id[..att.melody_revision_id.len().min(6)];
                ui.label(format!(
                    "#{}: Overall {} · Acc {} · Cov {} · {} · rev {}",
                    matching.len() - idx,
                    overall,
                    acc,
                    cov,
                    att.completion_status,
                    rev_short
                ));
            }
        });
}

fn fmt_mmss(sec: f64) -> String {
    let s = sec.max(0.0).floor() as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}
