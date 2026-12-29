//! Library browser, folder/file importer, analysis queue controls, search/filter,
//! range fit comparison, and extreme-note jump-to-audio (LIB-01..04, FIT-01).

use egui::Ui;
use rusty_voice_analysis::{AnalysisInputMode, AnalysisJobState};
use rusty_voice_library::{LibrarySort, TrackAnalysisStatus, filter_and_sort_tracks};
use rusty_voice_scoring::midi_to_note_name;

use crate::controller::{AppController, OUTDATED_MARK, OUTDATED_NOTE};

pub fn show_library_view(ctrl: &mut AppController, ui: &mut Ui) {
    // Action toolbar
    ui.horizontal_wrapped(|ui| {
        if ui.button("Add Files…").clicked()
            && let Some(files) = ctrl.file_picker.pick_audio_files()
        {
            ctrl.handle_import_paths(&files);
        }
        if ui.button("Scan Folder…").clicked()
            && let Some(folder) = ctrl.file_picker.pick_folder()
        {
            ctrl.handle_import_paths(&[folder]);
        }
        // Always shown, so that the toolbar does not move when a short import starts and ends.
        if ui
            .add_enabled(ctrl.can_stop_import(), egui::Button::new("Stop Import"))
            .clicked()
        {
            ctrl.stop_imports();
        }
        if ui.button("Rescan Missing").clicked() {
            ctrl.run_rescan();
        }
        if ui.button("Create Demo Warmup Track").clicked() {
            ctrl.create_and_import_demo_track(None);
        }

        ui.separator();
        ui.label("Import Analysis Mode:");
        ui.selectable_value(
            &mut ctrl.import_analysis_mode,
            AnalysisInputMode::FullMix,
            "Full Mix",
        );
        ui.selectable_value(
            &mut ctrl.import_analysis_mode,
            AnalysisInputMode::IsolatedVocal,
            "Isolated Vocal",
        );
    });

    if !ctrl.import_failures.is_empty() {
        ui.collapsing(
            format!("Import Failures ({})", ctrl.import_failures.len()),
            |ui| {
                for msg in &ctrl.import_failures {
                    ui.colored_label(egui::Color32::from_rgb(245, 120, 120), msg);
                }
            },
        );
    }

    if let Some(notice) = ctrl.outdated_notice() {
        ui.horizontal_wrapped(|ui| {
            ui.label(notice);
            if ui.button("Analyse Again").clicked() {
                ctrl.reanalyse_outdated();
            }
        });
    }

    ui.separator();

    // Search & filter bar (LIB-04)
    ui.horizontal_wrapped(|ui| {
        let search_label = ui.label("Search");
        ui.text_edit_singleline(&mut ctrl.library_filter.search_query)
            .labelled_by(search_label.id);

        ui.label("Sort:");
        egui::ComboBox::from_id_salt("lib_sort")
            .selected_text(match ctrl.library_sort {
                LibrarySort::BestFitDesc => "Best Fit %",
                LibrarySort::OriginalFitDesc => "Original Fit %",
                LibrarySort::TitleAsc => "Title A–Z",
                LibrarySort::ArtistAsc => "Artist A–Z",
                LibrarySort::HighestNoteAsc => "Highest Note",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut ctrl.library_sort,
                    LibrarySort::BestFitDesc,
                    "Best Fit %",
                );
                ui.selectable_value(
                    &mut ctrl.library_sort,
                    LibrarySort::OriginalFitDesc,
                    "Original Fit %",
                );
                ui.selectable_value(&mut ctrl.library_sort, LibrarySort::TitleAsc, "Title A–Z");
                ui.selectable_value(&mut ctrl.library_sort, LibrarySort::ArtistAsc, "Artist A–Z");
                ui.selectable_value(
                    &mut ctrl.library_sort,
                    LibrarySort::HighestNoteAsc,
                    "Highest Note",
                );
            });

        ui.label("Status:");
        egui::ComboBox::from_id_salt("lib_status")
            .selected_text(match ctrl.library_filter.status_filter {
                None => "All",
                Some(TrackAnalysisStatus::Ready) => "Ready",
                Some(TrackAnalysisStatus::NeedsReview) => "Needs Review",
                Some(TrackAnalysisStatus::NoReliableVocals) => "No Reliable Vocals",
                Some(TrackAnalysisStatus::Unanalysed) => "Unanalysed",
                Some(TrackAnalysisStatus::Queued) => "Queued",
                Some(TrackAnalysisStatus::Analysing) => "Analysing",
                Some(TrackAnalysisStatus::Failed) => "Failed",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut ctrl.library_filter.status_filter, None, "All");
                ui.selectable_value(
                    &mut ctrl.library_filter.status_filter,
                    Some(TrackAnalysisStatus::Ready),
                    "Ready",
                );
                ui.selectable_value(
                    &mut ctrl.library_filter.status_filter,
                    Some(TrackAnalysisStatus::NeedsReview),
                    "Needs Review",
                );
                ui.selectable_value(
                    &mut ctrl.library_filter.status_filter,
                    Some(TrackAnalysisStatus::NoReliableVocals),
                    "No Reliable Vocals",
                );
                ui.selectable_value(
                    &mut ctrl.library_filter.status_filter,
                    Some(TrackAnalysisStatus::Unanalysed),
                    "Unanalysed",
                );
            });

        ui.checkbox(&mut ctrl.library_filter.only_available, "Available Only");
    });

    ui.separator();

    // Background Analysis Queue strip (LIB-03)
    if !ctrl.analysis_queue.jobs().is_empty() {
        egui::CollapsingHeader::new(format!(
            "Analysis Queue ({} active/pending, {})",
            ctrl.analysis_queue.pending_count(),
            if ctrl.analysis_queue.is_paused() {
                "Paused"
            } else {
                "Running"
            }
        ))
        .id_salt("analysis_queue_panel")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let paused = ctrl.analysis_queue.is_paused();
                if ui
                    .button(if paused {
                        "Resume Queue"
                    } else {
                        "Pause Queue"
                    })
                    .clicked()
                {
                    ctrl.set_queue_paused(!paused);
                }
            });

            let jobs_snapshot: Vec<_> = ctrl.analysis_queue.jobs().iter().cloned().collect();
            for job in jobs_snapshot {
                ui.horizontal(|ui| {
                    ui.label(&job.track_title);
                    match &job.state {
                        AnalysisJobState::Pending => {
                            ui.weak("Pending");
                            if ui.small_button("Prioritize").clicked() {
                                ctrl.prioritize_job(&job.track_id);
                            }
                            if ui.small_button("Cancel").clicked() {
                                ctrl.cancel_job(&job.track_id);
                            }
                        }
                        AnalysisJobState::Running { progress } => {
                            ui.add(
                                egui::ProgressBar::new(*progress)
                                    .desired_width(140.0)
                                    .show_percentage(),
                            );
                            if ui.small_button("Cancel").clicked() {
                                ctrl.cancel_job(&job.track_id);
                            }
                        }
                        AnalysisJobState::Failed { error } => {
                            ui.colored_label(
                                egui::Color32::from_rgb(245, 110, 110),
                                format!("Failed: {error}"),
                            );
                            if ui.small_button("Retry").clicked() {
                                ctrl.retry_job(&job.track_id);
                            }
                        }
                        AnalysisJobState::Completed => {
                            ui.colored_label(egui::Color32::from_rgb(90, 220, 130), "Done");
                        }
                        AnalysisJobState::Cancelled => {
                            ui.weak("Cancelled");
                            if ui.small_button("Retry").clicked() {
                                ctrl.retry_job(&job.track_id);
                            }
                        }
                    }
                });
            }
        });
        ui.separator();
    }

    let visible =
        filter_and_sort_tracks(&ctrl.track_items, &ctrl.library_filter, ctrl.library_sort);

    // Split left catalogue list + right fit & range inspector
    ui.columns(2, |cols| {
        cols[0].heading(format!("Tracks ({})", visible.len()));
        if visible.is_empty() {
            cols[0].weak(
                "Drop FLAC, MP3, or WAV files here, click Add Files / Scan Folder, or click Create Demo Warmup Track.",
            );
        } else {
            egui::ScrollArea::vertical()
                .id_salt("track_list_scroll")
                .show(&mut cols[0], |ui| {
                    for item in &visible {
                        let is_selected =
                            ctrl.selected_track_id.as_deref() == Some(item.track.id.as_str());
                        let fit_badge = match &item.fit_summary {
                            Some(f) if f.withheld_reason.is_none() => {
                                let orig = (f.original.fit_ratio * 100.0).round() as i32;
                                if let Some(sug) = &f.suggested {
                                    let best = (sug.fit_ratio * 100.0).round() as i32;
                                    if sug.semitone_shift != 0 {
                                        format!(
                                            "Fit {orig}% -> {best}% ({:+} st)",
                                            sug.semitone_shift
                                        )
                                    } else {
                                        format!("Fit {orig}%")
                                    }
                                } else {
                                    format!("Fit {orig}%")
                                }
                            }
                            Some(_) => "Fit withheld".into(),
                            None => item.track.analysis_status.as_str().to_string(),
                        };

                        let avail_prefix = if item.track.available { "" } else { "[MISSING] " };
                        let outdated_mark = item.outdated.map_or("", |_| OUTDATED_MARK);
                        let label = format!(
                            "{avail_prefix}{} — {}  [{}]  ({}){outdated_mark}",
                            item.track.title,
                            item.track.artist,
                            item.track.format_label,
                            fit_badge
                        );

                        if ui.selectable_label(is_selected, label).clicked() {
                            ctrl.select_track(item.track.id.clone());
                        }
                    }
                });
        }

        // Right Column: Selected Track Inspector (FIT-01, LIB-02, LIB-04)
        cols[1].heading("Track Range & Fit Inspector");
        let selected_item = ctrl
            .selected_track_id
            .as_deref()
            .and_then(|id| visible.iter().find(|i| i.track.id == id))
            .cloned();

        let Some(item) = selected_item else {
            cols[1].weak(
                "Select a track to inspect its detected range, sustained extremes, and key fit.",
            );
            return;
        };

        let ui = &mut cols[1];
        ui.strong(&item.track.title);
        ui.label(format!(
            "{} · {} · {:.1}s · {} Hz · {}",
            item.track.artist,
            if item.track.album.is_empty() {
                "Single"
            } else {
                &item.track.album
            },
            item.track.duration_sec,
            item.track.sample_rate_hz,
            item.track.format_label
        ));
        if item.outdated.is_some() {
            ui.label(OUTDATED_NOTE);
        }

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(item.track.available, egui::Button::new("▶ Start Practice"))
                .clicked()
            {
                ctrl.open_track_for_practice(&item.track.id, None);
            }
            if ui.button("Re-analyse (Full Mix)").clicked() {
                ctrl.enqueue_analysis(&item.track, AnalysisInputMode::FullMix, 50);
            }
            if ui.button("Re-analyse (Isolated)").clicked() {
                ctrl.enqueue_analysis(&item.track, AnalysisInputMode::IsolatedVocal, 50);
            }
            if !item.track.available
                && ui.button("Relink File…").clicked()
                && let Some(new_path) = ctrl.file_picker.pick_relink_file()
            {
                ctrl.relink_track(&item.track.id, &new_path);
            }
            if ui.button("Delete Track Data").clicked() {
                ctrl.request_delete_track(&item.track.id);
            }
        });

        ui.separator();

        // Subjective comfort rating (Section 5)
        ui.horizontal(|ui| {
            ui.label("Subjective Comfort Rating:");
            for stars in 1..=5_u8 {
                let active = item.track.subjective_comfort_rating == Some(stars);
                if ui.selectable_label(active, format!("{stars}★")).clicked() {
                    ctrl.set_track_comfort_rating(&item.track.id, Some(stars));
                }
            }
        });

        ui.separator();

        // Range summary with clickable extreme notes (LIB-04 / Core Journey 1)
        if let Some(rs) = &item.range_summary {
            ui.strong("Song Vocal Range");
            if let (Some(low), Some(high)) = (&rs.sustained_low, &rs.sustained_high) {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Sustained (≥250 ms):");
                    if ui
                        .button(format!(
                            "Low {} @ {:.1}s 🔊",
                            midi_to_note_name(low.midi),
                            low.timestamp_sec
                        ))
                        .clicked()
                    {
                        ctrl.open_track_for_practice(&item.track.id, Some(low.timestamp_sec));
                    }
                    if ui
                        .button(format!(
                            "High {} @ {:.1}s 🔊",
                            midi_to_note_name(high.midi),
                            high.timestamp_sec
                        ))
                        .clicked()
                    {
                        ctrl.open_track_for_practice(&item.track.id, Some(high.timestamp_sec));
                    }
                });
            } else {
                ui.weak("Sustained span (≥250 ms): unavailable");
            }

            if let (Some(tl), Some(th)) = (rs.typical_low_midi, rs.typical_high_midi) {
                ui.label(format!(
                    "Typical range (5th–95th pct): {} – {}",
                    midi_to_note_name(tl),
                    midi_to_note_name(th)
                ));
            }
            ui.label(format!(
                "Evidence: {:.1}s reliable · {:.1}s uncertain ({} passage(s) for review)",
                rs.reliable_duration_sec, rs.uncertain_duration_sec, rs.review_passage_count
            ));
        } else {
            ui.weak("Track has not finished analysis yet.");
        }

        ui.separator();

        // Side-by-side Original vs Suggested Key Fit (FIT-01)
        if let Some(fit) = &item.fit_summary {
            ui.strong("Personal Range Fit (FIT-01)");
            if let Some(reason) = &fit.withheld_reason {
                ui.colored_label(egui::Color32::from_rgb(235, 190, 90), reason);
            } else {
                if fit.provisional {
                    ui.colored_label(
                        egui::Color32::from_rgb(235, 190, 90),
                        "Provisional fit: substantial uncertain passages detected.",
                    );
                }
                ui.columns(2, |fcols| {
                    fcols[0].group(|ui| {
                        ui.strong("Original Key (0 st)");
                        ui.label(format!("Inside range: {:.1}%", fit.original.fit_ratio * 100.0));
                        ui.label(format!(
                            "Above: {:.1}s · Below: {:.1}s",
                            fit.original.demand.total_time_above_sec,
                            fit.original.demand.total_time_below_sec
                        ));
                        ui.label(format!(
                            "Longest excursion: {:.1}s",
                            fit.original.demand.longest_continuous_excursion_sec
                        ));
                    });
                    fcols[1].group(|ui| {
                        if let Some(sug) = &fit.suggested {
                            ui.strong(format!("Suggested ({:+} st)", sug.semitone_shift));
                            ui.label(format!("Inside range: {:.1}%", sug.fit_ratio * 100.0));
                            ui.label(format!(
                                "Above: {:.1}s · Below: {:.1}s",
                                sug.demand.total_time_above_sec, sug.demand.total_time_below_sec
                            ));
                            if !fit.alternatives.is_empty() {
                                let alts: Vec<String> = fit
                                    .alternatives
                                    .iter()
                                    .map(|a| format!("{:+} st", a.semitone_shift))
                                    .collect();
                                ui.weak(format!("Equal alternatives: {}", alts.join(", ")));
                            }
                            if ui.button("Practice in Suggested Key").clicked() {
                                ctrl.open_track_for_practice_with_shift(
                                    &item.track.id,
                                    None,
                                    Some(sug.semitone_shift),
                                );
                            }
                        }
                    });
                });
            }
        } else if ctrl
            .active_profile()
            .and_then(|p| p.comfortable_range)
            .is_none()
        {
            ui.weak("Set your comfortable vocal range in Profile & Range to see personal fit and key suggestions.");
        }
    });
}
