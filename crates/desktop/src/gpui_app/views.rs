//! GPUI implementations of Rusty Voice's four main screens:
//! Library, Practice (with GPU piano roll & overview), Profile & Range, and Audio & Privacy.

use gpui::{AnyElement, Context, PathPromptOptions, Window, div, prelude::*, px};
use rusty_voice_analysis::{AnalysisInputMode, AnalysisJobState};
use rusty_voice_audio::MicStatus;
use rusty_voice_library::{LibrarySort, TrackAnalysisStatus, filter_and_sort_tracks};
use rusty_voice_scoring::{
    ConfidenceClass, Difficulty, MAX_OCTAVE_SHIFT, MIN_OCTAVE_SHIFT, REQUIRED_STABLE_ATTEMPTS,
    REQUIRED_STABLE_HOLD_SEC, TempoLadder, WARMUP_HOLD_SEC, history_timing_suffix,
    midi_to_note_name, octave_context_suffix, octave_readout, pitch_trend_readout,
    range_fit_readout, tempo_reached_readout, timing_readout, timing_trend_readout, warmup_prompt,
    warmup_summary,
};
use rusty_voice_transport::{MAX_PLAYBACK_SPEED, MIN_PLAYBACK_SPEED, PracticeMode};

use crate::controller::{ActiveTab, OUTDATED_MARK, OUTDATED_NOTE, TAKES_NOTICE, takes_readout};
use crate::piano_roll::update_vertical_scale_for_rest;

use super::GpuiRustyVoiceView;
use super::piano_roll_gpui::{render_piano_roll, render_song_overview};
use super::semantic::Theme;
use super::widgets::{
    TextFieldId, button, checkbox, hsep, label, progress_bar, text_input, toggle_button, vsep,
};

