//! Main practice screen implementing PRD Section 3, PRA-01..04, ANA-04,
//! SCO-01, and HIS-01.

use egui::Ui;
use rusty_voice_audio::MicStatus;
use rusty_voice_scoring::{
    Difficulty, MAX_OCTAVE_SHIFT, MIN_OCTAVE_SHIFT, TempoLadder, history_timing_suffix,
    midi_to_note_name, octave_context_suffix, octave_readout, pitch_trend_readout,
    range_fit_readout, tempo_reached_readout, timing_readout, timing_trend_readout,
};
use rusty_voice_transport::{LoopRegion, MAX_PLAYBACK_SPEED, MIN_PLAYBACK_SPEED, PracticeMode};

use crate::controller::{ActiveTab, AppController, TAKES_NOTICE};
use crate::piano_roll::{draw_piano_roll, draw_song_overview, update_vertical_scale_for_rest};

pub fn show_practice_view(ctrl: &mut AppController, ui: &mut Ui) {
    let Some(track) = ctrl.loaded_track.clone() else {
        ui.centered_and_justified(|ui| {
            ui.vertical_centered(|ui| {
                ui.heading("No Track Loaded");
                ui.label("Select a track in the Library to start practising.");
                if ui.button("Go to Library").clicked() {
                    ctrl.set_active_tab(ActiveTab::Library);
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
            fmt_mmss(ctrl.telemetry.position_sec),
            fmt_mmss(ctrl.telemetry.duration_sec)
        ));
        ui.separator();
        ui.label(format!("Key: {:+} st", ctrl.telemetry.semitone_shift));
        ui.separator();
        ui.label(format!("Speed: {:.0}%", ctrl.playback_speed * 100.0));
        ui.separator();
        ui.label(format!("Out: {}", ctrl.telemetry.output_device_name));
        if ctrl.telemetry.count_in_active {
            ui.colored_label(egui::Color32::from_rgb(248, 212, 92), "COUNT-IN…");
        }
        if ctrl.telemetry.input_clipped {
            ui.colored_label(egui::Color32::from_rgb(255, 80, 80), "CLIPPING!");
        }
    });

    // Microphone denial recovery banner (AUD-02)
    if let MicStatus::Denied { reason } = ctrl.telemetry.mic_status.clone() {
        ui.horizontal(|ui| {
            ui.colored_label(
                egui::Color32::from_rgb(245, 130, 100),
                format!("Microphone unavailable (playback & melody review still work): {reason}"),
            );
            if ui.button("Retry Mic").clicked() {
                ctrl.retry_mic_access();
            }
        });
    }

    // Playback leakage warning banner (Section 6)
    if ctrl.playback_leakage_warning {
        ui.horizontal(|ui| {
            ui.colored_label(
                egui::Color32::from_rgb(245, 195, 85),
                "Playback leakage detected in microphone during listen-only test. Use headphones for accurate scoring.",
            );
            if ui.small_button("Dismiss").clicked() {
                ctrl.playback_leakage_warning = false;
            }
        });
    }

    ui.separator();

    // Update auto-fit vertical range during rests (kept stable during active phrases).
    let comfortable_range = ctrl.active_profile().and_then(|p| p.comfortable_range);
    let notes_snapshot = ctrl.active_notes().to_vec();
    // Targets follow the key and the practised octave; playback follows the key only (Plan 11).
    let target_shift = ctrl.target_shift();
    update_vertical_scale_for_rest(
        &mut ctrl.piano_roll,
        &notes_snapshot,
        ctrl.telemetry.position_sec,
        target_shift,
    );

    // Main Horizontal Scrolling Piano Roll (Section 3)
    let roll_height = (ui.available_height() * 0.48).clamp(240.0, 420.0);
    let roll_actions = draw_piano_roll(
        ui,
        &mut ctrl.piano_roll,
        &notes_snapshot,
        &ctrl.loaded_raw_contour,
        &ctrl.live_trace,
        ctrl.telemetry.position_sec,
        target_shift,
        ctrl.difficulty,
        comfortable_range,
        ctrl.active_loop,
        roll_height,
    );

    if let Some(note_id) = roll_actions.clicked_note_id
        && let Some(note) = notes_snapshot.iter().find(|n| n.id == note_id)
    {
        let shifted = note.shifted_midi(target_shift);
        ctrl.trigger_reference_tone(shifted, 0.75);
    }

    ui.add_space(4.0);

    // Whole-Song Overview Bar (click to seek, drag to set A–B loop)
    let overview_actions = draw_song_overview(
        ui,
        &notes_snapshot,
        ctrl.telemetry.duration_sec,
        ctrl.telemetry.position_sec,
        target_shift,
        comfortable_range,
        ctrl.active_loop,
        ctrl.piano_roll.high_contrast,
        &mut ctrl.overview_drag_anchor,
    );
    if let Some(sec) = overview_actions.seek_to_sec {
        ctrl.seek_seconds(sec);
    }
    if let Some((a, b)) = overview_actions.new_loop_sec {
        let region = LoopRegion::from_seconds(a, b, track.sample_rate_hz, true);
        ctrl.set_loop_region(Some(region));
    }

    ui.add_space(4.0);

    // Transport, Key Shift, Mode & Mix Controls (PRA-01..04)
    ui.horizontal_wrapped(|ui| {
        if ctrl.telemetry.playing {
            if ui.button("⏸ Pause (Space)").clicked() {
                ctrl.pause();
            }
        } else if ui.button("▶ Play (Space)").clicked() {
            ctrl.play();
        }

        if ui.button("↺ Restart Phrase (R)").clicked() {
            ctrl.restart_phrase();
        }

        // Loop toggle & clear
        let loop_on = ctrl.active_loop.is_some_and(|l| l.enabled);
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
            ctrl.toggle_loop();
        }
        if ctrl.active_loop.is_some() && ui.small_button("Clear Loop").clicked() {
            ctrl.set_loop_region(None);
        }

        let mut count_in = ctrl.count_in_enabled;
        if ui.checkbox(&mut count_in, "2s Count-In").changed() {
            ctrl.set_count_in_enabled(count_in);
        }

        ui.separator();

        // Key shift ±6 semitones (PRA-03)
        ui.label("Key:");
        if ui.small_button("−").clicked() {
            ctrl.set_semitone_shift(ctrl.telemetry.semitone_shift - 1);
        }
        ui.strong(format!("{:+} st", ctrl.telemetry.semitone_shift));
        if ui.small_button("+").clicked() {
            ctrl.set_semitone_shift(ctrl.telemetry.semitone_shift + 1);
        }
        if ctrl.telemetry.semitone_shift != 0 && ui.small_button("0").clicked() {
            ctrl.set_semitone_shift(0);
        }

        ui.separator();

        // Practised octave (PRD P1, Plan 11): moves the targets, never the playback.
        let octave = ctrl.octave_shift;
        if ui
            .add_enabled(
                octave > MIN_OCTAVE_SHIFT,
                egui::Button::new("Octave Down").small(),
            )
            .clicked()
        {
            ctrl.set_octave_shift(octave - 1);
        }
        ui.strong(octave_readout(ctrl.octave_shift));
        if ui
            .add_enabled(
                octave < MAX_OCTAVE_SHIFT,
                egui::Button::new("Octave Up").small(),
            )
            .clicked()
        {
            ctrl.set_octave_shift(octave + 1);
        }
        if let Some(fit) = ctrl.practice_range_fit() {
            ui.label(range_fit_readout(&fit));
        }

        ui.separator();

        // Pitch-preserving playback speed, 50–100% in 5% steps (PRD P1, Plan 8)
        ui.label("Speed:");
        let speed = ctrl.playback_speed;
        if ui
            .add_enabled(
                speed > MIN_PLAYBACK_SPEED + 1e-9,
                egui::Button::new("Slower").small(),
            )
            .clicked()
        {
            ctrl.set_playback_speed(speed - 0.05);
        }
        if ui
            .add_enabled(
                speed < MAX_PLAYBACK_SPEED - 1e-9,
                egui::Button::new("Faster").small(),
            )
            .clicked()
        {
            ctrl.set_playback_speed(speed + 0.05);
        }
        let mut progressive = ctrl.progressive_tempo;
        if ui.checkbox(&mut progressive, "Progressive Tempo").changed() {
            ctrl.set_progressive_tempo(progressive);
        }

        ui.separator();

        // Mode selector (PRA-02)
        let mut mode = ctrl.telemetry.mode;
        let prev_mode = mode;
        ui.selectable_value(&mut mode, PracticeMode::ListenOnly, "Listen");
        ui.selectable_value(&mut mode, PracticeMode::SingAlong, "Sing Along");
        ui.add_enabled_ui(ctrl.loaded_has_stems, |ui| {
            ui.selectable_value(&mut mode, PracticeMode::ReducedVocal, "Reduced Vocal");
        });
        if mode != prev_mode {
            ctrl.set_practice_mode(mode);
        }

        // Guide vocal level control (PRA-02)
        if ctrl.loaded_has_stems {
            let mut gl = ctrl.telemetry.guide_vocal_level;
            if ui
                .add(egui::Slider::new(&mut gl, 0.0..=1.0).text("Guide Vocal"))
                .changed()
            {
                ctrl.set_guide_vocal_level(gl);
            }
        } else {
            ui.weak("(No separated stems — original playback active)");
        }

        ui.separator();

        // Volume
        let mut vol = ctrl.telemetry.master_volume;
        if ui
            .add(egui::Slider::new(&mut vol, 0.0..=1.2).text("Vol"))
            .changed()
        {
            ctrl.set_master_volume(vol);
        }
    });

    // Second utility bar: Difficulty, Zoom/Lock, Contour Overlay, Loop Presets, Melody Editor toggle
    ui.horizontal_wrapped(|ui| {
        ui.label("Tolerance:");
        egui::ComboBox::from_id_salt("practice_diff")
            .selected_text(ctrl.difficulty.label())
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut ctrl.difficulty,
                    Difficulty::Beginner,
                    Difficulty::Beginner.label(),
                );
                ui.selectable_value(
                    &mut ctrl.difficulty,
                    Difficulty::Standard,
                    Difficulty::Standard.label(),
                );
                ui.selectable_value(
                    &mut ctrl.difficulty,
                    Difficulty::Advanced,
                    Difficulty::Advanced.label(),
                );
            });

        ui.separator();
        ui.add(egui::Slider::new(&mut ctrl.piano_roll.span_sec, 4.0..=20.0).text("Span (s)"));
        ui.checkbox(&mut ctrl.piano_roll.vertical_locked, "Lock Pitch Scale");
        ui.checkbox(&mut ctrl.piano_roll.show_raw_contour, "Vibrato Contour");
        if ui
            .add(egui::Slider::new(&mut ctrl.piano_roll.label_scale, 0.85..=1.5).text("Label Size"))
            .changed()
        {
            ctrl.save_ui_preferences();
        }

        ui.separator();
        ui.toggle_value(&mut ctrl.show_melody_editor, "Edit Melody (ANA-04)");

        // Save loop & key preset (PRA-04 / Core Journey 1 & 2)
        ui.separator();
        let loop_name_label = ui.label("Loop name");
        ui.add(
            egui::TextEdit::singleline(&mut ctrl.loop_preset_name)
                .desired_width(110.0)
                .hint_text("Loop name"),
        )
        .labelled_by(loop_name_label.id);
        if ui.button("Save Loop / Key").clicked() {
            ctrl.save_current_preset();
        }
        if !ctrl.saved_presets.is_empty() {
            egui::ComboBox::from_id_salt("load_preset_combo")
                .selected_text("Load Preset…")
                .show_ui(ui, |ui| {
                    let presets = ctrl.saved_presets.clone();
                    for p in presets {
                        if ui
                            .selectable_label(
                                false,
                                format!("{} ({:+} st)", p.name, p.semitone_shift),
                            )
                            .clicked()
                        {
                            ctrl.apply_preset(&p);
                        }
                    }
                });
        }
        if let Some(notice) = ctrl.unreadable_presets_readout() {
            ui.label(notice);
            if ui.button("Delete Unreadable Presets").clicked() {
                ctrl.request_delete_unreadable_presets();
            }
        }
    });

    ui.separator();

    // Keyboard-operable accessible note & phrase list alongside custom piano-roll canvas (Plan 4 Slice 4).
    if !notes_snapshot.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Target Notes:");
            for note in notes_snapshot.iter().take(16) {
                let shifted = note.shifted_midi(target_shift);
                let name = midi_to_note_name(shifted);
                let status_suffix = if note.excluded {
                    " (excluded)"
                } else if note.confidence == rusty_voice_scoring::ConfidenceClass::Ambiguous
                    && !note.user_approved
                {
                    " (uncertain)"
                } else {
                    ""
                };
                let label = format!(
                    "Note #{} {} @ {}{status_suffix}",
                    note.id,
                    name,
                    fmt_mmss(note.start_sec)
                );
                let selected = ctrl.piano_roll.selected_note_id == Some(note.id);
                if ui.selectable_label(selected, label).clicked() {
                    ctrl.piano_roll.selected_note_id = Some(note.id);
                    ctrl.trigger_reference_tone(shifted, 0.75);
                }
            }
        });
        ui.separator();
    }

    // Bottom split: Melody Editor (if open) OR Phrase Summary + Like-for-like Attempt History
    ui.columns(2, |cols| {
        if ctrl.show_melody_editor {
            show_melody_editor_panel(ctrl, &mut cols[0], track.sample_rate_hz);
        } else {
            show_phrase_summary_panel(ctrl, &mut cols[0]);
        }
        show_attempt_history_panel(ctrl, &mut cols[1]);
    });
}

