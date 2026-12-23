//! Audio device routing, test tone, live input meter, loopback calibration,
//! opt-in headphone monitoring, cache management, and privacy controls
//! (AUD-01..04, Section 7 & 8).

use egui::Ui;
use rusty_voice_audio::MicStatus;
use rusty_voice_scoring::midi_to_note_name;

use crate::controller::{AppController, takes_readout};

pub fn show_audio_view(ctrl: &mut AppController, ui: &mut Ui) {
    ui.heading("Audio Setup, Timing Calibration & Privacy (AUD-01..04)");
    ui.separator();

    // 1. Device Selection (AUD-01)
    ui.group(|ui| {
        ui.horizontal(|ui| {
            ui.strong("Audio Endpoints");
            if ui.button("Refresh Devices").clicked() {
                ctrl.refresh_devices();
            }
        });

        // Output device
        ui.horizontal_wrapped(|ui| {
            ui.label("Output Device:");
            let out_label = ctrl
                .selected_output_id
                .as_deref()
                .and_then(|id| ctrl.devices.outputs.iter().find(|d| d.id == id))
                .map(|d| d.name.as_str())
                .unwrap_or("System Default Output")
                .to_string();
            let outputs = ctrl.devices.outputs.clone();
            egui::ComboBox::from_id_salt("out_dev_select")
                .selected_text(out_label)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(ctrl.selected_output_id.is_none(), "System Default Output")
                        .clicked()
                    {
                        ctrl.select_output_device(None);
                    }
                    for dev in &outputs {
                        let sel = ctrl.selected_output_id.as_deref() == Some(dev.id.as_str());
                        let tag = if dev.likely_bluetooth {
                            " [Bluetooth]"
                        } else {
                            ""
                        };
                        if ui
                            .selectable_label(
                                sel,
                                format!("{}{tag} ({} Hz)", dev.name, dev.default_sample_rate_hz),
                            )
                            .clicked()
                        {
                            ctrl.select_output_device(Some(dev.id.clone()));
                        }
                    }
                });

            if ui.button("🔊 Play Test Tone (440 Hz)").clicked() {
                ctrl.trigger_test_tone();
            }
        });

        if ctrl.telemetry.output_likely_bluetooth {
            ui.colored_label(
                egui::Color32::from_rgb(245, 195, 85),
                "High-latency Bluetooth output detected. Wired headphones are recommended for tightest live pitch response; you may pair a separate USB microphone with Bluetooth playback.",
            );
        }

        // Input device & channel
        ui.horizontal_wrapped(|ui| {
            ui.label("Input Device:");
            let in_dev = ctrl
                .selected_input_id
                .as_deref()
                .and_then(|id| ctrl.devices.inputs.iter().find(|d| d.id == id));
            let in_label = in_dev
                .map(|d| d.name.as_str())
                .unwrap_or("System Default Input")
                .to_string();
            let max_channels = in_dev.map_or(2, |d| d.channels.max(1));
            let inputs = ctrl.devices.inputs.clone();

            egui::ComboBox::from_id_salt("in_dev_select")
                .selected_text(in_label)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(ctrl.selected_input_id.is_none(), "System Default Input")
                        .clicked()
                    {
                        ctrl.select_input_device(None, 0);
                    }
                    for dev in &inputs {
                        let sel = ctrl.selected_input_id.as_deref() == Some(dev.id.as_str());
                        if ui
                            .selectable_label(
                                sel,
                                format!(
                                    "{} ({} ch, {} Hz)",
                                    dev.name, dev.channels, dev.default_sample_rate_hz
                                ),
                            )
                            .clicked()
                        {
                            ctrl.select_input_device(Some(dev.id.clone()), 0);
                        }
                    }
                });

            ui.label("Channel:");
            egui::ComboBox::from_id_salt("in_ch_select")
                .selected_text(format!("Ch {}", ctrl.selected_input_channel + 1))
                .show_ui(ui, |ui| {
                    for ch in 0..max_channels {
                        if ui
                            .selectable_label(
                                ctrl.selected_input_channel == ch,
                                format!("Ch {}", ch + 1),
                            )
                            .clicked()
                        {
                            let dev_id = ctrl.selected_input_id.clone();
                            ctrl.select_input_device(dev_id, ch);
                        }
                    }
                });
        });

        // Live input meter, clipping indicator & detected note (AUD-01)
        ui.horizontal_wrapped(|ui| {
            ui.label("Input Level:");
            ui.add(
                egui::ProgressBar::new((ctrl.telemetry.input_rms * 4.0).clamp(0.0, 1.0))
                    .desired_width(180.0),
            );
            if ctrl.telemetry.input_clipped {
                ui.colored_label(egui::Color32::from_rgb(255, 80, 80), "CLIPPING");
            } else {
                ui.weak(format!("Peak {:.2}", ctrl.telemetry.input_peak));
            }
            ui.separator();
            let note_str = ctrl
                .telemetry
                .latest_pitch
                .and_then(|p| p.midi.zip(p.freq_hz))
                .map_or_else(
                    || "Detected: —".into(),
                    |(m, hz)| format!("Detected: {} ({hz:.1} Hz)", midi_to_note_name(m)),
                );
            ui.strong(note_str);
        });

        if let MicStatus::Denied { reason } = ctrl.telemetry.mic_status.clone() {
            ui.horizontal(|ui| {
                ui.colored_label(egui::Color32::from_rgb(245, 110, 110), reason);
                if ui.button("Retry Microphone Access").clicked() {
                    ctrl.retry_mic_access();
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
                ctrl.start_loopback_calibration();
            }
            ui.label(if ctrl.telemetry.calibrated {
                format!(
                    "Calibrated ({:.1} ms measured)",
                    ctrl.telemetry.measured_offset_ms
                )
            } else {
                "Uncalibrated for current route".into()
            });
        });
        if let Some(msg) = &ctrl.calibration_status_msg {
            ui.weak(msg);
        }

        // Independent manual residual offset (Section 7.3)
        ui.horizontal(|ui| {
            let mut offset = ctrl.manual_offset_ms_ui;
            if ui
                .add(
                    egui::Slider::new(&mut offset, -150.0..=150.0)
                        .text("Manual Residual Offset (ms)"),
                )
                .changed()
            {
                ctrl.set_manual_offset_ms(offset);
            }
        });

        // Opt-in headphone monitoring (strictly OFF by default, Section 7.4)
        ui.horizontal_wrapped(|ui| {
            let mut mon = ctrl.monitoring_enabled_ui;
            let mut gain = ctrl.monitoring_gain_ui;
            let mon_changed = ui
                .checkbox(
                    &mut mon,
                    "Opt-in Headphone Monitoring (use headphones only to avoid feedback)",
                )
                .changed();
            let gain_changed = ui
                .add_enabled(
                    mon,
                    egui::Slider::new(&mut gain, 0.0..=1.0).text("Monitor Gain"),
                )
                .changed();
            if mon_changed || gain_changed {
                ctrl.set_monitoring(mon, gain);
            }
        });

        ui.horizontal(|ui| {
            ui.weak(format!(
                "Callback health: {} underruns · {} overruns",
                ctrl.telemetry.underrun_count, ctrl.telemetry.overrun_count
            ));
            if ui
                .small_button("Test Device-Loss Safety (AUD-04)")
                .clicked()
            {
                ctrl.simulate_device_loss("Simulated headphone unplug");
            }
        });
    });

    ui.separator();

    // 3. Local Data, Disposable Cache & Privacy (Section 8)
    ui.group(|ui| {
        ui.strong("Local Data, Disposable Cache & Privacy");
        ui.weak("100% local processing. Original audio files stay read-only. Microphone audio is saved only while Record Takes is on, and only on this computer.");

        ui.horizontal_wrapped(|ui| {
            let unavailable = ctrl.take_recording_unavailable_reason();
            let mut on = ctrl.record_takes;
            if ui
                .add_enabled(
                    unavailable.is_none(),
                    egui::Checkbox::new(&mut on, "Record Takes"),
                )
                .changed()
            {
                ctrl.set_record_takes(on);
            }
            ui.weak(unavailable.map_or_else(|| takes_readout(ctrl.takes_bytes()), Into::into));
        });

        let used_mb = ctrl.stem_cache.total_bytes() as f64 / (1024.0 * 1024.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Disposable stem cache: {used_mb:.1} MiB"));
            let mut budget = ctrl.cache_budget_mb;
            if ui
                .add(egui::Slider::new(&mut budget, 64..=4096).text("Budget (MiB)"))
                .changed()
            {
                ctrl.set_cache_budget_mb(budget);
            }
            if ui.button("Clear Disposable Cache").clicked() {
                ctrl.clear_stem_cache();
            }
        });

        ui.horizontal_wrapped(|ui| {
            if ui.button("Export Redacted Diagnostics").clicked() {
                ctrl.export_redacted_diagnostics();
            }
            if !ctrl.confirm_delete_all {
                if ui.button("Delete All Local Data…").clicked() {
                    ctrl.confirm_delete_all = true;
                }
            } else {
                ui.colored_label(
                    egui::Color32::from_rgb(255, 100, 100),
                    "Confirm permanent deletion of library, profiles, edits & history?",
                );
                if ui.button("Yes, Delete All").clicked() {
                    ctrl.delete_all_local_data();
                }
                if ui.button("Cancel").clicked() {
                    ctrl.confirm_delete_all = false;
                }
            }
        });

        if let Some(diag) = &ctrl.last_diagnostic_preview {
            egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                ui.monospace(diag);
            });
        }
    });
}