fn fmt_mmss(sec: f64) -> String {
    let s = sec.max(0.0).floor() as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

pub fn render_library_view(
    view: &mut GpuiRustyVoiceView,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();

    // 1. Action toolbar
    let import_mode = view.ctrl.import_analysis_mode;
    let toolbar = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(button(
            &reg,
            theme,
            "lib-add-files",
            "Add Files…",
            true,
            cx,
            |_, _, _, cx| {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Select Audio Files (FLAC, MP3, WAV)".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(files))) = rx.await {
                        let _ = this.update(cx, |this, cx| {
                            this.ctrl.handle_import_paths(&files);
                            cx.notify();
                        });
                    }
                })
                .detach();
            },
        ))
        .child(button(
            &reg,
            theme,
            "lib-scan-folder",
            "Scan Folder…",
            true,
            cx,
            |_, _, _, cx| {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Select Music Folder".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(folders))) = rx.await {
                        let _ = this.update(cx, |this, cx| {
                            this.ctrl.handle_import_paths(&folders);
                            cx.notify();
                        });
                    }
                })
                .detach();
            },
        ))
        .child(button(
            &reg,
            theme,
            "lib-stop-import",
            "Stop Import",
            view.ctrl.can_stop_import(),
            cx,
            |this, _, _, cx| {
                this.ctrl.stop_imports();
                cx.notify();
            },
        ))
        .child(button(
            &reg,
            theme,
            "lib-rescan",
            "Rescan Missing",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.run_rescan();
                cx.notify();
            },
        ))
        .child(button(
            &reg,
            theme,
            "lib-demo-track",
            "Create Demo Warmup Track",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.create_and_import_demo_track(None);
                cx.notify();
            },
        ))
        .child(vsep(theme))
        .child(label(
            &reg,
            "Import Analysis Mode:",
            theme.muted_text,
            12.0,
            false,
        ))
        .child(toggle_button(
            &reg,
            theme,
            "lib-mode-full",
            "Full Mix",
            import_mode == AnalysisInputMode::FullMix,
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.import_analysis_mode = AnalysisInputMode::FullMix;
                cx.notify();
            },
        ))
        .child(toggle_button(
            &reg,
            theme,
            "lib-mode-isolated",
            "Isolated Vocal",
            import_mode == AnalysisInputMode::IsolatedVocal,
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.import_analysis_mode = AnalysisInputMode::IsolatedVocal;
                cx.notify();
            },
        ));

    // 2. Search & filter bar (LIB-04)
    let search_focus = view.focus_for(TextFieldId::Search);
    let search_focused = search_focus.is_focused(window);
    let search_val = view.ctrl.library_filter.search_query.clone();
    let cur_sort = view.ctrl.library_sort;
    let cur_status = view.ctrl.library_filter.status_filter;
    let only_avail = view.ctrl.library_filter.only_available;

    let filter_bar = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(label(&reg, "Search:", theme.muted_text, 12.0, false))
        .child(text_input(
            &reg,
            theme,
            "lib-search-input",
            "Search",
            "Search title or artist…",
            &search_val,
            180.0,
            search_focus,
            search_focused,
            cx,
            |this, window, cx| this.focus_text_field(TextFieldId::Search, window, cx),
            |this, ev, window, cx| {
                this.handle_text_key(TextFieldId::Search, ev, window, cx);
            },
        ))
        .child(label(&reg, "Sort:", theme.muted_text, 12.0, false))
        .child(button(
            &reg,
            theme,
            "lib-sort-cycle",
            match cur_sort {
                LibrarySort::BestFitDesc => "Best Fit %",
                LibrarySort::OriginalFitDesc => "Original Fit %",
                LibrarySort::TitleAsc => "Title A–Z",
                LibrarySort::ArtistAsc => "Artist A–Z",
                LibrarySort::HighestNoteAsc => "Highest Note",
            },
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.library_sort = match this.ctrl.library_sort {
                    LibrarySort::BestFitDesc => LibrarySort::OriginalFitDesc,
                    LibrarySort::OriginalFitDesc => LibrarySort::TitleAsc,
                    LibrarySort::TitleAsc => LibrarySort::ArtistAsc,
                    LibrarySort::ArtistAsc => LibrarySort::HighestNoteAsc,
                    LibrarySort::HighestNoteAsc => LibrarySort::BestFitDesc,
                };
                cx.notify();
            },
        ))
        .child(label(&reg, "Status:", theme.muted_text, 12.0, false))
        .child(button(
            &reg,
            theme,
            "lib-status-cycle",
            match cur_status {
                None => "All",
                Some(TrackAnalysisStatus::Ready) => "Ready",
                Some(TrackAnalysisStatus::NeedsReview) => "Needs Review",
                Some(TrackAnalysisStatus::NoReliableVocals) => "No Reliable Vocals",
                Some(TrackAnalysisStatus::Unanalysed) => "Unanalysed",
                Some(TrackAnalysisStatus::Queued) => "Queued",
                Some(TrackAnalysisStatus::Analysing) => "Analysing",
                Some(TrackAnalysisStatus::Failed) => "Failed",
            },
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.library_filter.status_filter =
                    match this.ctrl.library_filter.status_filter {
                        None => Some(TrackAnalysisStatus::Ready),
                        Some(TrackAnalysisStatus::Ready) => Some(TrackAnalysisStatus::NeedsReview),
                        Some(TrackAnalysisStatus::NeedsReview) => {
                            Some(TrackAnalysisStatus::NoReliableVocals)
                        }
                        Some(TrackAnalysisStatus::NoReliableVocals) => {
                            Some(TrackAnalysisStatus::Unanalysed)
                        }
                        _ => None,
                    };
                cx.notify();
            },
        ))
        .child(checkbox(
            &reg,
            theme,
            "lib-avail-only",
            "Available Only",
            only_avail,
            cx,
            |this, _, _, cx| {
                this.ctrl.library_filter.only_available = !this.ctrl.library_filter.only_available;
                cx.notify();
            },
        ));

    // 3. Optional import failures strip
    let mut root = div()
        .flex()
        .flex_col()
        .size_full()
        .gap(px(6.0))
        .child(toolbar);

    if !view.ctrl.import_failures.is_empty() {
        let mut fail_box = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(6.0))
            .rounded(px(4.0))
            .bg(theme.banner_bg)
            .child(label(
                &reg,
                format!("Import Failures ({})", view.ctrl.import_failures.len()),
                theme.danger,
                12.0,
                true,
            ));
        for msg in &view.ctrl.import_failures {
            fail_box = fail_box.child(label(&reg, msg.clone(), theme.danger, 11.0, false));
        }
        root = root.child(fail_box);
    }

    if let Some(notice) = view.ctrl.outdated_notice() {
        root = root.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(label(&reg, notice, theme.text, 12.0, false))
                .child(button(
                    &reg,
                    theme,
                    "lib-analyse-again",
                    "Analyse Again",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.reanalyse_outdated();
                        cx.notify();
                    },
                )),
        );
    }

    root = root.child(hsep(theme)).child(filter_bar).child(hsep(theme));

    // 4. Background Analysis Queue strip (LIB-03)
    if !view.ctrl.analysis_queue.jobs().is_empty() {
        let queue_header = format!(
            "Analysis Queue ({} active/pending, {})",
            view.ctrl.analysis_queue.pending_count(),
            if view.ctrl.analysis_queue.is_paused() {
                "Paused"
            } else {
                "Running"
            }
        );
        let paused = view.ctrl.analysis_queue.is_paused();
        let queue_expanded = view.queue_expanded;
        let mut q_section = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(6.0))
            .rounded(px(4.0))
            .bg(theme.panel_bg)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(toggle_button(
                        &reg,
                        theme,
                        "lib-queue-toggle",
                        queue_header,
                        queue_expanded,
                        true,
                        cx,
                        |this, _, _, cx| {
                            this.queue_expanded = !this.queue_expanded;
                            cx.notify();
                        },
                    ))
                    .child(button(
                        &reg,
                        theme,
                        "lib-queue-pause",
                        if paused {
                            "Resume Queue"
                        } else {
                            "Pause Queue"
                        },
                        true,
                        cx,
                        move |this, _, _, cx| {
                            this.ctrl.set_queue_paused(!paused);
                            cx.notify();
                        },
                    )),
            );

        if queue_expanded {
            let jobs_snapshot: Vec<_> = view.ctrl.analysis_queue.jobs().iter().cloned().collect();
            for (idx, job) in jobs_snapshot.into_iter().enumerate() {
                let tid = job.track_id.clone();
                let mut row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(label(
                        &reg,
                        job.track_title.clone(),
                        theme.text,
                        12.0,
                        false,
                    ));
                match job.state {
                    AnalysisJobState::Pending => {
                        let tid_p = tid.clone();
                        let tid_c = tid;
                        row = row
                            .child(label(&reg, "Pending", theme.muted_text, 11.0, false))
                            .child(button(
                                &reg,
                                theme,
                                ("job-prio", idx),
                                "Prioritize",
                                true,
                                cx,
                                move |this, _, _, cx| {
                                    this.ctrl.prioritize_job(&tid_p);
                                    cx.notify();
                                },
                            ))
                            .child(button(
                                &reg,
                                theme,
                                ("job-cancel", idx),
                                "Cancel",
                                true,
                                cx,
                                move |this, _, _, cx| {
                                    this.ctrl.cancel_job(&tid_c);
                                    cx.notify();
                                },
                            ));
                    }
                    AnalysisJobState::Running { progress } => {
                        let tid_c = tid;
                        row = row
                            .child(progress_bar(
                                theme,
                                progress,
                                140.0,
                                Some(format!("{:.0}%", progress * 100.0)),
                            ))
                            .child(button(
                                &reg,
                                theme,
                                ("job-cancel-run", idx),
                                "Cancel",
                                true,
                                cx,
                                move |this, _, _, cx| {
                                    this.ctrl.cancel_job(&tid_c);
                                    cx.notify();
                                },
                            ));
                    }
                    AnalysisJobState::Failed { error } => {
                        let tid_r = tid;
                        row = row
                            .child(label(
                                &reg,
                                format!("Failed: {error}"),
                                theme.danger,
                                11.0,
                                false,
                            ))
                            .child(button(
                                &reg,
                                theme,
                                ("job-retry", idx),
                                "Retry",
                                true,
                                cx,
                                move |this, _, _, cx| {
                                    this.ctrl.retry_job(&tid_r);
                                    cx.notify();
                                },
                            ));
                    }
                    AnalysisJobState::Completed => {
                        row = row.child(label(&reg, "Done", theme.success, 11.0, false));
                    }
                    AnalysisJobState::Cancelled => {
                        let tid_r = tid;
                        row = row
                            .child(label(&reg, "Cancelled", theme.muted_text, 11.0, false))
                            .child(button(
                                &reg,
                                theme,
                                ("job-retry-cancel", idx),
                                "Retry",
                                true,
                                cx,
                                move |this, _, _, cx| {
                                    this.ctrl.retry_job(&tid_r);
                                    cx.notify();
                                },
                            ));
                    }
                }
                q_section = q_section.child(row);
            }
        }
        root = root.child(q_section);
    }

    // 5. Split left track list + right inspector
    let visible = filter_and_sort_tracks(
        &view.ctrl.track_items,
        &view.ctrl.library_filter,
        view.ctrl.library_sort,
    );

    let mut left_col = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(300.0))
        .gap(px(4.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            format!("Tracks ({})", visible.len()),
            theme.text,
            15.0,
            true,
        ));

    if visible.is_empty() {
        left_col = left_col.child(label(
            &reg,
            "Drop FLAC, MP3, or WAV files here, click Add Files / Scan Folder, or click Create Demo Warmup Track.",
            theme.muted_text,
            12.0,
            false,
        ));
    } else {
        for (idx, item) in visible.iter().enumerate() {
            let is_selected =
                view.ctrl.selected_track_id.as_deref() == Some(item.track.id.as_str());
            let fit_badge = match &item.fit_summary {
                Some(f) if f.withheld_reason.is_none() => {
                    let orig = (f.original.fit_ratio * 100.0).round() as i32;
                    if let Some(sug) = &f.suggested {
                        let best = (sug.fit_ratio * 100.0).round() as i32;
                        if sug.semitone_shift != 0 {
                            format!("Fit {orig}% -> {best}% ({:+} st)", sug.semitone_shift)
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
            let avail_prefix = if item.track.available {
                ""
            } else {
                "[MISSING] "
            };
            let outdated_mark = item.outdated.map_or("", |_| OUTDATED_MARK);
            let text = format!(
                "{avail_prefix}{} — {}  [{}]  ({}){outdated_mark}",
                item.track.title, item.track.artist, item.track.format_label, fit_badge
            );
            let tid = item.track.id.clone();
            left_col = left_col.child(toggle_button(
                &reg,
                theme,
                ("track-row", idx),
                text,
                is_selected,
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.select_track(tid.clone());
                    cx.notify();
                },
            ));
        }
    }

    // Right column: Track Range & Fit Inspector
    let mut right_col = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(300.0))
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            "Track Range & Fit Inspector",
            theme.text,
            15.0,
            true,
        ));

    let selected_item = view
        .ctrl
        .selected_track_id
        .as_deref()
        .and_then(|id| visible.iter().find(|i| i.track.id == id))
        .cloned();

    if let Some(item) = selected_item {
        right_col = right_col
            .child(label(
                &reg,
                item.track.title.clone(),
                theme.text,
                14.0,
                true,
            ))
            .child(label(
                &reg,
                format!(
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
                ),
                theme.muted_text,
                12.0,
                false,
            ));

        if item.outdated.is_some() {
            right_col = right_col.child(label(&reg, OUTDATED_NOTE, theme.text, 12.0, false));
        }

        let tid_prac = item.track.id.clone();
        let track_full = item.track.clone();
        let track_iso = item.track.clone();
        let tid_relink = item.track.id.clone();
        let tid_del = item.track.id.clone();

        let mut action_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.0))
            .child(button(
                &reg,
                theme,
                "insp-start-practice",
                "▶ Start Practice",
                item.track.available,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.open_track_for_practice(&tid_prac, None);
                    cx.notify();
                },
            ))
            .child(button(
                &reg,
                theme,
                "insp-reanalyse-full",
                "Re-analyse (Full Mix)",
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl
                        .enqueue_analysis(&track_full, AnalysisInputMode::FullMix, 50);
                    cx.notify();
                },
            ))
            .child(button(
                &reg,
                theme,
                "insp-reanalyse-iso",
                "Re-analyse (Isolated)",
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl
                        .enqueue_analysis(&track_iso, AnalysisInputMode::IsolatedVocal, 50);
                    cx.notify();
                },
            ));

        if !item.track.available {
            action_row = action_row.child(button(
                &reg,
                theme,
                "insp-relink",
                "Relink File…",
                true,
                cx,
                move |_, _, _, cx| {
                    let tid = tid_relink.clone();
                    let rx = cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("Relink Audio File (FLAC, MP3, WAV)".into()),
                    });
                    cx.spawn(async move |this, cx| {
                        if let Ok(Ok(Some(files))) = rx.await
                            && let Some(new_path) = files.first()
                        {
                            let _ = this.update(cx, |this, cx| {
                                this.ctrl.relink_track(&tid, new_path);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                },
            ));
        }

        action_row = action_row.child(button(
            &reg,
            theme,
            "insp-delete-track",
            "Delete Track Data",
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.request_delete_track(&tid_del);
                cx.notify();
            },
        ));
        right_col = right_col.child(action_row).child(hsep(theme));

        // Comfort rating
        let mut rating_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(label(
                &reg,
                "Subjective Comfort Rating:",
                theme.muted_text,
                12.0,
                false,
            ));
        for stars in 1..=5_u8 {
            let tid_star = item.track.id.clone();
            rating_row = rating_row.child(toggle_button(
                &reg,
                theme,
                ("comfort-star", usize::from(stars)),
                format!("{stars}★"),
                item.track.subjective_comfort_rating == Some(stars),
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.set_track_comfort_rating(&tid_star, Some(stars));
                    cx.notify();
                },
            ));
        }
        right_col = right_col.child(rating_row).child(hsep(theme));

        // Song Vocal Range
        if let Some(rs) = &item.range_summary {
            right_col = right_col.child(label(&reg, "Song Vocal Range", theme.text, 13.0, true));
            if let (Some(low), Some(high)) = (&rs.sustained_low, &rs.sustained_high) {
                let tid_l = item.track.id.clone();
                let tid_h = item.track.id.clone();
                let low_t = low.timestamp_sec;
                let high_t = high.timestamp_sec;
                right_col = right_col.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0))
                        .child(label(
                            &reg,
                            "Sustained (≥250 ms):",
                            theme.muted_text,
                            12.0,
                            false,
                        ))
                        .child(button(
                            &reg,
                            theme,
                            "insp-jump-low",
                            format!("Low {} @ {:.1}s 🔊", midi_to_note_name(low.midi), low_t),
                            true,
                            cx,
                            move |this, _, _, cx| {
                                this.ctrl.open_track_for_practice(&tid_l, Some(low_t));
                                cx.notify();
                            },
                        ))
                        .child(button(
                            &reg,
                            theme,
                            "insp-jump-high",
                            format!("High {} @ {:.1}s 🔊", midi_to_note_name(high.midi), high_t),
                            true,
                            cx,
                            move |this, _, _, cx| {
                                this.ctrl.open_track_for_practice(&tid_h, Some(high_t));
                                cx.notify();
                            },
                        )),
                );
            } else {
                right_col = right_col.child(label(
                    &reg,
                    "Sustained span (≥250 ms): unavailable",
                    theme.muted_text,
                    12.0,
                    false,
                ));
            }
            if let (Some(tl), Some(th)) = (rs.typical_low_midi, rs.typical_high_midi) {
                right_col = right_col.child(label(
                    &reg,
                    format!(
                        "Typical range (5th–95th pct): {} – {}",
                        midi_to_note_name(tl),
                        midi_to_note_name(th)
                    ),
                    theme.text,
                    12.0,
                    false,
                ));
            }
            right_col = right_col.child(label(
                &reg,
                format!(
                    "Evidence: {:.1}s reliable · {:.1}s uncertain ({} passage(s) for review)",
                    rs.reliable_duration_sec, rs.uncertain_duration_sec, rs.review_passage_count
                ),
                theme.muted_text,
                12.0,
                false,
            ));
        } else {
            right_col = right_col.child(label(
                &reg,
                "Track has not finished analysis yet.",
                theme.muted_text,
                12.0,
                false,
            ));
        }

        right_col = right_col.child(hsep(theme));

        // Personal Range Fit (FIT-01)
        if let Some(fit) = &item.fit_summary {
            right_col = right_col.child(label(
                &reg,
                "Personal Range Fit (FIT-01)",
                theme.text,
                13.0,
                true,
            ));
            if let Some(reason) = &fit.withheld_reason {
                right_col =
                    right_col.child(label(&reg, reason.clone(), theme.warning, 12.0, false));
            } else {
                if fit.provisional {
                    right_col = right_col.child(label(
                        &reg,
                        "Provisional fit: substantial uncertain passages detected.",
                        theme.warning,
                        12.0,
                        false,
                    ));
                }
                let orig_card = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(2.0))
                    .p(px(6.0))
                    .rounded(px(4.0))
                    .bg(theme.card_bg)
                    .child(label(&reg, "Original Key (0 st)", theme.text, 12.0, true))
                    .child(label(
                        &reg,
                        format!("Inside range: {:.1}%", fit.original.fit_ratio * 100.0),
                        theme.text,
                        12.0,
                        false,
                    ))
                    .child(label(
                        &reg,
                        format!(
                            "Above: {:.1}s · Below: {:.1}s",
                            fit.original.demand.total_time_above_sec,
                            fit.original.demand.total_time_below_sec
                        ),
                        theme.muted_text,
                        11.0,
                        false,
                    ));

                let mut sug_card = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(2.0))
                    .p(px(6.0))
                    .rounded(px(4.0))
                    .bg(theme.card_bg);
                if let Some(sug) = &fit.suggested {
                    let tid_sug = item.track.id.clone();
                    let shift_val = sug.semitone_shift;
                    sug_card = sug_card
                        .child(label(
                            &reg,
                            format!("Suggested ({:+} st)", sug.semitone_shift),
                            theme.text,
                            12.0,
                            true,
                        ))
                        .child(label(
                            &reg,
                            format!("Inside range: {:.1}%", sug.fit_ratio * 100.0),
                            theme.text,
                            12.0,
                            false,
                        ))
                        .child(button(
                            &reg,
                            theme,
                            "insp-practice-suggested",
                            "Practice in Suggested Key",
                            true,
                            cx,
                            move |this, _, _, cx| {
                                this.ctrl.open_track_for_practice_with_shift(
                                    &tid_sug,
                                    None,
                                    Some(shift_val),
                                );
                                cx.notify();
                            },
                        ));
                }

                right_col = right_col.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.0))
                        .child(orig_card)
                        .child(sug_card),
                );
            }
        } else if view
            .ctrl
            .active_profile()
            .and_then(|p| p.comfortable_range)
            .is_none()
        {
            right_col = right_col.child(label(
                &reg,
                "Set your comfortable vocal range in Profile & Range to see personal fit and key suggestions.",
                theme.muted_text,
                12.0,
                false,
            ));
        }
    } else {
        right_col = right_col.child(label(
            &reg,
            "Select a track to inspect its detected range, sustained extremes, and key fit.",
            theme.muted_text,
            12.0,
            false,
        ));
    }

    root.child(
        div()
            .flex()
            .flex_row()
            .flex_1()
            .gap(px(10.0))
            .child(left_col)
            .child(right_col),
    )
    .into_any_element()
}