fn show_melody_editor_panel(ctrl: &mut AppController, ui: &mut Ui, sr: u32) {
    ui.heading("Melody Editor (ANA-04)");
    let no_reset = ctrl.reset_unavailable_reason();
    ui.horizontal_wrapped(|ui| {
        if ctrl.loaded_has_stems {
            let mut audition = ctrl.audition_vocal_only;
            if ui
                .checkbox(&mut audition, "Audition Estimated Vocal Only")
                .changed()
            {
                ctrl.set_audition_vocal_only(audition);
            }
        }

        if let Some(ed) = ctrl.melody_editor.as_mut() {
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
            if ui
                .add_enabled(no_reset.is_none(), egui::Button::new("Reset to Auto"))
                .clicked()
            {
                ed.reset_to_automatic();
            }
        }
        if ui.button("Save Revision").clicked() {
            ctrl.save_current_melody_revision();
        }
    });
    if let Some(reason) = no_reset {
        ui.weak(reason);
    }
    show_midi_controls(ctrl, ui);

    if let Some(note_id) = ctrl.piano_roll.selected_note_id {
        if let Some(note) = ctrl
            .active_notes()
            .iter()
            .find(|n| n.id == note_id)
            .cloned()
        {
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
                    && let Some(ed) = ctrl.melody_editor.as_mut()
                {
                    ed.move_note_pitch(note.id, note.midi_center - 1.0);
                }
                if ui.button("Pitch +1 st").clicked()
                    && let Some(ed) = ctrl.melody_editor.as_mut()
                {
                    ed.move_note_pitch(note.id, note.midi_center + 1.0);
                }
                if ui.button("Start −0.1s").clicked()
                    && let Some(ed) = ctrl.melody_editor.as_mut()
                {
                    ed.adjust_note_bounds(note.id, (note.start_sec - 0.1).max(0.0), note.end_sec);
                }
                if ui.button("End +0.1s").clicked()
                    && let Some(ed) = ctrl.melody_editor.as_mut()
                {
                    ed.adjust_note_bounds(note.id, note.start_sec, note.end_sec + 0.1);
                }
                if ui.button("Approve Reliable").clicked()
                    && let Some(ed) = ctrl.melody_editor.as_mut()
                {
                    ed.approve_note(note.id);
                }
                let excl_lbl = if note.excluded {
                    "Include Target"
                } else {
                    "Mark Accompaniment"
                };
                if ui.button(excl_lbl).clicked()
                    && let Some(ed) = ctrl.melody_editor.as_mut()
                {
                    ed.set_excluded(note.id, !note.excluded);
                }
                if ui.button("Delete Note").clicked()
                    && let Some(ed) = ctrl.melody_editor.as_mut()
                {
                    ed.delete_note(note.id);
                    ctrl.piano_roll.selected_note_id = None;
                }
            });
        }
    } else {
        ui.weak("Click any target bar (or striped uncertain note) on the piano roll to edit it.");
    }

    if ui.button("Insert Note at Playhead (A3, 1.0s)").clicked() {
        let start = ctrl.telemetry.position_sec;
        if let Some(ed) = ctrl.melody_editor.as_mut()
            && let Some(new_id) = ed.insert_note(start, start + 1.0, sr, 57.0)
        {
            ctrl.piano_roll.selected_note_id = Some(new_id);
        }
    }
}

