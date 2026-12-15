//! Audio device routing, test tone, live input meter, loopback calibration,
//! opt-in headphone monitoring, cache management, and privacy controls
//! (AUD-01..04, Section 7 & 8).

use egui::Ui;
use rusty_voice_audio::{AudioCommand, MicStatus};
use rusty_voice_scoring::midi_to_note_name;

use crate::app::RustyVoiceApp;

pub fn show_audio_view(app: &mut RustyVoiceApp, ui: &mut Ui) {
    ui.heading("Audio Setup, Timing Calibration & Privacy (AUD-01..04)");
    ui.separator();

    // 1. Device Selection (AUD-01)
    ui.group(|ui| {
        ui.horizontal(|ui| {
            ui.strong("Audio Endpoints");
            if ui.button("Refresh Devices").clicked() {
                app.devices = app.audio.list_devices();
            }
        });

        // Output device
        ui.horizontal_wrapped(|ui| {
            ui.label("Output Device:");
            let out_label = app
                .selected_output_id
                .as_deref()
                .and_then(|id| app.devices.outputs.iter().find(|d| d.id == id))
                .map(|d| d.name.as_str())
                .unwrap_or("System Default Output");
            egui::ComboBox::from_id_salt("out_dev_select")
                .selected_text(out_label)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(app.selected_output_id.is_none(), "System Default Output")
                        .clicked()
                    {
                        app.selected_output_id = None;
                        app.audio
                            .send(AudioCommand::SelectOutputDevice { device_id: None });
                    }
                    for dev in &app.devices.outputs {
                        let sel = app.selected_output_id.as_deref() == Some(dev.id.as_str());
                        let tag = if dev.likely_bluetooth { " [Bluetooth]" } else { "" };
                        if ui
                            .selectable_label(sel, format!("{}{tag} ({} Hz)", dev.name, dev.default_sample_rate_hz))
                            .clicked()
                        {
                            app.selected_output_id = Some(dev.id.clone());
                            app.audio.send(AudioCommand::SelectOutputDevice {
                                device_id: Some(dev.id.clone()),
                            });
                        }
                    }
                });

            if ui.button("🔊 Play Test Tone (440 Hz)").clicked() {
                app.audio.send(AudioCommand::TriggerTestTone);
            }
        });

        if app.telemetry.output_likely_bluetooth {
            ui.colored_label(
                egui::Color32::from_rgb(245, 195, 85),
                "High-latency Bluetooth output detected. Wired headphones are recommended for tightest live pitch response; you may pair a separate USB microphone with Bluetooth playback.",
            );
        }

        // Input device & channel
        ui.horizontal_wrapped(|ui| {
            ui.label("Input Device:");
            let in_dev = app
                .selected_input_id
                .as_deref()
                .and_then(|id| app.devices.inputs.iter().find(|d| d.id == id));
            let in_label = in_dev
                .map(|d| d.name.as_str())
                .unwrap_or("System Default Input");
            let max_channels = in_dev.map_or(2, |d| d.channels.max(1));

            egui::ComboBox::from_id_salt("in_dev_select")
                .selected_text(in_label)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(app.selected_input_id.is_none(), "System Default Input")
                        .clicked()
                    {
                        app.selected_input_id = None;
                        app.selected_input_channel = 0;
                        app.audio.send(AudioCommand::SelectInputDevice {
                            device_id: None,
                            channel: 0,
                        });
                    }
                    for dev in &app.devices.inputs {
                        let sel = app.selected_input_id.as_deref() == Some(dev.id.as_str());
                        if ui
                            .selectable_label(
                                sel,
                                format!("{} ({} ch, {} Hz)", dev.name, dev.channels, dev.default_sample_rate_hz),
                            )
                            .clicked()
                        {
                            app.selected_input_id = Some(dev.id.clone());
                            app.selected_input_channel = 0;
                            app.audio.send(AudioCommand::SelectInputDevice {
                                device_id: Some(dev.id.clone()),
                                channel: 0,
                            });
                        }
                    }
                });

            ui.label("Channel:");
            egui::ComboBox::from_id_salt("in_ch_select")
                .selected_text(format!("Ch {}", app.selected_input_channel + 1))
                .show_ui(ui, |ui| {
                    for ch in 0..max_channels {
                        if ui
                            .selectable_label(app.selected_input_channel == ch, format!("Ch {}", ch + 1))
                            .clicked()
                        {
                            app.selected_input_channel = ch;
                            app.audio.send(AudioCommand::SelectInputDevice {
                                device_id: app.selected_input_id.clone(),
                                channel: ch,
                            });
                        }
                    }
                });
        });

        // Live input meter, clipping indicator & detected note (AUD-01)
        ui.horizontal_wrapped(|ui| {
            ui.label("Input Level:");
            ui.add(
                egui::ProgressBar::new((app.telemetry.input_rms * 4.0).clamp(0.0, 1.0))
                    .desired_width(180.0),
            );
            if app.telemetry.input_clipped {
                ui.colored_label(egui::Color32::from_rgb(255, 80, 80), "CLIPPING");
            } else {
                ui.weak(format!("Peak {:.2}", app.telemetry.input_peak));
            }
            ui.separator();
            let note_str = app
                .telemetry
                .latest_pitch
                .and_then(|p| p.midi.zip(p.freq_hz))
                .map_or_else(
                    || "Detected: —".into(),
                    |(m, hz)| format!("Detected: {} ({hz:.1} Hz)", midi_to_note_name(m)),
                );
            ui.strong(note_str);
        });

        if let MicStatus::Denied { reason } = &app.telemetry.mic_status {
            ui.horizontal(|ui| {
                ui.colored_label(egui::Color32::from_rgb(245, 110, 110), reason);
                if ui.button("Retry Microphone Access").clicked() {
                    app.audio.send(AudioCommand::StartMicCapture);
                }
            });
        }
    });

    ui.separator();

    // 2. Timing Calibration & Monitoring (AUD-03, Section 7)
    ui.group(|ui| {
        ui.strong("Timing Calibration & Monitoring (AUD-03, AUD-04)");
        ui.horizontal_wrapped(|ui| {
            if ui.button("Run Automatic Loopback Calibration").clicked() {
                app.calibration_status_msg =
                    Some("Playing calibration chirp… hold headphone earpiece near mic (or use loopback).".into());
                app.audio.send(AudioCommand::StartLoopbackCalibration);
            }
            ui.label(if app.telemetry.calibrated {
                format!(
                    "Calibrated ({:.1} ms measured)",
                    app.telemetry.measured_offset_ms
                )
            } else {
                "Uncalibrated for current route".into()
            });
        });
        if let Some(msg) = &app.calibration_status_msg {
            ui.weak(msg);
        }

        // Independent manual residual offset (Section 7.3)
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Slider::new(&mut app.manual_offset_ms_ui, -150.0..=150.0)
                        .text("Manual Residual Offset (ms)"),
                )
                .changed()
            {
                app.audio
                    .send(AudioCommand::SetManualOffsetMs(app.manual_offset_ms_ui));
                if let Some(sig) = app.telemetry.route_signature.clone() {
                    let rec = rusty_voice_library::CalibrationRecord {
                        signature: sig,
                        measured_offset_sec: app.telemetry.measured_offset_ms / 1_000.0,
                        manual_offset_sec: app.manual_offset_ms_ui / 1_000.0,
                        calibrated_at_utc: chrono::Utc::now().to_rfc3339(),
                    };
                    let _ = app.db.save_calibration(&rec);
                }
            }
        });

        // Opt-in headphone monitoring (strictly OFF by default, Section 7.4)
        ui.horizontal_wrapped(|ui| {
            let mon_changed = ui
                .checkbox(
                    &mut app.monitoring_enabled_ui,
                    "Opt-in Headphone Monitoring (use headphones only to avoid feedback)",
                )
                .changed();
            let gain_changed = ui
                .add_enabled(
                    app.monitoring_enabled_ui,
                    egui::Slider::new(&mut app.monitoring_gain_ui, 0.0..=1.0).text("Monitor Gain"),
                )
                .changed();
            if mon_changed || gain_changed {
                app.audio.send(AudioCommand::SetMonitoring {
                    enabled: app.monitoring_enabled_ui,
                    gain: app.monitoring_gain_ui,
                });
            }
        });

        ui.horizontal(|ui| {
            ui.weak(format!(
                "Callback health: {} underruns · {} overruns",
                app.telemetry.underrun_count, app.telemetry.overrun_count
            ));
            if ui.small_button("Test Device-Loss Safety (AUD-04)").clicked() {
                app.audio.send(AudioCommand::SimulateDeviceLoss(
                    "Simulated headphone unplug".into(),
                ));
            }
        });
    });

    ui.separator();

    // 3. Local Data, Disposable Cache & Privacy (Section 8)
    ui.group(|ui| {
        ui.strong("Local Data, Disposable Cache & Privacy");
        ui.weak("100% local processing. Original audio files stay read-only. Raw microphone audio is never saved to disk.");

        let used_mb = app.stem_cache.total_bytes() as f64 / (1024.0 * 1024.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Disposable stem cache: {used_mb:.1} MiB"));
            if ui
                .add(egui::Slider::new(&mut app.cache_budget_mb, 64..=4096).text("Budget (MiB)"))
                .changed()
            {
                app.stem_cache
                    .set_budget_bytes(app.cache_budget_mb * 1024 * 1024);
                let _ = app.stem_cache.enforce_budget();
            }
            if ui.button("Clear Disposable Cache").clicked() {
                let removed = app.stem_cache.clear().unwrap_or(0);
                app.status_banner = Some(format!(
                    "Cleared {removed} cached stem file(s). Melody edits and practice history preserved."
                ));
            }
        });

        ui.horizontal_wrapped(|ui| {
            if ui.button("Export Redacted Diagnostics").clicked()
                && let Ok(json) = app.db.export_redacted_diagnostics()
            {
                app.last_diagnostic_preview = Some(json);
            }
            if !app.confirm_delete_all {
                if ui.button("Delete All Local Data…").clicked() {
                    app.confirm_delete_all = true;
                }
            } else {
                ui.colored_label(
                    egui::Color32::from_rgb(255, 100, 100),
                    "Confirm permanent deletion of library, profiles, edits & history?",
                );
                if ui.button("Yes, Delete All").clicked() {
                    let _ = app.db.delete_all_data();
                    let _ = app.stem_cache.clear();
                    app.confirm_delete_all = false;
                    app.loaded_track = None;
                    app.refresh_library();
                    app.status_banner = Some("All local Rusty Voice data deleted.".into());
                }
                if ui.button("Cancel").clicked() {
                    app.confirm_delete_all = false;
                }
            }
        });

        if let Some(diag) = &app.last_diagnostic_preview {
            egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                ui.monospace(diag);
            });
        }
    });
}