pub fn render_practice_view(
    view: &mut GpuiRustyVoiceView,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();
    let Some(track) = view.ctrl.loaded_track.clone() else {
        return div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(label(&reg, "No Track Loaded", theme.text, 18.0, true))
            .child(label(
                &reg,
                "Select a track in the Library to start practising.",
                theme.muted_text,
                13.0,
                false,
            ))
            .child(button(
                &reg,
                theme,
                "prac-go-lib",
                "Go to Library",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.set_active_tab(ActiveTab::Library);
                    cx.notify();
                },
            ))
            .into_any_element();
    };

    // Header strip
    let mut header = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(label(&reg, track.title.clone(), theme.text, 14.0, true))
        .child(label(
            &reg,
            track.artist.clone(),
            theme.muted_text,
            12.0,
            false,
        ))
        .child(vsep(theme))
        .child(label(
            &reg,
            format!(
                "{} / {}",
                fmt_mmss(view.ctrl.telemetry.position_sec),
                fmt_mmss(view.ctrl.telemetry.duration_sec)
            ),
            theme.text,
            12.0,
            false,
        ))
        .child(vsep(theme))
        .child(label(
            &reg,
            format!("Key: {:+} st", view.ctrl.telemetry.semitone_shift),
            theme.text,
            12.0,
            true,
        ))
        .child(vsep(theme))
        .child(label(
            &reg,
            format!("Speed: {:.0}%", view.ctrl.playback_speed * 100.0),
            theme.text,
            12.0,
            true,
        ))
        .child(vsep(theme))
        .child(label(
            &reg,
            format!("Out: {}", view.ctrl.telemetry.output_device_name),
            theme.muted_text,
            12.0,
            false,
        ));
    if view.ctrl.telemetry.count_in_active {
        header = header.child(label(&reg, "COUNT-IN…", theme.warning, 12.0, true));
    }
    if view.ctrl.telemetry.input_clipped {
        header = header.child(label(&reg, "CLIPPING!", theme.danger, 12.0, true));
    }

    let mut root = div()
        .flex()
        .flex_col()
        .size_full()
        .gap(px(5.0))
        .child(header);

    // Microphone denial recovery banner (AUD-02)
    if let MicStatus::Denied { reason } = view.ctrl.telemetry.mic_status.clone() {
        root = root.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .p(px(5.0))
                .rounded(px(4.0))
                .bg(theme.banner_bg)
                .child(label(
                    &reg,
                    format!(
                        "Microphone unavailable (playback & melody review still work): {reason}"
                    ),
                    theme.danger,
                    12.0,
                    false,
                ))
                .child(button(
                    &reg,
                    theme,
                    "prac-retry-mic",
                    "Retry Mic",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.retry_mic_access();
                        cx.notify();
                    },
                )),
        );
    }

    // Playback leakage warning banner
    if view.ctrl.playback_leakage_warning {
        root = root.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .p(px(5.0))
                .rounded(px(4.0))
                .bg(theme.banner_bg)
                .child(label(
                    &reg,
                    "Playback leakage detected in microphone during listen-only test. Use headphones for accurate scoring.",
                    theme.warning,
                    12.0,
                    false,
                ))
                .child(button(
                    &reg,
                    theme,
                    "prac-dismiss-leak",
                    "Dismiss Leakage Warning",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.playback_leakage_warning = false;
                        cx.notify();
                    },
                )),
        );
    }

    // Update vertical scale during rests
    let comfortable_range = view.ctrl.active_profile().and_then(|p| p.comfortable_range);
    let notes_snapshot = view.ctrl.active_notes().to_vec();
    // Targets follow the key and the practised octave; playback follows the key only (Plan 11).
    let target_shift = view.ctrl.target_shift();
    update_vertical_scale_for_rest(
        &mut view.ctrl.piano_roll,
        &notes_snapshot,
        view.ctrl.telemetry.position_sec,
        target_shift,
    );

    // Main Piano Roll canvas
    let roll = render_piano_roll(
        &reg,
        *theme,
        view.ctrl.piano_roll.clone(),
        notes_snapshot.clone(),
        view.ctrl.loaded_raw_contour.clone(),
        view.ctrl.live_trace.clone(),
        view.ctrl.telemetry.position_sec,
        target_shift,
        view.ctrl.difficulty,
        comfortable_range,
        view.ctrl.active_loop,
        280.0,
        view.piano_roll_bounds.clone(),
        cx,
    );

    // Whole-song overview bar ("Song overview")
    let overview_duration_sec = if view.ctrl.telemetry.duration_sec > 0.0 {
        view.ctrl.telemetry.duration_sec
    } else {
        track.duration_sec
    };
    let overview = render_song_overview(
        &reg,
        *theme,
        notes_snapshot.clone(),
        overview_duration_sec,
        view.ctrl.telemetry.position_sec,
        target_shift,
        comfortable_range,
        view.ctrl.active_loop,
        track.sample_rate_hz,
        view.overview_bounds.clone(),
        cx,
    );

    root = root.child(roll).child(overview);

    // Transport, Key Shift, Mode & Mix bar
    let playing = view.ctrl.telemetry.playing;
    let loop_on = view.ctrl.active_loop.is_some_and(|l| l.enabled);
    let has_loop = view.ctrl.active_loop.is_some();
    let count_in = view.ctrl.count_in_enabled;
    let shift = view.ctrl.telemetry.semitone_shift;
    let speed = view.ctrl.playback_speed;
    let progressive = view.ctrl.progressive_tempo;
    let mode = view.ctrl.telemetry.mode;
    let has_stems = view.ctrl.loaded_has_stems;
    let guide_lvl = view.ctrl.telemetry.guide_vocal_level;
    let vol = view.ctrl.telemetry.master_volume;

    let mut transport_bar = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(5.0))
        .child(if playing {
            button(
                &reg,
                theme,
                "prac-pause",
                "⏸ Pause (Space)",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.pause();
                    cx.notify();
                },
            )
        } else {
            button(
                &reg,
                theme,
                "prac-play",
                "▶ Play (Space)",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.play();
                    cx.notify();
                },
            )
        })
        .child(button(
            &reg,
            theme,
            "prac-restart",
            "↺ Restart Phrase (R)",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.restart_phrase();
                cx.notify();
            },
        ))
        .child(toggle_button(
            &reg,
            theme,
            "prac-loop-toggle",
            if loop_on {
                "Loop A–B: ON"
            } else {
                "Loop A–B: OFF"
            },
            loop_on,
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.toggle_loop();
                cx.notify();
            },
        ));

    if has_loop {
        transport_bar = transport_bar.child(button(
            &reg,
            theme,
            "prac-loop-clear",
            "Clear Loop",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.set_loop_region(None);
                cx.notify();
            },
        ));
    }

    transport_bar = transport_bar
        .child(checkbox(
            &reg,
            theme,
            "prac-count-in",
            "2s Count-In",
            count_in,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_count_in_enabled(!count_in);
                cx.notify();
            },
        ))
        .child(vsep(theme))
        .child(label(&reg, "Key:", theme.muted_text, 12.0, false))
        .child(button(
            &reg,
            theme,
            "prac-key-down",
            "−",
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_semitone_shift(shift - 1);
                cx.notify();
            },
        ))
        .child(label(&reg, format!("{shift:+} st"), theme.text, 12.0, true))
        .child(button(
            &reg,
            theme,
            "prac-key-up",
            "+",
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_semitone_shift(shift + 1);
                cx.notify();
            },
        ));
    if shift != 0 {
        transport_bar = transport_bar.child(button(
            &reg,
            theme,
            "prac-key-zero",
            "0",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.set_semitone_shift(0);
                cx.notify();
            },
        ));
    }

    // Practised octave (PRD P1, Plan 11): moves the targets, never the playback.
    let octave = view.ctrl.octave_shift;
    transport_bar = transport_bar
        .child(vsep(theme))
        .child(button(
            &reg,
            theme,
            "prac-octave-down",
            "Octave Down",
            octave > MIN_OCTAVE_SHIFT,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_octave_shift(octave - 1);
                cx.notify();
            },
        ))
        .child(label(&reg, octave_readout(octave), theme.text, 12.0, true))
        .child(button(
            &reg,
            theme,
            "prac-octave-up",
            "Octave Up",
            octave < MAX_OCTAVE_SHIFT,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_octave_shift(octave + 1);
                cx.notify();
            },
        ));
    if let Some(fit) = view.ctrl.practice_range_fit() {
        transport_bar = transport_bar.child(label(
            &reg,
            range_fit_readout(&fit),
            theme.text,
            12.0,
            false,
        ));
    }

    // Pitch-preserving playback speed, 50–100% in 5% steps (PRD P1, Plan 8)
    transport_bar = transport_bar
        .child(vsep(theme))
        .child(label(&reg, "Speed:", theme.muted_text, 12.0, false))
        .child(button(
            &reg,
            theme,
            "prac-speed-down",
            "Slower",
            speed > MIN_PLAYBACK_SPEED + 1e-9,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_playback_speed(speed - 0.05);
                cx.notify();
            },
        ))
        .child(button(
            &reg,
            theme,
            "prac-speed-up",
            "Faster",
            speed < MAX_PLAYBACK_SPEED - 1e-9,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_playback_speed(speed + 0.05);
                cx.notify();
            },
        ))
        .child(checkbox(
            &reg,
            theme,
            "prac-progressive-tempo",
            "Progressive Tempo",
            progressive,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_progressive_tempo(!progressive);
                cx.notify();
            },
        ));

    transport_bar = transport_bar
        .child(vsep(theme))
        .child(toggle_button(
            &reg,
            theme,
            "prac-mode-listen",
            "Listen",
            mode == PracticeMode::ListenOnly,
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.set_practice_mode(PracticeMode::ListenOnly);
                cx.notify();
            },
        ))
        .child(toggle_button(
            &reg,
            theme,
            "prac-mode-sing",
            "Sing Along",
            mode == PracticeMode::SingAlong,
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.set_practice_mode(PracticeMode::SingAlong);
                cx.notify();
            },
        ))
        .child(toggle_button(
            &reg,
            theme,
            "prac-mode-reduced",
            "Reduced Vocal",
            mode == PracticeMode::ReducedVocal,
            has_stems,
            cx,
            |this, _, _, cx| {
                this.ctrl.set_practice_mode(PracticeMode::ReducedVocal);
                cx.notify();
            },
        ));

    if has_stems {
        transport_bar = transport_bar
            .child(label(
                &reg,
                format!("Guide {:.0}%", guide_lvl * 100.0),
                theme.muted_text,
                11.0,
                false,
            ))
            .child(button(
                &reg,
                theme,
                "prac-guide-down",
                "Guide −",
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.set_guide_vocal_level((guide_lvl - 0.1).max(0.0));
                    cx.notify();
                },
            ))
            .child(button(
                &reg,
                theme,
                "prac-guide-up",
                "Guide +",
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.set_guide_vocal_level((guide_lvl + 0.1).min(1.0));
                    cx.notify();
                },
            ));
    } else {
        transport_bar = transport_bar.child(label(
            &reg,
            "(No separated stems — original playback active)",
            theme.muted_text,
            11.0,
            false,
        ));
    }

    transport_bar = transport_bar
        .child(vsep(theme))
        .child(label(
            &reg,
            format!("Vol {:.0}%", vol * 100.0),
            theme.muted_text,
            11.0,
            false,
        ))
        .child(button(
            &reg,
            theme,
            "prac-vol-down",
            "Vol −",
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_master_volume((vol - 0.1).max(0.0));
                cx.notify();
            },
        ))
        .child(button(
            &reg,
            theme,
            "prac-vol-up",
            "Vol +",
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_master_volume((vol + 0.1).min(1.2));
                cx.notify();
            },
        ));

    // Utility bar: Difficulty, Span, Lock, Contour, Edit Melody, Loop Preset
    let diff = view.ctrl.difficulty;
    let v_locked = view.ctrl.piano_roll.vertical_locked;
    let show_contour = view.ctrl.piano_roll.show_raw_contour;
    let show_editor = view.ctrl.show_melody_editor;
    let loop_name_focus = view.focus_for(TextFieldId::LoopName);
    let loop_name_focused = loop_name_focus.is_focused(window);
    let loop_name_val = view.ctrl.loop_preset_name.clone();

    let mut util_bar = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(5.0))
        .child(label(&reg, "Tolerance:", theme.muted_text, 12.0, false))
        .child(button(
            &reg,
            theme,
            "prac-diff-cycle",
            diff.label(),
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.difficulty = match this.ctrl.difficulty {
                    Difficulty::Beginner => Difficulty::Standard,
                    Difficulty::Standard => Difficulty::Advanced,
                    Difficulty::Advanced => Difficulty::Beginner,
                };
                cx.notify();
            },
        ))
        .child(vsep(theme))
        .child(checkbox(
            &reg,
            theme,
            "prac-lock-pitch",
            "Lock Pitch Scale",
            v_locked,
            cx,
            |this, _, _, cx| {
                this.ctrl.piano_roll.vertical_locked = !this.ctrl.piano_roll.vertical_locked;
                cx.notify();
            },
        ))
        .child(checkbox(
            &reg,
            theme,
            "prac-vibrato",
            "Vibrato Contour",
            show_contour,
            cx,
            |this, _, _, cx| {
                this.ctrl.piano_roll.show_raw_contour = !this.ctrl.piano_roll.show_raw_contour;
                cx.notify();
            },
        ))
        .child(vsep(theme))
        .child(toggle_button(
            &reg,
            theme,
            "prac-edit-melody",
            "Edit Melody (ANA-04)",
            show_editor,
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.show_melody_editor = !this.ctrl.show_melody_editor;
                cx.notify();
            },
        ))
        .child(vsep(theme))
        .child(label(&reg, "Loop name:", theme.muted_text, 12.0, false))
        .child(text_input(
            &reg,
            theme,
            "prac-loop-name-input",
            "Loop name",
            "Loop name",
            &loop_name_val,
            120.0,
            loop_name_focus,
            loop_name_focused,
            cx,
            |this, window, cx| this.focus_text_field(TextFieldId::LoopName, window, cx),
            |this, ev, window, cx| {
                this.handle_text_key(TextFieldId::LoopName, ev, window, cx);
            },
        ))
        .child(button(
            &reg,
            theme,
            "prac-save-preset",
            "Save Loop / Key",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.save_current_preset();
                cx.notify();
            },
        ));

    if !view.ctrl.saved_presets.is_empty() {
        let presets = view.ctrl.saved_presets.clone();
        for (idx, preset) in presets.into_iter().take(4).enumerate() {
            let p_label = format!("{} ({:+} st)", preset.name, preset.semitone_shift);
            util_bar = util_bar.child(button(
                &reg,
                theme,
                ("prac-load-preset", idx),
                p_label,
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.apply_preset(&preset);
                    cx.notify();
                },
            ));
        }
    }

    if let Some(notice) = view.ctrl.unreadable_presets_readout() {
        util_bar = util_bar
            .child(label(&reg, notice, theme.text, 12.0, false))
            .child(button(
                &reg,
                theme,
                "prac-delete-unreadable",
                "Delete Unreadable Presets",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.request_delete_unreadable_presets();
                    cx.notify();
                },
            ));
    }

    root = root.child(transport_bar).child(util_bar).child(hsep(theme));

    // Accessible Target Notes list (Plan 4 Slice 4)
    if !notes_snapshot.is_empty() {
        let mut notes_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .child(label(&reg, "Target Notes:", theme.text, 12.0, true));
        for (idx, note) in notes_snapshot.iter().take(16).enumerate() {
            let shifted = note.shifted_midi(target_shift);
            let name = midi_to_note_name(shifted);
            let status_suffix = if note.excluded {
                " (excluded)"
            } else if note.confidence == ConfidenceClass::Ambiguous && !note.user_approved {
                " (uncertain)"
            } else {
                ""
            };
            let n_label = format!(
                "Note #{} {} @ {}{status_suffix}",
                note.id,
                name,
                fmt_mmss(note.start_sec)
            );
            let selected = view.ctrl.piano_roll.selected_note_id == Some(note.id);
            let nid = note.id;
            notes_row = notes_row.child(toggle_button(
                &reg,
                theme,
                ("target-note", idx),
                n_label,
                selected,
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.piano_roll.selected_note_id = Some(nid);
                    this.ctrl.trigger_reference_tone(shifted, 0.75);
                    cx.notify();
                },
            ));
        }
        root = root.child(notes_row).child(hsep(theme));
    }

    // Bottom split: Melody Editor OR Phrase Summary + Attempt History
    let left_bottom = if view.ctrl.show_melody_editor {
        render_melody_editor_panel(view, theme, track.sample_rate_hz, cx)
    } else {
        render_phrase_summary_panel(view, theme, cx)
    };
    let right_bottom = render_attempt_history_panel(view, theme, cx);

    root.child(
        div()
            .flex()
            .flex_row()
            .flex_1()
            .gap(px(10.0))
            .child(left_bottom)
            .child(right_bottom),
    )
    .into_any_element()
}