/// MIDI melody import, alignment and export (Plan 13).
fn show_midi_controls(ctrl: &mut AppController, ui: &mut Ui) {
    let unavailable = ctrl.midi_unavailable_reason();
    let has_notes = !ctrl.active_notes().is_empty();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(unavailable.is_none(), egui::Button::new("Import MIDI…"))
            .clicked()
            && let Some(path) = ctrl.file_picker.pick_midi_file()
        {
            ctrl.import_melody_midi(&path);
        }
        if ui
            .add_enabled(unavailable.is_none(), egui::Button::new("Export MIDI…"))
            .clicked()
            && let Some(path) = ctrl
                .file_picker
                .save_midi_file(&ctrl.midi_export_file_name())
        {
            ctrl.export_melody_midi(&path);
        }
        if ui
            .add_enabled(has_notes, egui::Button::new("Start Melody at Playhead"))
            .clicked()
        {
            ctrl.start_melody_at_playhead();
        }
    });
    if let Some(reason) = unavailable {
        ui.weak(reason);
        return;
    }
    if !ctrl.midi_parts.is_empty() {
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Choose the melody:");
            for (i, part) in ctrl.midi_parts.iter().enumerate() {
                if ui
                    .button(format!("Use part {}: {}", i + 1, part.label()))
                    .clicked()
                {
                    chosen = Some(i);
                }
            }
        });
        if let Some(i) = chosen {
            ctrl.use_midi_part(i);
        }
    }
    if let Some(readout) = ctrl.melody_past_end_readout() {
        ui.label(readout);
    }
}

