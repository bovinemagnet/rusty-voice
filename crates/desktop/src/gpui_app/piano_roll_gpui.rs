//! GPU-rendered GPUI piano roll and whole-song overview canvas sharing pure
//! timeline geometry from [`crate::piano_roll`] (PRD Section 3).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Corners, Edges, Font, Hsla, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Rgba, SharedString, TextAlign,
    TextRun, Window, canvas, div, fill, point, prelude::*, px, quad, size,
};
use rusty_voice_scoring::{
    ConfidenceClass, Difficulty, NoteEvent, PitchFrame, VocalRange, cents_error,
    format_deviation_feedback, midi_to_hz, midi_to_note_name,
};
use rusty_voice_transport::LoopRegion;

use crate::piano_roll::{
    PianoRollViewState, TracePoint, decimate_and_split_trace, visible_time_window,
};

use super::GpuiRustyVoiceView;
use super::semantic::{SemanticProbe, SemanticRegistry, Theme};

fn paint_line(window: &mut Window, p0: Point<Pixels>, p1: Point<Pixels>, width: f32, color: Rgba) {
    let mut builder = PathBuilder::stroke(px(width));
    builder.move_to(p0);
    builder.line_to(p1);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_text(
    window: &mut Window,
    cx: &mut gpui::App,
    origin: Point<Pixels>,
    text: String,
    font_size: f32,
    color: Rgba,
) {
    if text.is_empty() {
        return;
    }
    let font = Font {
        family: SharedString::from(".SystemUIFont"),
        ..Default::default()
    };
    let run = TextRun {
        len: text.len(),
        font,
        color: Hsla::from(color),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped =
        window
            .text_system()
            .shape_line(SharedString::from(text), px(font_size), &[run], None);
    let _ = shaped.paint(
        origin,
        px(font_size * 1.2),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// Renders the interactive horizontal scrolling (or reduced-motion paged) piano roll.
#[allow(clippy::too_many_arguments)]
pub fn render_piano_roll(
    reg: &SemanticRegistry,
    theme: Theme,
    state: PianoRollViewState,
    notes: Vec<NoteEvent>,
    raw_contour: Vec<PitchFrame>,
    singer_trace: Vec<TracePoint>,
    playhead_sec: f64,
    semitone_shift: i8,
    difficulty: Difficulty,
    comfortable_range: Option<VocalRange>,
    loop_region: Option<LoopRegion>,
    height_px: f32,
    roll_bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>>,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let notes_for_click = notes.clone();
    let state_for_click = state.clone();

    let roll_canvas = canvas(
        move |bounds, _window, _cx| {
            roll_bounds_cell.set(Some(bounds));
            bounds
        },
        move |bounds, _prepaint, window, cx| {
            let left: f32 = bounds.origin.x.into();
            let top: f32 = bounds.origin.y.into();
            let width: f32 = bounds.size.width.into();
            let height: f32 = bounds.size.height.into();
            if width <= 4.0 || height <= 4.0 {
                return;
            }
            let right = left + width;
            let bottom = top + height;

            let ruler_w = (58.0 * state.label_scale.clamp(0.85, 1.5)).min(width * 0.25);
            let grid_left = left + ruler_w;
            let grid_w = (right - grid_left).max(1.0);

            let ruler_rect = Bounds::new(point(px(left), px(top)), size(px(ruler_w), px(height)));
            let grid_rect =
                Bounds::new(point(px(grid_left), px(top)), size(px(grid_w), px(height)));

            window.paint_quad(fill(grid_rect, theme.roll_bg));
            window.paint_quad(fill(ruler_rect, theme.ruler_bg));

            let (t_start, t_end) =
                visible_time_window(playhead_sec, state.span_sec, state.reduced_motion);
            let low_m = state.view_low_midi;
            let high_m = state.view_high_midi.max(low_m + 6.0);

            let time_to_x = |t: f64| -> f32 {
                let frac = ((t - t_start) / (t_end - t_start)) as f32;
                grid_left + frac * grid_w
            };
            let midi_to_y = |m: f64| -> f32 {
                let frac = ((m - low_m) / (high_m - low_m)) as f32;
                bottom - frac * height
            };

            // 1. Shaded comfortable vocal range.
            if let Some(range) = comfortable_range {
                let y_top = midi_to_y(range.high_midi + 0.5).clamp(top, bottom);
                let y_bot = midi_to_y(range.low_midi - 0.5).clamp(top, bottom);
                if y_bot > y_top {
                    let shade = Bounds::new(
                        point(px(left), px(y_top)),
                        size(px(width), px(y_bot - y_top)),
                    );
                    window.paint_quad(fill(shade, theme.comfort_shade));
                }
            }

            // 2. Horizontal pitch gridlines & sticky pitch ruler labels.
            let min_int = low_m.floor() as i32;
            let max_int = high_m.ceil() as i32;
            let label_sz = 11.0 * state.label_scale;
            for m in min_int..=max_int {
                let y = midi_to_y(f64::from(m));
                if y < top || y > bottom {
                    continue;
                }
                let is_c = m.rem_euclid(12) == 0;
                paint_line(
                    window,
                    point(px(grid_left), px(y)),
                    point(px(right), px(y)),
                    if is_c { 1.4 } else { 0.6 },
                    if is_c {
                        theme.octave_line
                    } else {
                        theme.grid_line
                    },
                );

                let show_label = is_c
                    || (high_m - low_m <= 28.0
                        && matches!(m.rem_euclid(12), 0 | 2 | 4 | 5 | 7 | 9 | 11));
                if show_label {
                    let name = midi_to_note_name(f64::from(m));
                    paint_text(
                        window,
                        cx,
                        point(
                            px(left + 8.0),
                            px((y - label_sz * 0.6).clamp(top, bottom - 12.0)),
                        ),
                        name,
                        label_sz,
                        if is_c { theme.text } else { theme.muted_text },
                    );
                }
            }

            // 3. Vertical 1-second time gridlines.
            let first_sec = t_start.ceil() as i64;
            let last_sec = t_end.floor() as i64;
            for sec in first_sec..=last_sec {
                if sec < 0 {
                    continue;
                }
                let x = time_to_x(sec as f64);
                paint_line(
                    window,
                    point(px(x), px(top)),
                    point(px(x), px(bottom)),
                    0.7,
                    theme.grid_line,
                );
            }

            // 4. Active A–B loop shading.
            if let Some(lreg) = loop_region
                && lreg.enabled
            {
                let lx0 = time_to_x(lreg.start_sec()).clamp(grid_left, right);
                let lx1 = time_to_x(lreg.end_sec()).clamp(grid_left, right);
                if lx1 > lx0 {
                    let lrect =
                        Bounds::new(point(px(lx0), px(top)), size(px(lx1 - lx0), px(height)));
                    window.paint_quad(fill(lrect, theme.loop_shade));
                }
            }

            // 5. Target note bars + active tolerance corridor.
            let semitone_px = (height / (high_m - low_m) as f32).clamp(8.0, 32.0);
            let bar_half_h = (semitone_px * 0.42).max(5.0);
            let mut active_target: Option<&NoteEvent> = None;

            for note in &notes {
                if note.end_sec < t_start || note.start_sec > t_end {
                    continue;
                }
                let shifted = note.shifted_midi(semitone_shift);
                let x0 = time_to_x(note.start_sec).max(grid_left);
                let x1 = time_to_x(note.end_sec).min(right);
                if x1 <= x0 + 1.0 {
                    continue;
                }
                let y_mid = midi_to_y(shifted);
                let bar_top = (y_mid - bar_half_h).clamp(top, bottom);
                let bar_bot = (y_mid + bar_half_h).clamp(top, bottom);
                let bar_h = (bar_bot - bar_top).max(2.0);
                let bar = Bounds::new(point(px(x0), px(bar_top)), size(px(x1 - x0), px(bar_h)));

                let is_active = !note.excluded
                    && playhead_sec >= note.start_sec
                    && playhead_sec <= note.end_sec;
                if is_active {
                    active_target = Some(note);
                }
                let is_selected = state.selected_note_id == Some(note.id);

                if is_active && note.is_eligible() {
                    let tol_semi = difficulty.tolerance_cents() / 100.0;
                    let ty0 = midi_to_y(shifted + tol_semi).clamp(top, bottom);
                    let ty1 = midi_to_y(shifted - tol_semi).clamp(top, bottom);
                    if ty1 > ty0 {
                        let band =
                            Bounds::new(point(px(x0), px(ty0)), size(px(x1 - x0), px(ty1 - ty0)));
                        window.paint_quad(fill(band, theme.tolerance_band));
                    }
                }

                let bar_fill = if note.excluded {
                    theme.target_excluded
                } else if note.confidence == ConfidenceClass::Ambiguous && !note.user_approved {
                    theme.target_ambiguous_fill
                } else if is_active {
                    theme.target_active_fill
                } else {
                    theme.target_fill
                };

                let border_w = if is_selected { 2.5 } else { 1.0 };
                let border_col = if is_selected {
                    theme.text
                } else {
                    theme.target_stroke
                };
                window.paint_quad(quad(
                    bar,
                    Corners::all(px(4.0)),
                    bar_fill,
                    Edges::all(px(border_w)),
                    border_col,
                    gpui::BorderStyle::Solid,
                ));

                // Diagonal stripes for ambiguous/unapproved notes.
                if note.confidence == ConfidenceClass::Ambiguous
                    && !note.user_approved
                    && !note.excluded
                {
                    let step = 8.0_f32;
                    let mut sx = x0 - bar_h;
                    while sx < x1 {
                        let p0 = point(px(sx.max(x0)), px(bar_bot));
                        let p1 = point(px((sx + bar_h).min(x1)), px(bar_top));
                        paint_line(window, p0, p1, 1.5, theme.target_stripe);
                        sx += step;
                    }
                }

                if (x1 - x0) >= 28.0 && bar_h >= 12.0 {
                    let mut lbl = midi_to_note_name(shifted);
                    if note.excluded {
                        lbl.push_str(" (excl)");
                    } else if note.confidence == ConfidenceClass::Ambiguous && !note.user_approved {
                        lbl.push_str(" ?");
                    }
                    paint_text(
                        window,
                        cx,
                        point(px(x0 + 5.0), px(bar_top + 1.0)),
                        lbl,
                        10.5 * state.label_scale,
                        theme.accent_text,
                    );
                }
            }

            // 6. Optional raw expressive pitch contour overlay (ANA-03).
            if state.show_raw_contour && !raw_contour.is_empty() {
                let mut prev: Option<Point<Pixels>> = None;
                for frame in &raw_contour {
                    if frame.time_sec < t_start || frame.time_sec > t_end {
                        prev = None;
                        continue;
                    }
                    if let Some(m) = frame.midi {
                        let p = point(
                            px(time_to_x(frame.time_sec)),
                            px(midi_to_y(m + f64::from(semitone_shift))),
                        );
                        if let Some(p0) = prev {
                            let dx: f32 = (p.x - p0.x).into();
                            if dx.abs() < 24.0 {
                                paint_line(window, p0, p, 1.4, theme.contour);
                            }
                        }
                        prev = Some(p);
                    } else {
                        prev = None;
                    }
                }
            }

            // 7. Live singer trace (breaks cleanly at silence).
            let mut latest_visible_point: Option<TracePoint> = None;
            let trace_segments =
                decimate_and_split_trace(&singer_trace, t_start, t_end, 0.09, 2_500);
            for seg in &trace_segments {
                let mut prev_pos: Option<Point<Pixels>> = None;
                for &pt in seg {
                    let Some(m) = pt.midi else {
                        continue;
                    };
                    latest_visible_point = Some(pt);
                    let p = point(px(time_to_x(pt.song_sec)), px(midi_to_y(m)));
                    let in_tol = active_target.is_some_and(|t| {
                        let diff_c = (m - t.shifted_midi(semitone_shift)).abs() * 100.0;
                        diff_c <= difficulty.tolerance_cents()
                    });
                    let col = if in_tol {
                        theme.trace_hit
                    } else {
                        theme.trace_off
                    };
                    if let Some(p0) = prev_pos {
                        paint_line(window, p0, p, 3.0, col);
                    }
                    prev_pos = Some(p);
                }
            }

            // 8. Playhead line & live directional deviation readout.
            let px_x = time_to_x(playhead_sec).clamp(grid_left, right);
            paint_line(
                window,
                point(px(px_x), px(top)),
                point(px(px_x), px(bottom)),
                2.2,
                theme.playhead,
            );

            if let (Some(target), Some(pt)) = (active_target, latest_visible_point)
                && let Some(meas_hz) = pt.freq_hz
            {
                let target_midi = target.shifted_midi(semitone_shift);
                if let Some(c_err) = cents_error(meas_hz, midi_to_hz(target_midi)) {
                    let badge_text = format_deviation_feedback(target_midi, c_err);
                    let bx = (px_x + 10.0).min(right - 142.0).max(grid_left + 4.0);
                    let by = top + 12.0;
                    let brect = Bounds::new(point(px(bx), px(by)), size(px(136.0), px(24.0)));
                    window.paint_quad(quad(
                        brect,
                        Corners::all(px(4.0)),
                        theme.panel_bg,
                        Edges::all(px(1.0)),
                        theme.playhead,
                        gpui::BorderStyle::Solid,
                    ));
                    paint_text(
                        window,
                        cx,
                        point(px(bx + 8.0), px(by + 4.0)),
                        badge_text,
                        12.0 * state.label_scale,
                        theme.text,
                    );
                }
            }
        },
    )
    .size_full();

    let container = div()
        .id("gpui-piano-roll")
        .w_full()
        .h(px(height_px))
        .rounded(px(4.0))
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                this.blur_text_inputs(window, cx);
                let Some(bounds) = this.piano_roll_bounds.get() else {
                    return;
                };
                let left: f32 = bounds.origin.x.into();
                let top: f32 = bounds.origin.y.into();
                let width: f32 = bounds.size.width.into();
                let height: f32 = bounds.size.height.into();
                let ruler_w =
                    (58.0 * state_for_click.label_scale.clamp(0.85, 1.5)).min(width * 0.25);
                let grid_left = left + ruler_w;
                let grid_w = (left + width - grid_left).max(1.0);
                let (t_start, t_end) = visible_time_window(
                    playhead_sec,
                    state_for_click.span_sec,
                    state_for_click.reduced_motion,
                );
                let low_m = state_for_click.view_low_midi;
                let high_m = state_for_click.view_high_midi.max(low_m + 6.0);
                let mx: f32 = ev.position.x.into();
                let my: f32 = ev.position.y.into();
                if mx < grid_left {
                    return;
                }
                let semitone_px = (height / (high_m - low_m) as f32).clamp(8.0, 32.0);
                let bar_half_h = (semitone_px * 0.42).max(5.0) + 3.0;
                for note in &notes_for_click {
                    let x0 = grid_left
                        + (((note.start_sec - t_start) / (t_end - t_start)) as f32) * grid_w;
                    let x1 = grid_left
                        + (((note.end_sec - t_start) / (t_end - t_start)) as f32) * grid_w;
                    let shifted = note.shifted_midi(semitone_shift);
                    let y_mid =
                        top + height - (((shifted - low_m) / (high_m - low_m)) as f32) * height;
                    if mx >= x0 - 3.0
                        && mx <= x1 + 3.0
                        && my >= y_mid - bar_half_h
                        && my <= y_mid + bar_half_h
                    {
                        this.ctrl.piano_roll.selected_note_id = Some(note.id);
                        this.ctrl.trigger_reference_tone(shifted, 0.75);
                        cx.notify();
                        break;
                    }
                }
            }),
        )
        .child(roll_canvas);

    SemanticProbe::new(
        reg.clone(),
        "Piano roll",
        "Canvas",
        true,
        None,
        None,
        container,
    )
    .into_any_element()
}

/// Renders the interactive whole-song overview bar (`"Song overview"`) supporting
/// click-to-seek and drag-to-select A–B phrase loop (PRD Section 3).
#[allow(clippy::too_many_arguments)]
pub fn render_song_overview(
    reg: &SemanticRegistry,
    theme: Theme,
    notes: Vec<NoteEvent>,
    duration_sec: f64,
    playhead_sec: f64,
    semitone_shift: i8,
    comfortable_range: Option<VocalRange>,
    loop_region: Option<LoopRegion>,
    sample_rate_hz: u32,
    overview_bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>>,
    cx: &mut Context<GpuiRustyVoiceView>,
) -> AnyElement {
    let bounds_for_paint = overview_bounds_cell.clone();
    let overview_canvas = canvas(
        move |bounds, _window, _cx| {
            bounds_for_paint.set(Some(bounds));
            bounds
        },
        move |bounds, _prepaint, window, _cx| {
            let left: f32 = bounds.origin.x.into();
            let top: f32 = bounds.origin.y.into();
            let width: f32 = bounds.size.width.into();
            let height: f32 = bounds.size.height.into();
            let bottom = top + height;

            window.paint_quad(quad(
                bounds,
                Corners::all(px(4.0)),
                theme.ruler_bg,
                Edges::all(px(1.0)),
                theme.grid_line,
                gpui::BorderStyle::Solid,
            ));

            if duration_sec <= 0.0 || width <= 2.0 {
                return;
            }

            let x_of =
                |t: f64| -> f32 { left + ((t / duration_sec).clamp(0.0, 1.0) as f32) * width };

            let (mut min_m, mut max_m) = (45.0_f64, 69.0_f64);
            for n in &notes {
                if !n.excluded {
                    let m = n.shifted_midi(semitone_shift);
                    min_m = min_m.min(m);
                    max_m = max_m.max(m);
                }
            }
            let span_m = (max_m - min_m).max(12.0);

            for n in &notes {
                if n.excluded {
                    continue;
                }
                let m = n.shifted_midi(semitone_shift);
                let x0 = x_of(n.start_sec);
                let x1 = x_of(n.end_sec).max(x0 + 1.5);
                let y = bottom - 6.0 - (((m - min_m) / span_m) as f32) * (height - 12.0);
                let is_excursion = comfortable_range.is_some_and(|r| !r.contains(m));
                let col = if is_excursion {
                    theme.excursion
                } else if n.confidence == ConfidenceClass::Ambiguous && !n.user_approved {
                    theme.target_ambiguous_fill
                } else {
                    theme.target_fill
                };
                paint_line(window, point(px(x0), px(y)), point(px(x1), px(y)), 3.0, col);
            }

            if let Some(lreg) = loop_region
                && lreg.enabled
            {
                let lx0 = x_of(lreg.start_sec());
                let lx1 = x_of(lreg.end_sec());
                if lx1 > lx0 {
                    let lrect =
                        Bounds::new(point(px(lx0), px(top)), size(px(lx1 - lx0), px(height)));
                    window.paint_quad(fill(lrect, theme.loop_shade));
                }
                paint_line(
                    window,
                    point(px(lx0), px(top)),
                    point(px(lx0), px(bottom)),
                    2.0,
                    theme.playhead,
                );
                paint_line(
                    window,
                    point(px(lx1), px(top)),
                    point(px(lx1), px(bottom)),
                    2.0,
                    theme.playhead,
                );
            }

            let px_x = x_of(playhead_sec);
            paint_line(
                window,
                point(px(px_x), px(top)),
                point(px(px_x), px(bottom)),
                2.0,
                theme.playhead,
            );
        },
    )
    .size_full();

    let t_from_x = |bounds: Bounds<Pixels>, x: Pixels, dur: f64| -> f64 {
        let left: f32 = bounds.origin.x.into();
        let width: f32 = bounds.size.width.into();
        let px_x: f32 = x.into();
        f64::from(((px_x - left) / width.max(1.0)).clamp(0.0, 1.0)) * dur
    };

    let container = div()
        .id("gpui-song-overview")
        .w_full()
        .h(px(54.0))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                this.blur_text_inputs(window, cx);
                if duration_sec <= 0.0 {
                    return;
                }
                if let Some(bounds) = this.overview_bounds.get() {
                    let t = t_from_x(bounds, ev.position.x, duration_sec);
                    this.ctrl.overview_drag_anchor = Some(t);
                    this.overview_dragged = false;
                    cx.notify();
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _window, cx| {
            let Some(anchor) = this.ctrl.overview_drag_anchor else {
                return;
            };
            if duration_sec <= 0.0 {
                return;
            }
            if let Some(bounds) = this.overview_bounds.get() {
                let cur = t_from_x(bounds, ev.position.x, duration_sec);
                if (cur - anchor).abs() >= 0.4 {
                    this.overview_dragged = true;
                    let region = LoopRegion::from_seconds(
                        anchor.min(cur),
                        anchor.max(cur),
                        sample_rate_hz,
                        true,
                    );
                    this.ctrl.set_loop_region(Some(region));
                    cx.notify();
                }
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseUpEvent, _window, cx| {
                let Some(anchor) = this.ctrl.overview_drag_anchor.take() else {
                    return;
                };
                if duration_sec > 0.0
                    && let Some(bounds) = this.overview_bounds.get()
                {
                    let cur = t_from_x(bounds, ev.position.x, duration_sec);
                    if (cur - anchor).abs() >= 0.4 {
                        let region = LoopRegion::from_seconds(
                            anchor.min(cur),
                            anchor.max(cur),
                            sample_rate_hz,
                            true,
                        );
                        this.ctrl.set_loop_region(Some(region));
                    } else if !this.overview_dragged {
                        this.ctrl.seek_seconds(cur);
                    }
                }
                this.overview_dragged = false;
                cx.notify();
            }),
        )
        .child(overview_canvas);

    SemanticProbe::new(
        reg.clone(),
        "Song overview",
        "Canvas",
        true,
        None,
        None,
        container,
    )
    .into_any_element()
}