/// MIDI melody import, alignment and export (Plan 13).
fn render_midi_controls(
    view: &GpuiRustyVoiceView,
    theme: &Theme,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();
    let unavailable = view.ctrl.midi_unavailable_reason();
    let row = || {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(5.0))
    };
    let buttons = row()
        .child(button(
            &reg,
            theme,
            "ed-midi-import",
            "Import MIDI…",
            unavailable.is_none(),
            cx,
            |_, _, _, cx| {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Import MIDI Melody (MID, MIDI)".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(files))) = rx.await
                        && let Some(path) = files.first()
                    {
                        let _ = this.update(cx, |this, cx| {
                            this.ctrl.import_melody_midi(path);
                            cx.notify();
                        });
                    }
                })
                .detach();
            },
        ))
        .child(button(
            &reg,
            theme,
            "ed-midi-export",
            "Export MIDI…",
            unavailable.is_none(),
            cx,
            |this, _, _, cx| {
                let folder = dirs::document_dir()
                    .or_else(dirs::home_dir)
                    .unwrap_or_default();
                let name = this.ctrl.midi_export_file_name();
                let rx = cx.prompt_for_new_path(&folder, Some(&name));
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(path))) = rx.await {
                        let _ = this.update(cx, |this, cx| {
                            this.ctrl.export_melody_midi(&path);
                            cx.notify();
                        });
                    }
                })
                .detach();
            },
        ))
        .child(button(
            &reg,
            theme,
            "ed-midi-align",
            "Start Melody at Playhead",
            !view.ctrl.active_notes().is_empty(),
            cx,
            |this, _, _, cx| {
                this.ctrl.start_melody_at_playhead();
                cx.notify();
            },
        ));
    let mut controls = div().flex().flex_col().gap(px(5.0)).child(buttons);
    if let Some(reason) = unavailable {
        return controls
            .child(label(&reg, reason, theme.muted_text, 12.0, false))
            .into_any_element();
    }
    if !view.ctrl.midi_parts.is_empty() {
        let mut parts = row().child(label(&reg, "Choose the melody:", theme.text, 12.0, false));
        for (i, part) in view.ctrl.midi_parts.iter().enumerate() {
            parts = parts.child(button(
                &reg,
                theme,
                ("ed-midi-part", i),
                format!("Use part {}: {}", i + 1, part.label()),
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.use_midi_part(i);
                    cx.notify();
                },
            ));
        }
        controls = controls.child(parts);
    }
    if let Some(readout) = view.ctrl.melody_past_end_readout() {
        controls = controls.child(label(&reg, readout, theme.text, 12.0, false));
    }
    controls.into_any_element()
}