fn show_phrase_summary_panel(ctrl: &mut AppController, ui: &mut Ui) {
    ui.heading("Phrase Summary & Coaching (SCO-01)");
    if let Some(sum) = ctrl.last_score_summary.clone() {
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
        // Entry timing stays a separate line from the pitch figures (Plan 9).
        ui.label(timing_readout(sum.timing.as_ref()));
        if let Some(coach) = sum.timing.as_ref().and_then(|t| t.coaching.as_ref()) {
            ui.label(&coach.message);
        }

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
                ctrl.retry_passage(coach.replay_sec - 1.5, coach.replay_sec + 4.5);
            }
        } else if !sum.missed_notes.is_empty() {
            let first = &sum.missed_notes[0];
            ui.label(format!(
                "Missed note: {} at {} (click Retry to loop it).",
                first.target_name,
                fmt_mmss(first.start_sec)
            ));
            if ui.button("↺ Retry Missed Note").clicked() {
                ctrl.retry_passage(first.start_sec - 1.5, first.end_sec + 2.0);
            }
        }
    } else {
        ui.weak("Sing a phrase or complete a loop pass to see accuracy, coverage, bias, and repeatable coaching tips.");
    }
}

fn show_attempt_history_panel(ctrl: &mut AppController, ui: &mut Ui) {
    ui.heading("Like-for-Like Attempt Comparison (HIS-01)");
    if ctrl.record_takes {
        ui.label(TAKES_NOTICE);
    }
    if ctrl.telemetry.take_playing && ui.button("Stop Take").clicked() {
        ctrl.stop_take();
    }
    if let Some(notice) = ctrl.unreadable_attempts_readout() {
        ui.horizontal_wrapped(|ui| {
            ui.label(notice);
            if ui.button("Delete Unreadable Attempts").clicked() {
                ctrl.request_delete_unreadable_attempts();
            }
        });
    }
    // Progress for this phrase (Plan 10): pitch and timing over like-for-like
    // attempts, tempo over the same phrase at any speed.
    let progress = ctrl.phrase_progress();
    if progress.any_attempts {
        let ladder = TempoLadder::default();
        ui.label(pitch_trend_readout(&progress.pitch));
        ui.label(timing_trend_readout(&progress.timing));
        ui.label(tempo_reached_readout(progress.tempo_reached, &ladder));
    }
    let shift = ctrl.telemetry.semitone_shift;
    let diff = ctrl.difficulty;
    let matching: Vec<_> = ctrl.comparable_attempts().into_iter().cloned().collect();

    if matching.is_empty() {
        ui.weak(format!(
            "No comparable saved attempts yet for this phrase, melody revision, {:+} st{}, and {}.",
            shift,
            octave_context_suffix(ctrl.octave_shift),
            diff.label()
        ));
        return;
    }

    let mut reopen_id: Option<String> = None;
    let mut delete_id: Option<String> = None;
    let mut play_take_id: Option<String> = None;
    let mut delete_take_id: Option<String> = None;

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
                let timing = history_timing_suffix(att.summary.timing.as_ref());
                let rev_short = &att.melody_revision_id[..att.melody_revision_id.len().min(6)];
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "#{}: Overall {} · Acc {} · Cov {}{} · {} · rev {}",
                        matching.len() - idx,
                        overall,
                        acc,
                        cov,
                        timing,
                        att.completion_status,
                        rev_short
                    ));
                    if ui.small_button("Reopen").clicked() {
                        reopen_id = Some(att.id.clone());
                    }
                    if ui.small_button("Delete").clicked() {
                        delete_id = Some(att.id.clone());
                    }
                    if ctrl.has_take(&att.id) {
                        let number = matching.len() - idx;
                        if ui.small_button(format!("Play Take {number}")).clicked() {
                            play_take_id = Some(att.id.clone());
                        }
                        if ui.small_button(format!("Delete Take {number}")).clicked() {
                            delete_take_id = Some(att.id.clone());
                        }
                    }
                });
            }
        });

    if let Some(id) = reopen_id {
        ctrl.reopen_attempt(&id);
    }
    if let Some(id) = delete_id {
        ctrl.request_delete_attempt(&id);
    }
    if let Some(id) = play_take_id {
        ctrl.play_take(&id);
    }
    if let Some(id) = delete_take_id {
        ctrl.request_delete_take(&id);
    }
}

fn fmt_mmss(sec: f64) -> String {
    let s = sec.max(0.0).floor() as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}