fn render_melody_editor_panel(
    view: &mut GpuiRustyVoiceView,
    theme: &Theme,
    sr: u32,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();
    let can_undo = view
        .ctrl
        .melody_editor
        .as_ref()
        .is_some_and(|e| e.can_undo());
    let can_redo = view
        .ctrl
        .melody_editor
        .as_ref()
        .is_some_and(|e| e.can_redo());
    let has_stems = view.ctrl.loaded_has_stems;
    let audition = view.ctrl.audition_vocal_only;
    let no_reset = view.ctrl.reset_unavailable_reason();

    let mut top_row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(5.0));
    if has_stems {
        top_row = top_row.child(checkbox(
            &reg,
            theme,
            "ed-audition",
            "Audition Estimated Vocal Only",
            audition,
            cx,
            move |this, _, _, cx| {
                this.ctrl.set_audition_vocal_only(!audition);
                cx.notify();
            },
        ));
    }
    top_row = top_row
        .child(button(
            &reg,
            theme,
            "ed-undo",
            "Undo",
            can_undo,
            cx,
            |this, _, _, cx| {
                if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                    ed.undo();
                    cx.notify();
                }
            },
        ))
        .child(button(
            &reg,
            theme,
            "ed-redo",
            "Redo",
            can_redo,
            cx,
            |this, _, _, cx| {
                if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                    ed.redo();
                    cx.notify();
                }
            },
        ))
        .child(button(
            &reg,
            theme,
            "ed-reset",
            "Reset to Auto",
            no_reset.is_none(),
            cx,
            |this, _, _, cx| {
                if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                    ed.reset_to_automatic();
                    cx.notify();
                }
            },
        ))
        .child(button(
            &reg,
            theme,
            "ed-save-rev",
            "Save Revision",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.save_current_melody_revision();
                cx.notify();
            },
        ));

    let mut panel = div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(5.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            "Melody Editor (ANA-04)",
            theme.text,
            14.0,
            true,
        ))
        .child(top_row)
        .children(no_reset.map(|reason| label(&reg, reason, theme.muted_text, 12.0, false)))
        .child(render_midi_controls(view, theme, cx));

    if let Some(note_id) = view.ctrl.piano_roll.selected_note_id
        && let Some(note) = view
            .ctrl
            .active_notes()
            .iter()
            .find(|n| n.id == note_id)
            .cloned()
    {
        panel = panel.child(label(
            &reg,
            format!(
                "Selected Note #{}: {} ({:.2}s – {:.2}s, {:?})",
                note.id,
                midi_to_note_name(note.midi_center),
                note.start_sec,
                note.end_sec,
                note.confidence
            ),
            theme.text,
            12.0,
            false,
        ));
        let nid = note.id;
        let midi = note.midi_center;
        let start = note.start_sec;
        let end = note.end_sec;
        let excl = note.excluded;

        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(5.0))
                .child(button(
                    &reg,
                    theme,
                    "ed-pitch-down",
                    "Pitch −1 st",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                            ed.move_note_pitch(nid, midi - 1.0);
                            cx.notify();
                        }
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "ed-pitch-up",
                    "Pitch +1 st",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                            ed.move_note_pitch(nid, midi + 1.0);
                            cx.notify();
                        }
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "ed-start-minus",
                    "Start −0.1s",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                            ed.adjust_note_bounds(nid, (start - 0.1).max(0.0), end);
                            cx.notify();
                        }
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "ed-end-plus",
                    "End +0.1s",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                            ed.adjust_note_bounds(nid, start, end + 0.1);
                            cx.notify();
                        }
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "ed-approve",
                    "Approve Reliable",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                            ed.approve_note(nid);
                            cx.notify();
                        }
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "ed-exclude",
                    if excl {
                        "Include Target"
                    } else {
                        "Mark Accompaniment"
                    },
                    true,
                    cx,
                    move |this, _, _, cx| {
                        if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                            ed.set_excluded(nid, !excl);
                            cx.notify();
                        }
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "ed-delete",
                    "Delete Note",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        if let Some(ed) = this.ctrl.melody_editor.as_mut() {
                            ed.delete_note(nid);
                            this.ctrl.piano_roll.selected_note_id = None;
                            cx.notify();
                        }
                    },
                )),
        );
    } else {
        panel = panel.child(label(
            &reg,
            "Click any target bar (or striped uncertain note) on the piano roll to edit it.",
            theme.muted_text,
            12.0,
            false,
        ));
    }

    panel
        .child(button(
            &reg,
            theme,
            "ed-insert-note",
            "Insert Note at Playhead (A3, 1.0s)",
            true,
            cx,
            move |this, _, _, cx| {
                let start = this.ctrl.telemetry.position_sec;
                if let Some(ed) = this.ctrl.melody_editor.as_mut()
                    && let Some(new_id) = ed.insert_note(start, start + 1.0, sr, 57.0)
                {
                    this.ctrl.piano_roll.selected_note_id = Some(new_id);
                    cx.notify();
                }
            },
        ))
        .into_any_element()
}

fn render_phrase_summary_panel(
    view: &mut GpuiRustyVoiceView,
    theme: &Theme,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();
    let mut panel = div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(5.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            "Phrase Summary & Coaching (SCO-01)",
            theme.text,
            14.0,
            true,
        ));

    if let Some(sum) = view.ctrl.last_score_summary.clone() {
        if sum.unscored {
            return panel
                .child(label(
                    &reg,
                    "Unscored session (microphone unavailable/denied).",
                    theme.warning,
                    12.0,
                    false,
                ))
                .into_any_element();
        }
        if sum.incomplete {
            panel = panel.child(label(
                &reg,
                "Attempt interrupted (incomplete).",
                theme.danger,
                12.0,
                false,
            ));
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

        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(label(
                    &reg,
                    format!("Overall: {overall}"),
                    theme.text,
                    13.0,
                    true,
                ))
                .child(vsep(theme))
                .child(label(
                    &reg,
                    format!("Accuracy: {acc}"),
                    theme.text,
                    12.0,
                    false,
                ))
                .child(vsep(theme))
                .child(label(
                    &reg,
                    format!("Coverage: {cov}"),
                    theme.text,
                    12.0,
                    false,
                ))
                .child(vsep(theme))
                .child(label(
                    &reg,
                    format!("Bias: {bias}"),
                    theme.text,
                    12.0,
                    false,
                )),
        );

        // Entry timing stays a separate line from the pitch figures (Plan 9).
        panel = panel.child(label(
            &reg,
            timing_readout(sum.timing.as_ref()),
            theme.text,
            12.0,
            false,
        ));
        if let Some(coach) = sum.timing.as_ref().and_then(|t| t.coaching.as_ref()) {
            panel = panel.child(label(&reg, coach.message.clone(), theme.text, 12.0, false));
        }

        if let Some((s, e)) = sum.strongest_phrase_sec {
            panel = panel.child(label(
                &reg,
                format!("Strongest passage: {} – {}", fmt_mmss(s), fmt_mmss(e)),
                theme.muted_text,
                12.0,
                false,
            ));
        }

        if let Some(coach) = &sum.largest_repeatable_error {
            let replay = coach.replay_sec;
            panel = panel
                .child(label(
                    &reg,
                    coach.message.clone(),
                    theme.warning,
                    12.0,
                    false,
                ))
                .child(button(
                    &reg,
                    theme,
                    "sum-retry-problem",
                    "↺ Retry Problem Passage",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        this.ctrl.retry_passage(replay - 1.5, replay + 4.5);
                        cx.notify();
                    },
                ));
        } else if let Some(first) = sum.missed_notes.first() {
            let s = first.start_sec;
            let e = first.end_sec;
            panel = panel
                .child(label(
                    &reg,
                    format!(
                        "Missed note: {} at {} (click Retry to loop it).",
                        first.target_name,
                        fmt_mmss(first.start_sec)
                    ),
                    theme.text,
                    12.0,
                    false,
                ))
                .child(button(
                    &reg,
                    theme,
                    "sum-retry-missed",
                    "↺ Retry Missed Note",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        this.ctrl.retry_passage(s - 1.5, e + 2.0);
                        cx.notify();
                    },
                ));
        }
    } else {
        panel = panel.child(label(
            &reg,
            "Sing a phrase or complete a loop pass to see accuracy, coverage, bias, and repeatable coaching tips.",
            theme.muted_text,
            12.0,
            false,
        ));
    }

    panel.into_any_element()
}

fn render_attempt_history_panel(
    view: &mut GpuiRustyVoiceView,
    theme: &Theme,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();
    let shift = view.ctrl.telemetry.semitone_shift;
    let diff = view.ctrl.difficulty;
    let matching: Vec<_> = view
        .ctrl
        .comparable_attempts()
        .into_iter()
        .cloned()
        .collect();

    let mut panel = div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(5.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            "Like-for-Like Attempt Comparison (HIS-01)",
            theme.text,
            14.0,
            true,
        ));
    if view.ctrl.record_takes {
        panel = panel.child(label(&reg, TAKES_NOTICE, theme.text, 12.0, false));
    }
    if view.ctrl.telemetry.take_playing {
        panel = panel.child(button(
            &reg,
            theme,
            "att-stop-take",
            "Stop Take",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.stop_take();
                cx.notify();
            },
        ));
    }
    if let Some(notice) = view.ctrl.unreadable_attempts_readout() {
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(label(&reg, notice, theme.text, 12.0, false))
                .child(button(
                    &reg,
                    theme,
                    "att-delete-unreadable",
                    "Delete Unreadable Attempts",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.request_delete_unreadable_attempts();
                        cx.notify();
                    },
                )),
        );
    }

    // Progress for this phrase (Plan 10): pitch and timing over like-for-like
    // attempts, tempo over the same phrase at any speed.
    let progress = view.ctrl.phrase_progress();
    if progress.any_attempts {
        let ladder = TempoLadder::default();
        for line in [
            pitch_trend_readout(&progress.pitch),
            timing_trend_readout(&progress.timing),
            tempo_reached_readout(progress.tempo_reached, &ladder),
        ] {
            panel = panel.child(label(&reg, line, theme.text, 12.0, false));
        }
    }

    if matching.is_empty() {
        return panel
            .child(label(
                &reg,
                format!(
                    "No comparable saved attempts yet for this phrase, melody revision, {:+} st{}, and {}.",
                    shift,
                    octave_context_suffix(view.ctrl.octave_shift),
                    diff.label()
                ),
                theme.muted_text,
                12.0,
                false,
            ))
            .into_any_element();
    }

    let total = matching.len();
    for (idx, att) in matching.into_iter().take(6).enumerate() {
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
        let id_reopen = att.id.clone();
        let id_delete = att.id.clone();

        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(label(
                &reg,
                format!(
                    "#{}: Overall {} · Acc {} · Cov {}{} · {} · rev {}",
                    total - idx,
                    overall,
                    acc,
                    cov,
                    timing,
                    att.completion_status,
                    rev_short
                ),
                theme.text,
                12.0,
                false,
            ))
            .child(button(
                &reg,
                theme,
                ("att-reopen", idx),
                "Reopen",
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.reopen_attempt(&id_reopen);
                    cx.notify();
                },
            ))
            .child(button(
                &reg,
                theme,
                ("att-delete", idx),
                "Delete",
                true,
                cx,
                move |this, _, _, cx| {
                    this.ctrl.request_delete_attempt(&id_delete);
                    cx.notify();
                },
            ));
        if view.ctrl.has_take(&att.id) {
            let number = total - idx;
            let id_play = att.id.clone();
            let id_delete_take = att.id.clone();
            row = row
                .child(button(
                    &reg,
                    theme,
                    ("att-play-take", idx),
                    format!("Play Take {number}"),
                    true,
                    cx,
                    move |this, _, _, cx| {
                        this.ctrl.play_take(&id_play);
                        cx.notify();
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    ("att-delete-take", idx),
                    format!("Delete Take {number}"),
                    true,
                    cx,
                    move |this, _, _, cx| {
                        this.ctrl.request_delete_take(&id_delete_take);
                        cx.notify();
                    },
                ));
        }
        panel = panel.child(row);
    }

    panel.into_any_element()
}

pub fn render_profile_view(
    view: &mut GpuiRustyVoiceView,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();
    let new_prof_focus = view.focus_for(TextFieldId::NewProfileName);
    let new_prof_focused = new_prof_focus.is_focused(window);
    let new_prof_val = view.ctrl.new_profile_name.clone();

    let mut prof_row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(label(
            &reg,
            "Active Profile:",
            theme.muted_text,
            12.0,
            false,
        ));

    for (idx, p) in view.ctrl.profiles.clone().into_iter().enumerate() {
        let active = p.id == view.ctrl.active_profile_id;
        let pid = p.id.clone();
        prof_row = prof_row.child(toggle_button(
            &reg,
            theme,
            ("prof-sel", idx),
            p.name.clone(),
            active,
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.switch_profile(pid.clone());
                cx.notify();
            },
        ));
    }

    prof_row = prof_row
        .child(vsep(theme))
        .child(text_input(
            &reg,
            theme,
            "prof-new-name",
            "New singer name",
            "New singer name",
            &new_prof_val,
            150.0,
            new_prof_focus,
            new_prof_focused,
            cx,
            |this, window, cx| this.focus_text_field(TextFieldId::NewProfileName, window, cx),
            |this, ev, window, cx| {
                this.handle_text_key(TextFieldId::NewProfileName, ev, window, cx);
            },
        ))
        .child(button(
            &reg,
            theme,
            "prof-add",
            "Add Profile",
            true,
            cx,
            |this, _, _, cx| {
                let name = this.ctrl.new_profile_name.clone();
                this.ctrl.add_profile(&name);
                cx.notify();
            },
        ));

    if view.ctrl.profiles.len() > 1 {
        prof_row = prof_row.child(button(
            &reg,
            theme,
            "prof-del",
            "Delete Active Profile",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.request_delete_profile();
                cx.notify();
            },
        ));
    }

    let mut root = div()
        .flex()
        .flex_col()
        .size_full()
        .gap(px(8.0))
        .child(label(
            &reg,
            "Singer Profiles & Vocal Range (PRO-01, PRO-02)",
            theme.text,
            16.0,
            true,
        ))
        .child(hsep(theme))
        .child(prof_row)
        .child(hsep(theme));

    if let Some(prof) = view.ctrl.active_profile().cloned() {
        let mut comfort_card = div()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(4.0))
            .p(px(8.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg)
            .border_1()
            .border_color(theme.border)
            .child(label(
                &reg,
                "Confirmed Comfortable Range",
                theme.text,
                13.0,
                true,
            ));
        if let Some(r) = prof.comfortable_range {
            comfort_card = comfort_card
                .child(label(&reg, r.label(), theme.accent, 18.0, true))
                .child(label(
                    &reg,
                    format!("Span: {:.0} semitones", r.span_semitones()),
                    theme.text,
                    12.0,
                    false,
                ));
        } else {
            comfort_card = comfort_card.child(label(
                &reg,
                "Not set (library remains browsable without fit rankings).",
                theme.muted_text,
                12.0,
                false,
            ));
        }
        if let Some(date) = &prof.assessment_date_utc {
            comfort_card = comfort_card.child(label(
                &reg,
                format!("Assessed: {date}"),
                theme.muted_text,
                11.0,
                false,
            ));
        }

        let mut obs_card = div()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(4.0))
            .p(px(8.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg)
            .border_1()
            .border_color(theme.border)
            .child(label(
                &reg,
                "Observed Singing Span (Read-Only)",
                theme.text,
                13.0,
                true,
            ));
        if let Some(r) = prof.observed_range {
            obs_card = obs_card
                .child(label(&reg, r.label(), theme.text, 18.0, true))
                .child(label(
                    &reg,
                    "Observed extremes are tracked separately; a single outlier never expands your comfortable range.",
                    theme.muted_text,
                    11.0,
                    false,
                ));
        } else {
            obs_card = obs_card.child(label(
                &reg,
                "No live singing observations recorded yet.",
                theme.muted_text,
                12.0,
                false,
            ));
        }

        root = root.child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(comfort_card)
                .child(obs_card),
        );
    }

    // Manual Comfortable Range Entry (PRO-01)
    let low_focus = view.focus_for(TextFieldId::LowNote);
    let low_focused = low_focus.is_focused(window);
    let low_val = view.ctrl.manual_low_text.clone();

    let high_focus = view.focus_for(TextFieldId::HighNote);
    let high_focused = high_focus.is_focused(window);
    let high_val = view.ctrl.manual_high_text.clone();

    let manual_card = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            "Manual Comfortable Range Entry (No Microphone Required)",
            theme.text,
            13.0,
            true,
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(label(&reg, "Low note:", theme.muted_text, 12.0, false))
                .child(text_input(
                    &reg,
                    theme,
                    "prof-low-note",
                    "Low note",
                    "A2",
                    &low_val,
                    76.0,
                    low_focus,
                    low_focused,
                    cx,
                    |this, window, cx| this.focus_text_field(TextFieldId::LowNote, window, cx),
                    |this, ev, window, cx| {
                        this.handle_text_key(TextFieldId::LowNote, ev, window, cx);
                    },
                ))
                .child(label(&reg, "High note:", theme.muted_text, 12.0, false))
                .child(text_input(
                    &reg,
                    theme,
                    "prof-high-note",
                    "High note",
                    "C4",
                    &high_val,
                    76.0,
                    high_focus,
                    high_focused,
                    cx,
                    |this, window, cx| this.focus_text_field(TextFieldId::HighNote, window, cx),
                    |this, ev, window, cx| {
                        this.handle_text_key(TextFieldId::HighNote, ev, window, cx);
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "prof-save-range",
                    "Save Comfortable Range",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.save_manual_range();
                        cx.notify();
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "prof-clear-range",
                    "Clear Range (Skip Profiling)",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.clear_comfortable_range();
                        cx.notify();
                    },
                )),
        );

    // Guided Microphone Range Exercise (PRO-02)
    let start_focus = view.focus_for(TextFieldId::RangeExerciseStart);
    let start_focused = start_focus.is_focused(window);
    let start_val = view.ctrl.range_exercise_start_text.clone();

    let mut ex_card = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            "Guided Microphone Range Exercise (PRO-02)",
            theme.text,
            13.0,
            true,
        ))
        .child(label(
            &reg,
            format!(
                "Plays reference notes stepping ascending then descending by semitones. Requires {} stable {:.0}-second holds within ±50 cents before suggesting a boundary.",
                REQUIRED_STABLE_ATTEMPTS, REQUIRED_STABLE_HOLD_SEC
            ),
            theme.muted_text,
            12.0,
            false,
        ));

    let is_active = view.ctrl.range_exercise.as_ref().is_some_and(|e| e.active);
    if !is_active {
        ex_card = ex_card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(label(
                    &reg,
                    "Easy starting note:",
                    theme.muted_text,
                    12.0,
                    false,
                ))
                .child(text_input(
                    &reg,
                    theme,
                    "prof-ex-start",
                    "Easy starting note",
                    "C4",
                    &start_val,
                    76.0,
                    start_focus,
                    start_focused,
                    cx,
                    |this, window, cx| {
                        this.focus_text_field(TextFieldId::RangeExerciseStart, window, cx)
                    },
                    |this, ev, window, cx| {
                        this.handle_text_key(TextFieldId::RangeExerciseStart, ev, window, cx);
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "prof-start-ex",
                    "Start Guided Exercise",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.start_range_exercise();
                        cx.notify();
                    },
                )),
        );
    } else if let Some(ex) = view.ctrl.range_exercise.clone() {
        let target_name = midi_to_note_name(ex.current_target_midi);
        let hold_frac = (ex.current_hold_sec / REQUIRED_STABLE_HOLD_SEC).clamp(0.0, 1.0) as f32;
        ex_card = ex_card
            .child(label(
                &reg,
                format!("Sing {} ({:?})", target_name, ex.direction),
                theme.accent,
                16.0,
                true,
            ))
            .child(progress_bar(
                theme,
                hold_frac,
                280.0,
                Some(format!(
                    "Hold {:.1}s / {:.0}s  |  Stable attempts: {} / {}",
                    ex.current_hold_sec,
                    REQUIRED_STABLE_HOLD_SEC,
                    ex.stable_attempts_on_current,
                    REQUIRED_STABLE_ATTEMPTS
                )),
            ));
        if let Some(est) = view.ctrl.telemetry.latest_pitch
            && let Some(m) = est.midi
        {
            ex_card = ex_card.child(label(
                &reg,
                format!("Live detected: {}", midi_to_note_name(m)),
                theme.text,
                12.0,
                false,
            ));
        }

        let mut btn_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.0))
            .child(button(
                &reg,
                theme,
                "prof-replay-ref",
                "🔊 Replay Reference Note",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.replay_range_reference();
                    cx.notify();
                },
            ))
            .child(button(
                &reg,
                theme,
                "prof-skip-dir",
                "Skip / Switch Direction",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.skip_or_switch_range_exercise();
                    cx.notify();
                },
            ))
            .child(button(
                &reg,
                theme,
                "prof-stop-ex",
                "Stop Exercise",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.stop_range_exercise();
                    cx.notify();
                },
            ));
        if let Some(sug) = ex.suggested_range {
            btn_row = btn_row.child(button(
                &reg,
                theme,
                "prof-confirm-sug",
                format!("Confirm Suggested Range ({})", sug.label()),
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.confirm_suggested_range();
                    cx.notify();
                },
            ));
        }
        ex_card = ex_card.child(btn_row);
    }

    // Range warm-up generated from the comfortable range (Plan 12)
    let mut warmup_card = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(&reg, "Range Warm-up", theme.text, 13.0, true))
        .child(label(
            &reg,
            format!(
                "Climbs a five-note scale one semitone at a time inside your comfortable range. Hold each note within ±50 cents for {WARMUP_HOLD_SEC:.1} s to move on."
            ),
            theme.muted_text,
            12.0,
            false,
        ));
    let warmup_running = view.ctrl.warmup.as_ref().is_some_and(|w| w.active);
    if let Some(w) = view.ctrl.warmup.clone().filter(|_| warmup_running) {
        let hold_frac = (w.hold_sec / WARMUP_HOLD_SEC).clamp(0.0, 1.0) as f32;
        warmup_card = warmup_card
            .child(label(&reg, warmup_prompt(&w), theme.accent, 16.0, true))
            .child(progress_bar(
                theme,
                hold_frac,
                280.0,
                Some(format!(
                    "Warm-up hold {:.1}s / {WARMUP_HOLD_SEC:.1}s",
                    w.hold_sec
                )),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(button(
                        &reg,
                        theme,
                        "prof-warmup-replay",
                        "Replay Warm-up Note",
                        true,
                        cx,
                        |this, _, _, cx| {
                            this.ctrl.replay_warmup_note();
                            cx.notify();
                        },
                    ))
                    .child(button(
                        &reg,
                        theme,
                        "prof-warmup-skip",
                        "Skip Warm-up Note",
                        true,
                        cx,
                        |this, _, _, cx| {
                            this.ctrl.skip_warmup_note();
                            cx.notify();
                        },
                    ))
                    .child(button(
                        &reg,
                        theme,
                        "prof-warmup-stop",
                        "Stop Warm-up",
                        true,
                        cx,
                        |this, _, _, cx| {
                            this.ctrl.stop_warmup();
                            cx.notify();
                        },
                    )),
            );
    } else {
        let reason = view.ctrl.warmup_unavailable_reason();
        warmup_card = warmup_card.child(button(
            &reg,
            theme,
            "prof-warmup-start",
            "Start Warm-up",
            reason.is_none(),
            cx,
            |this, _, _, cx| {
                this.ctrl.start_warmup();
                cx.notify();
            },
        ));
        if let Some(reason) = reason {
            warmup_card = warmup_card.child(label(&reg, reason, theme.muted_text, 12.0, false));
        }
        if let Some(w) = view.ctrl.warmup.as_ref() {
            warmup_card =
                warmup_card.child(label(&reg, warmup_summary(w), theme.text, 12.0, false));
        }
    }

    root.child(manual_card)
        .child(ex_card)
        .child(warmup_card)
        .into_any_element()
}

/// The take recording switch, or why it is unavailable (Plan 14).
fn render_take_switch(
    view: &GpuiRustyVoiceView,
    theme: &Theme,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();
    let row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0));
    if let Some(reason) = view.ctrl.take_recording_unavailable_reason() {
        return row
            .child(label(&reg, reason, theme.muted_text, 12.0, false))
            .into_any_element();
    }
    let on = view.ctrl.record_takes;
    row.child(checkbox(
        &reg,
        theme,
        "aud-record-takes",
        "Record Takes",
        on,
        cx,
        move |this, _, _, cx| {
            this.ctrl.set_record_takes(!on);
            cx.notify();
        },
    ))
    .child(label(
        &reg,
        takes_readout(view.ctrl.takes_bytes()),
        theme.muted_text,
        12.0,
        false,
    ))
    .into_any_element()
}

pub fn render_audio_view(
    view: &mut GpuiRustyVoiceView,
    theme: &Theme,
    _window: &mut Window,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let reg = view.semantics.clone();
    let outputs = view.ctrl.devices.outputs.clone();
    let inputs = view.ctrl.devices.inputs.clone();
    let sel_out = view.ctrl.selected_output_id.clone();
    let sel_in = view.ctrl.selected_input_id.clone();
    let sel_ch = view.ctrl.selected_input_channel;

    // 1. Audio Endpoints card
    let mut out_row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(label(&reg, "Output Device:", theme.muted_text, 12.0, false))
        .child(toggle_button(
            &reg,
            theme,
            "aud-out-default",
            "System Default Output",
            sel_out.is_none(),
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.select_output_device(None);
                cx.notify();
            },
        ));
    for (idx, dev) in outputs.iter().enumerate() {
        let is_sel = sel_out.as_deref() == Some(dev.id.as_str());
        let tag = if dev.likely_bluetooth {
            " [Bluetooth]"
        } else {
            ""
        };
        let did = dev.id.clone();
        out_row = out_row.child(toggle_button(
            &reg,
            theme,
            ("aud-out-dev", idx),
            format!("{}{tag} ({} Hz)", dev.name, dev.default_sample_rate_hz),
            is_sel,
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.select_output_device(Some(did.clone()));
                cx.notify();
            },
        ));
    }
    out_row = out_row.child(button(
        &reg,
        theme,
        "aud-test-tone",
        "🔊 Play Test Tone (440 Hz)",
        true,
        cx,
        |this, _, _, cx| {
            this.ctrl.trigger_test_tone();
            cx.notify();
        },
    ));

    let mut in_row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(label(&reg, "Input Device:", theme.muted_text, 12.0, false))
        .child(toggle_button(
            &reg,
            theme,
            "aud-in-default",
            "System Default Input",
            sel_in.is_none(),
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.select_input_device(None, 0);
                cx.notify();
            },
        ));
    for (idx, dev) in inputs.iter().enumerate() {
        let is_sel = sel_in.as_deref() == Some(dev.id.as_str());
        let did = dev.id.clone();
        in_row = in_row.child(toggle_button(
            &reg,
            theme,
            ("aud-in-dev", idx),
            format!(
                "{} ({} ch, {} Hz)",
                dev.name, dev.channels, dev.default_sample_rate_hz
            ),
            is_sel,
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.select_input_device(Some(did.clone()), 0);
                cx.notify();
            },
        ));
    }

    let max_channels = sel_in
        .as_deref()
        .and_then(|id| inputs.iter().find(|d| d.id == id))
        .map_or(2, |d| d.channels.max(1));
    in_row = in_row.child(label(&reg, "Channel:", theme.muted_text, 12.0, false));
    for ch in 0..max_channels.min(4) {
        let dev_id = sel_in.clone();
        in_row = in_row.child(toggle_button(
            &reg,
            theme,
            ("aud-in-ch", usize::from(ch)),
            format!("Ch {}", ch + 1),
            sel_ch == ch,
            true,
            cx,
            move |this, _, _, cx| {
                this.ctrl.select_input_device(dev_id.clone(), ch);
                cx.notify();
            },
        ));
    }

    let note_str = view
        .ctrl
        .telemetry
        .latest_pitch
        .and_then(|p| p.midi.zip(p.freq_hz))
        .map_or_else(
            || "Detected: —".into(),
            |(m, hz)| format!("Detected: {} ({hz:.1} Hz)", midi_to_note_name(m)),
        );

    let mut endpoints_card = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(label(&reg, "Audio Endpoints", theme.text, 13.0, true))
                .child(button(
                    &reg,
                    theme,
                    "aud-refresh",
                    "Refresh Devices",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.refresh_devices();
                        cx.notify();
                    },
                )),
        )
        .child(out_row);

    if view.ctrl.telemetry.output_likely_bluetooth {
        endpoints_card = endpoints_card.child(label(
            &reg,
            "High-latency Bluetooth output detected. Wired headphones are recommended for tightest live pitch response; you may pair a separate USB microphone with Bluetooth playback.",
            theme.warning,
            12.0,
            false,
        ));
    }

    endpoints_card = endpoints_card.child(in_row).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(label(&reg, "Input Level:", theme.muted_text, 12.0, false))
            .child(progress_bar(
                theme,
                (view.ctrl.telemetry.input_rms * 4.0).clamp(0.0, 1.0),
                180.0,
                None,
            ))
            .child(if view.ctrl.telemetry.input_clipped {
                label(&reg, "CLIPPING", theme.danger, 12.0, true)
            } else {
                label(
                    &reg,
                    format!("Peak {:.2}", view.ctrl.telemetry.input_peak),
                    theme.muted_text,
                    12.0,
                    false,
                )
            })
            .child(vsep(theme))
            .child(label(&reg, note_str, theme.text, 12.0, true)),
    );

    if let MicStatus::Denied { reason } = view.ctrl.telemetry.mic_status.clone() {
        endpoints_card = endpoints_card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(label(&reg, reason, theme.danger, 12.0, false))
                .child(button(
                    &reg,
                    theme,
                    "aud-retry-mic",
                    "Retry Microphone Access",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.retry_mic_access();
                        cx.notify();
                    },
                )),
        );
    }

    // 2. Timing Calibration & Monitoring
    let manual_off = view.ctrl.manual_offset_ms_ui;
    let mon = view.ctrl.monitoring_enabled_ui;
    let gain = view.ctrl.monitoring_gain_ui;

    let mut cal_card = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            "Timing Calibration & Monitoring (AUD-03, AUD-04)",
            theme.text,
            13.0,
            true,
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(button(
                    &reg,
                    theme,
                    "aud-run-cal",
                    "Run Automatic Loopback Calibration",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.start_loopback_calibration();
                        cx.notify();
                    },
                ))
                .child(label(
                    &reg,
                    if view.ctrl.telemetry.calibrated {
                        format!(
                            "Calibrated ({:.1} ms measured)",
                            view.ctrl.telemetry.measured_offset_ms
                        )
                    } else {
                        "Uncalibrated for current route".into()
                    },
                    theme.text,
                    12.0,
                    false,
                )),
        );

    if let Some(msg) = &view.ctrl.calibration_status_msg {
        cal_card = cal_card.child(label(&reg, msg.clone(), theme.muted_text, 12.0, false));
    }

    cal_card = cal_card
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(label(
                    &reg,
                    format!("Manual Residual Offset: {manual_off:+.0} ms"),
                    theme.text,
                    12.0,
                    false,
                ))
                .child(button(
                    &reg,
                    theme,
                    "aud-off-minus",
                    "−5 ms",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        this.ctrl
                            .set_manual_offset_ms((manual_off - 5.0).max(-150.0));
                        cx.notify();
                    },
                ))
                .child(button(
                    &reg,
                    theme,
                    "aud-off-plus",
                    "+5 ms",
                    true,
                    cx,
                    move |this, _, _, cx| {
                        this.ctrl
                            .set_manual_offset_ms((manual_off + 5.0).min(150.0));
                        cx.notify();
                    },
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(checkbox(
                    &reg,
                    theme,
                    "aud-mon-toggle",
                    "Opt-in Headphone Monitoring (use headphones only to avoid feedback)",
                    mon,
                    cx,
                    move |this, _, _, cx| {
                        this.ctrl.set_monitoring(!mon, gain);
                        cx.notify();
                    },
                ))
                .child(label(
                    &reg,
                    format!("Monitor Gain: {:.0}%", gain * 100.0),
                    theme.muted_text,
                    12.0,
                    false,
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(label(
                    &reg,
                    format!(
                        "Callback health: {} underruns · {} overruns",
                        view.ctrl.telemetry.underrun_count, view.ctrl.telemetry.overrun_count
                    ),
                    theme.muted_text,
                    12.0,
                    false,
                ))
                .child(button(
                    &reg,
                    theme,
                    "aud-sim-loss",
                    "Test Device-Loss Safety (AUD-04)",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.simulate_device_loss("Simulated headphone unplug");
                        cx.notify();
                    },
                )),
        );

    // 3. Local Data, Disposable Cache & Privacy
    let used_mb = view.ctrl.stem_cache.total_bytes() as f64 / (1024.0 * 1024.0);
    let budget = view.ctrl.cache_budget_mb;
    let confirm_del = view.ctrl.confirm_delete_all;

    let mut priv_row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(button(
            &reg,
            theme,
            "aud-export-diag",
            "Export Redacted Diagnostics",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.export_redacted_diagnostics();
                cx.notify();
            },
        ));
    if !confirm_del {
        priv_row = priv_row.child(button(
            &reg,
            theme,
            "aud-delete-all",
            "Delete All Local Data…",
            true,
            cx,
            |this, _, _, cx| {
                this.ctrl.confirm_delete_all = true;
                cx.notify();
            },
        ));
    } else {
        priv_row = priv_row
            .child(label(
                &reg,
                "Confirm permanent deletion of library, profiles, edits & history?",
                theme.danger,
                12.0,
                true,
            ))
            .child(button(
                &reg,
                theme,
                "aud-confirm-del",
                "Yes, Delete All",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.delete_all_local_data();
                    cx.notify();
                },
            ))
            .child(button(
                &reg,
                theme,
                "aud-cancel-del",
                "Cancel",
                true,
                cx,
                |this, _, _, cx| {
                    this.ctrl.confirm_delete_all = false;
                    cx.notify();
                },
            ));
    }

    let mut priv_card = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(theme.panel_bg)
        .border_1()
        .border_color(theme.border)
        .child(label(
            &reg,
            "Local Data, Disposable Cache & Privacy",
            theme.text,
            13.0,
            true,
        ))
        .child(label(
            &reg,
            "100% local processing. Original audio files stay read-only. Microphone audio is saved only while Record Takes is on, and only on this computer.",
            theme.muted_text,
            12.0,
            false,
        ))
        .child(render_take_switch(view, theme, cx))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(label(
                    &reg,
                    format!("Disposable stem cache: {used_mb:.1} MiB / Budget: {budget} MiB"),
                    theme.text,
                    12.0,
                    false,
                ))
                .child(button(
                    &reg,
                    theme,
                    "aud-clear-cache",
                    "Clear Disposable Cache",
                    true,
                    cx,
                    |this, _, _, cx| {
                        this.ctrl.clear_stem_cache();
                        cx.notify();
                    },
                )),
        )
        .child(priv_row);

    if let Some(diag) = &view.ctrl.last_diagnostic_preview {
        priv_card = priv_card.child(label(&reg, diag.clone(), theme.muted_text, 11.0, false));
    }

    div()
        .flex()
        .flex_col()
        .size_full()
        .gap(px(8.0))
        .child(label(
            &reg,
            "Audio Setup, Timing Calibration & Privacy (AUD-01..04)",
            theme.text,
            16.0,
            true,
        ))
        .child(hsep(theme))
        .child(endpoints_card)
        .child(cal_card)
        .child(priv_card)
        .into_any_element()
}
