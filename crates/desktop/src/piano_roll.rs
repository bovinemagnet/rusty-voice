//! Custom-painted horizontal scrolling piano roll and whole-song overview
//! for the Rusty Voice practice screen (PRD Section 3).
//!
//! Features:
//! - Time increases to the right; pitch increases upwards.
//! - Playhead locked at 30% of the viewport (default 10s span: 3s history, 7s upcoming).
//! - Reduced-motion mode: stationary 10s pages with a moving playhead cursor.
//! - Sticky pitch ruler with note names, stronger octave lines, and shaded comfortable range.
//! - Target bars with onset/duration/pitch, note names, and striped uncertain notes.
//! - Continuous live singer trace breaking at silence, decimated for smooth rendering,
//!   with directional sharp/flat arrow and signed cents readout (e.g. `A3 ↓ 48 cents`).
//! - Stable vertical pitch scale during active phrases; auto-fit during rests; manual zoom & lock.
//! - Whole-song overview bar with pitch contour, range excursions, draggable A–B loop selection,
//!   and click-to-seek.

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use rusty_voice_scoring::{
    ConfidenceClass, Difficulty, NoteEvent, PitchFrame, VocalRange, cents_error,
    format_deviation_feedback, midi_to_hz, midi_to_note_name,
};
use rusty_voice_transport::LoopRegion;

/// Single point in the live singer pitch trace.
#[derive(Debug, Clone, Copy)]
pub struct TracePoint {
    pub song_sec: f64,
    pub freq_hz: Option<f64>,
    pub midi: Option<f64>,
    pub clipped: bool,
}

/// Visual & accessibility configuration for the piano roll.
#[derive(Debug, Clone)]
pub struct PianoRollViewState {
    /// Horizontal viewport span in seconds (default 10.0s: 3s history + 7s upcoming).
    pub span_sec: f64,
    /// Lowest visible MIDI note on the vertical axis.
    pub view_low_midi: f64,
    /// Highest visible MIDI note on the vertical axis.
    pub view_high_midi: f64,
    /// If true, vertical auto-fit during rests is disabled (manual lock).
    pub vertical_locked: bool,
    /// Reduced-motion mode: stationary pages with moving cursor (Section 3).
    pub reduced_motion: bool,
    /// High-contrast colour palette (Section 3).
    pub high_contrast: bool,
    /// Font scaling factor for labels (Section 3).
    pub label_scale: f32,
    /// Whether to draw the raw expressive pitch contour overlay (ANA-03).
    pub show_raw_contour: bool,
    /// Currently selected note ID for auditioning or editing.
    pub selected_note_id: Option<u64>,
}

impl Default for PianoRollViewState {
    fn default() -> Self {
        Self {
            span_sec: 10.0,
            view_low_midi: 45.0,  // A2
            view_high_midi: 69.0, // A4
            vertical_locked: false,
            reduced_motion: false,
            high_contrast: false,
            label_scale: 1.0,
            show_raw_contour: false,
            selected_note_id: None,
        }
    }
}

/// Interactive actions returned from drawing the piano roll or overview.
#[derive(Debug, Default)]
pub struct PianoRollActions {
    pub clicked_note_id: Option<u64>,
    pub seek_to_sec: Option<f64>,
    pub new_loop_sec: Option<(f64, f64)>,
}

struct Palette {
    bg: Color32,
    ruler_bg: Color32,
    grid_line: Color32,
    octave_line: Color32,
    comfort_shade: Color32,
    target_fill: Color32,
    target_stroke: Color32,
    target_active_fill: Color32,
    target_ambiguous_fill: Color32,
    target_stripe: Color32,
    target_excluded: Color32,
    tolerance_band: Color32,
    playhead: Color32,
    trace_hit: Color32,
    trace_off: Color32,
    contour: Color32,
    text: Color32,
    excursion: Color32,
    loop_shade: Color32,
}

impl Palette {
    fn for_contrast(high_contrast: bool) -> Self {
        if high_contrast {
            Self {
                bg: Color32::BLACK,
                ruler_bg: Color32::from_rgb(18, 18, 18),
                grid_line: Color32::from_rgb(55, 55, 55),
                octave_line: Color32::from_rgb(160, 160, 160),
                comfort_shade: Color32::from_rgba_unmultiplied(0, 140, 255, 42),
                target_fill: Color32::from_rgb(0, 180, 255),
                target_stroke: Color32::WHITE,
                target_active_fill: Color32::from_rgb(255, 215, 0),
                target_ambiguous_fill: Color32::from_rgb(200, 130, 0),
                target_stripe: Color32::BLACK,
                target_excluded: Color32::from_rgb(90, 90, 90),
                tolerance_band: Color32::from_rgba_unmultiplied(255, 255, 0, 50),
                playhead: Color32::WHITE,
                trace_hit: Color32::from_rgb(0, 255, 110),
                trace_off: Color32::from_rgb(255, 75, 110),
                contour: Color32::from_rgb(210, 210, 255),
                text: Color32::WHITE,
                excursion: Color32::from_rgb(255, 80, 80),
                loop_shade: Color32::from_rgba_unmultiplied(255, 215, 0, 55),
            }
        } else {
            Self {
                bg: Color32::from_rgb(20, 24, 31),
                ruler_bg: Color32::from_rgb(27, 32, 41),
                grid_line: Color32::from_rgb(38, 45, 58),
                octave_line: Color32::from_rgb(76, 88, 108),
                comfort_shade: Color32::from_rgba_unmultiplied(64, 156, 255, 24),
                target_fill: Color32::from_rgb(66, 138, 214),
                target_stroke: Color32::from_rgb(154, 206, 255),
                target_active_fill: Color32::from_rgb(96, 190, 255),
                target_ambiguous_fill: Color32::from_rgb(184, 134, 58),
                target_stripe: Color32::from_rgb(36, 28, 18),
                target_excluded: Color32::from_rgb(72, 78, 90),
                tolerance_band: Color32::from_rgba_unmultiplied(88, 224, 152, 34),
                playhead: Color32::from_rgb(248, 212, 92),
                trace_hit: Color32::from_rgb(78, 232, 144),
                trace_off: Color32::from_rgb(245, 114, 114),
                contour: Color32::from_rgba_unmultiplied(220, 232, 255, 140),
                text: Color32::from_rgb(232, 238, 246),
                excursion: Color32::from_rgb(235, 96, 96),
                loop_shade: Color32::from_rgba_unmultiplied(248, 212, 92, 35),
            }
        }
    }
}

/// Computes the visible `[t_start, t_end]` viewport time window (PRD Section 3, Plan 4).
///
/// - Normal scrolling mode: playhead pinned at 30% of the viewport (e.g. 3s history, 7s upcoming at 10s span).
/// - Reduced-motion mode: stationary `span_sec` pages with a moving playhead cursor.
#[must_use]
pub fn visible_time_window(playhead_sec: f64, span_sec: f64, reduced_motion: bool) -> (f64, f64) {
    let span = span_sec.max(1.0);
    if reduced_motion {
        let page = (playhead_sec.max(0.0) / span).floor();
        let start = page * span;
        (start, start + span)
    } else {
        let start = playhead_sec - 0.30 * span;
        (start, start + span)
    }
}

/// Visible and remaining sustained segments of a target note inside a viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleNoteSegment {
    pub visible: (f64, f64),
    pub remaining: Option<(f64, f64)>,
}

/// Returns the visible `[start, end]` time segment of `note` inside `[t_start, t_end]`,
/// together with its remaining sustained segment `[playhead.max(start), end]` if `playhead_sec`
/// lies inside or before the note (Plan 4 Slice 3).
#[must_use]
pub fn visible_and_remaining_note_segment(
    note: &NoteEvent,
    playhead_sec: f64,
    t_start: f64,
    t_end: f64,
) -> Option<VisibleNoteSegment> {
    let vis_start = note.start_sec.max(t_start);
    let vis_end = note.end_sec.min(t_end);
    if vis_end <= vis_start {
        return None;
    }
    let remaining = if playhead_sec < vis_end {
        let rem_start = playhead_sec.max(vis_start);
        (vis_end > rem_start).then_some((rem_start, vis_end))
    } else {
        None
    };
    Some(VisibleNoteSegment {
        visible: (vis_start, vis_end),
        remaining,
    })
}

/// Decimates display trace points separately from full-resolution scoring and splits
/// into continuous voiced segments that break cleanly at silence or gaps > `max_gap_sec`.
#[must_use]
pub fn decimate_and_split_trace(
    singer_trace: &[TracePoint],
    t_start: f64,
    t_end: f64,
    max_gap_sec: f64,
    max_points: usize,
) -> Vec<Vec<TracePoint>> {
    let mut segments: Vec<Vec<TracePoint>> = Vec::new();
    let mut current: Vec<TracePoint> = Vec::new();
    let stride = (singer_trace.len() / max_points.max(1)).max(1);

    for (idx, &pt) in singer_trace.iter().enumerate() {
        if idx % stride != 0 && idx + 1 != singer_trace.len() {
            continue;
        }
        if pt.song_sec < t_start || pt.song_sec > t_end || pt.midi.is_none() {
            if !current.is_empty() {
                segments.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some(prev) = current.last()
            && ((pt.song_sec - prev.song_sec).abs() > max_gap_sec || pt.song_sec < prev.song_sec)
        {
            segments.push(std::mem::take(&mut current));
        }
        current.push(pt);
    }
    if !current.is_empty() {
        segments.push(current);
    }
    segments
}

/// Computes WCAG 2.1 relative luminance contrast ratio between two opaque colors (range `[1.0, 21.0]`).
#[must_use]
pub fn wcag_contrast_ratio(a: Color32, b: Color32) -> f64 {
    fn channel_lin(c: u8) -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    fn rel_lum(c: Color32) -> f64 {
        0.2126 * channel_lin(c.r()) + 0.7152 * channel_lin(c.g()) + 0.0722 * channel_lin(c.b())
    }
    let l1 = rel_lum(a);
    let l2 = rel_lum(b);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Exposes high-contrast palette foreground/background pairs for measured WCAG tests.
#[must_use]
pub fn high_contrast_palette_pairs() -> Vec<(&'static str, Color32, Color32)> {
    let pal = Palette::for_contrast(true);
    vec![
        ("text_on_bg", pal.text, pal.bg),
        ("text_on_ruler", pal.text, pal.ruler_bg),
        ("target_on_bg", pal.target_fill, pal.bg),
        ("active_target_on_bg", pal.target_active_fill, pal.bg),
        ("trace_hit_on_bg", pal.trace_hit, pal.bg),
        ("trace_off_on_bg", pal.trace_off, pal.bg),
        ("playhead_on_bg", pal.playhead, pal.bg),
    ]
}

/// Updates the vertical viewport range during rests while keeping it stable
/// during active singing phrases (PRD Section 3).
pub fn update_vertical_scale_for_rest(
    state: &mut PianoRollViewState,
    notes: &[NoteEvent],
    playhead_sec: f64,
    semitone_shift: i8,
) {
    if state.vertical_locked || notes.is_empty() {
        return;
    }
    let in_active_note = notes
        .iter()
        .any(|n| !n.excluded && playhead_sec >= n.start_sec && playhead_sec <= n.end_sec);
    if in_active_note {
        return;
    }

    // Look ahead 8 seconds to fit the upcoming phrase comfortably.
    let mut min_m = f64::INFINITY;
    let mut max_m = f64::NEG_INFINITY;
    for n in notes {
        if !n.excluded && n.end_sec >= playhead_sec && n.start_sec <= playhead_sec + 8.0 {
            let m = n.shifted_midi(semitone_shift);
            min_m = min_m.min(m);
            max_m = max_m.max(m);
        }
    }
    if min_m.is_finite() && max_m.is_finite() {
        let target_low = (min_m - 4.0).floor();
        let target_high = (max_m + 4.0).ceil().max(target_low + 14.0);
        // Smooth transition during rests
        state.view_low_midi += (target_low - state.view_low_midi) * 0.12;
        state.view_high_midi += (target_high - state.view_high_midi) * 0.12;
    }
}

/// Draws the main scrolling (or reduced-motion paged) piano roll widget.
#[allow(clippy::too_many_arguments)]
pub fn draw_piano_roll(
    ui: &mut Ui,
    state: &mut PianoRollViewState,
    notes: &[NoteEvent],
    raw_contour: &[PitchFrame],
    singer_trace: &[TracePoint],
    playhead_sec: f64,
    semitone_shift: i8,
    difficulty: Difficulty,
    comfortable_range: Option<VocalRange>,
    loop_region: Option<LoopRegion>,
    height: f32,
) -> PianoRollActions {
    let mut actions = PianoRollActions::default();
    let pal = Palette::for_contrast(state.high_contrast);

    let desired = Vec2::new(ui.available_width().max(400.0), height.max(240.0));
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    let ruler_width = 58.0 * state.label_scale.clamp(0.85, 1.5);
    let ruler_rect = Rect::from_min_max(rect.min, Pos2::new(rect.min.x + ruler_width, rect.max.y));
    let grid_rect = Rect::from_min_max(Pos2::new(rect.min.x + ruler_width, rect.min.y), rect.max);

    painter.rect_filled(grid_rect, CornerRadius::ZERO, pal.bg);
    painter.rect_filled(ruler_rect, CornerRadius::ZERO, pal.ruler_bg);

    // Compute visible time window via pure geometry helper.
    let (t_start, t_end) = visible_time_window(playhead_sec, state.span_sec, state.reduced_motion);

    let low_m = state.view_low_midi;
    let high_m = state.view_high_midi.max(low_m + 6.0);

    let time_to_x = |t: f64| -> f32 {
        let frac = ((t - t_start) / (t_end - t_start)) as f32;
        grid_rect.left() + frac * grid_rect.width()
    };
    let midi_to_y = |m: f64| -> f32 {
        let frac = ((m - low_m) / (high_m - low_m)) as f32;
        grid_rect.bottom() - frac * grid_rect.height()
    };

    // 1. Shaded comfortable range across ruler and grid (PRD Section 3).
    if let Some(range) = comfortable_range {
        let y_top = midi_to_y(range.high_midi + 0.5).clamp(grid_rect.top(), grid_rect.bottom());
        let y_bot = midi_to_y(range.low_midi - 0.5).clamp(grid_rect.top(), grid_rect.bottom());
        if y_bot > y_top {
            let shade = Rect::from_min_max(
                Pos2::new(rect.left(), y_top),
                Pos2::new(rect.right(), y_bot),
            );
            painter.rect_filled(shade, CornerRadius::ZERO, pal.comfort_shade);
        }
    }

    // 2. Horizontal pitch gridlines & sticky pitch ruler labels.
    let min_int = low_m.floor() as i32;
    let max_int = high_m.ceil() as i32;
    let label_font = FontId::proportional(11.5 * state.label_scale);
    for m in min_int..=max_int {
        let y = midi_to_y(f64::from(m));
        if y < grid_rect.top() || y > grid_rect.bottom() {
            continue;
        }
        let is_c = m.rem_euclid(12) == 0;
        let stroke = if is_c {
            Stroke::new(1.5, pal.octave_line)
        } else {
            Stroke::new(0.6, pal.grid_line)
        };
        painter.line_segment(
            [
                Pos2::new(grid_rect.left(), y),
                Pos2::new(grid_rect.right(), y),
            ],
            stroke,
        );

        let show_label = is_c
            || (high_m - low_m <= 28.0 && matches!(m.rem_euclid(12), 0 | 2 | 4 | 5 | 7 | 9 | 11));
        if show_label {
            let name = midi_to_note_name(f64::from(m));
            painter.text(
                Pos2::new(ruler_rect.right() - 6.0, y),
                egui::Align2::RIGHT_CENTER,
                name,
                label_font.clone(),
                if is_c {
                    pal.text
                } else {
                    pal.text.gamma_multiply(0.72)
                },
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
        painter.line_segment(
            [
                Pos2::new(x, grid_rect.top()),
                Pos2::new(x, grid_rect.bottom()),
            ],
            Stroke::new(0.7, pal.grid_line),
        );
    }

    // 4. Active A–B loop shading.
    if let Some(lreg) = loop_region
        && lreg.enabled
    {
        let lx0 = time_to_x(lreg.start_sec()).clamp(grid_rect.left(), grid_rect.right());
        let lx1 = time_to_x(lreg.end_sec()).clamp(grid_rect.left(), grid_rect.right());
        if lx1 > lx0 {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(lx0, grid_rect.top()),
                    Pos2::new(lx1, grid_rect.bottom()),
                ),
                CornerRadius::ZERO,
                pal.loop_shade,
            );
        }
    }

    // 5. Target note bars + active target tolerance corridor.
    let semitone_px = (grid_rect.height() / (high_m - low_m) as f32).clamp(8.0, 32.0);
    let bar_half_h = (semitone_px * 0.42).max(5.0);
    let mut active_target: Option<&NoteEvent> = None;

    for note in notes {
        if note.end_sec < t_start || note.start_sec > t_end {
            continue;
        }
        let shifted = note.shifted_midi(semitone_shift);
        let x0 = time_to_x(note.start_sec).max(grid_rect.left());
        let x1 = time_to_x(note.end_sec).min(grid_rect.right());
        if x1 <= x0 + 1.0 {
            continue;
        }
        let y_mid = midi_to_y(shifted);
        let bar = Rect::from_min_max(
            Pos2::new(x0, y_mid - bar_half_h),
            Pos2::new(x1, y_mid + bar_half_h),
        );

        let is_active =
            !note.excluded && playhead_sec >= note.start_sec && playhead_sec <= note.end_sec;
        if is_active {
            active_target = Some(note);
        }
        let is_selected = state.selected_note_id == Some(note.id);

        // Tolerance band for active note at playhead (PRD Section 3).
        if is_active && note.is_eligible() {
            let tol_semi = difficulty.tolerance_cents() / 100.0;
            let ty0 = midi_to_y(shifted + tol_semi).clamp(grid_rect.top(), grid_rect.bottom());
            let ty1 = midi_to_y(shifted - tol_semi).clamp(grid_rect.top(), grid_rect.bottom());
            let band = Rect::from_min_max(Pos2::new(x0, ty0), Pos2::new(x1, ty1));
            painter.rect_filled(band, CornerRadius::same(2), pal.tolerance_band);
        }

        let fill = if note.excluded {
            pal.target_excluded
        } else if note.confidence == ConfidenceClass::Ambiguous && !note.user_approved {
            pal.target_ambiguous_fill
        } else if is_active {
            pal.target_active_fill
        } else {
            pal.target_fill
        };

        painter.rect_filled(bar, CornerRadius::same(4), fill);

        // Diagonal stripe pattern for uncertain/ambiguous notes (PRD Section 3 & Core Journey 3).
        if note.confidence == ConfidenceClass::Ambiguous && !note.user_approved && !note.excluded {
            let step = 8.0_f32;
            let mut sx = bar.left() - bar.height();
            while sx < bar.right() {
                let p0 = Pos2::new(sx.max(bar.left()), bar.bottom());
                let p1 = Pos2::new((sx + bar.height()).min(bar.right()), bar.top());
                painter.line_segment([p0, p1], Stroke::new(1.6, pal.target_stripe));
                sx += step;
            }
        }

        let border_stroke = if is_selected {
            Stroke::new(2.5, Color32::WHITE)
        } else {
            Stroke::new(1.0, pal.target_stroke)
        };
        painter.rect_stroke(
            bar,
            CornerRadius::same(4),
            border_stroke,
            StrokeKind::Inside,
        );

        // Note name inside bar when space permits.
        if bar.width() >= 28.0 && bar.height() >= 12.0 {
            let mut label = midi_to_note_name(shifted);
            if note.excluded {
                label.push_str(" (excl)");
            } else if note.confidence == ConfidenceClass::Ambiguous && !note.user_approved {
                label.push_str(" ?");
            }
            painter.text(
                Pos2::new(bar.left() + 5.0, bar.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                FontId::proportional(11.0 * state.label_scale),
                Color32::from_rgb(12, 16, 22),
            );
        }

        // Click to select note & audition reference tone.
        if response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
            && bar.expand(3.0).contains(pos)
        {
            state.selected_note_id = Some(note.id);
            actions.clicked_note_id = Some(note.id);
        }
    }

    // 6. Optional raw expressive pitch contour overlay (ANA-03).
    if state.show_raw_contour && !raw_contour.is_empty() {
        let mut prev: Option<Pos2> = None;
        for frame in raw_contour {
            if frame.time_sec < t_start || frame.time_sec > t_end {
                prev = None;
                continue;
            }
            if let Some(m) = frame.midi {
                let p = Pos2::new(
                    time_to_x(frame.time_sec),
                    midi_to_y(m + f64::from(semitone_shift)),
                );
                if let Some(p0) = prev
                    && (p.x - p0.x).abs() < 24.0
                {
                    painter.line_segment([p0, p], Stroke::new(1.4, pal.contour));
                }
                prev = Some(p);
            } else {
                prev = None;
            }
        }
    }

    // 7. Live singer trace (breaks cleanly at silence; decimated separately from scoring).
    let mut latest_visible_point: Option<TracePoint> = None;
    let trace_segments = decimate_and_split_trace(singer_trace, t_start, t_end, 0.09, 2_500);
    for seg in &trace_segments {
        let mut prev_pos: Option<Pos2> = None;
        for &pt in seg {
            let Some(m) = pt.midi else {
                continue;
            };
            latest_visible_point = Some(pt);
            let p = Pos2::new(time_to_x(pt.song_sec), midi_to_y(m));
            let in_tol = active_target.is_some_and(|t| {
                let diff_c = (m - t.shifted_midi(semitone_shift)).abs() * 100.0;
                diff_c <= difficulty.tolerance_cents()
            });
            let color = if in_tol { pal.trace_hit } else { pal.trace_off };
            if let Some(p0) = prev_pos {
                painter.line_segment([p0, p], Stroke::new(3.0, color));
            }
            if pt.clipped {
                painter.circle_filled(p, 3.5, Color32::from_rgb(255, 60, 60));
            }
            prev_pos = Some(p);
        }
    }

    // 8. Playhead line & live directional deviation readout (e.g. "A3 ↓ 48 cents").
    let px = time_to_x(playhead_sec).clamp(grid_rect.left(), grid_rect.right());
    painter.line_segment(
        [
            Pos2::new(px, grid_rect.top()),
            Pos2::new(px, grid_rect.bottom()),
        ],
        Stroke::new(2.2, pal.playhead),
    );

    if let (Some(target), Some(pt)) = (active_target, latest_visible_point)
        && let Some(meas_hz) = pt.freq_hz
    {
        let target_midi = target.shifted_midi(semitone_shift);
        if let Some(c_err) = cents_error(meas_hz, midi_to_hz(target_midi)) {
            let badge_text = format_deviation_feedback(target_midi, c_err);
            let badge_pos = Pos2::new(
                (px + 10.0).min(grid_rect.right() - 140.0),
                grid_rect.top() + 18.0,
            );
            let badge_rect = Rect::from_min_size(badge_pos, Vec2::new(135.0, 24.0));
            painter.rect_filled(
                badge_rect,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(15, 18, 25, 225),
            );
            painter.rect_stroke(
                badge_rect,
                CornerRadius::same(4),
                Stroke::new(1.0, pal.playhead),
                StrokeKind::Inside,
            );
            painter.text(
                badge_rect.center(),
                egui::Align2::CENTER_CENTER,
                badge_text,
                FontId::proportional(13.0 * state.label_scale),
                pal.text,
            );
        }
    }

    // Vertical drag on ruler zooms/pans manually and locks vertical auto-fit.
    if response.dragged()
        && let Some(pos) = response.interact_pointer_pos()
        && ruler_rect.contains(pos)
    {
        let dy = f64::from(response.drag_delta().y);
        let shift = dy * 0.08;
        state.view_low_midi += shift;
        state.view_high_midi += shift;
        state.vertical_locked = true;
    }

    actions
}

/// Draws the whole-song overview timeline with pitch contour, out-of-range excursions,
/// click-to-seek, and drag-to-select A–B phrase loop (PRD Section 3 & Core Journey 2).
#[allow(clippy::too_many_arguments)]
pub fn draw_song_overview(
    ui: &mut Ui,
    notes: &[NoteEvent],
    duration_sec: f64,
    playhead_sec: f64,
    semitone_shift: i8,
    comfortable_range: Option<VocalRange>,
    loop_region: Option<LoopRegion>,
    high_contrast: bool,
    drag_anchor: &mut Option<f64>,
) -> PianoRollActions {
    let mut actions = PianoRollActions::default();
    let pal = Palette::for_contrast(high_contrast);
    let desired = Vec2::new(ui.available_width().max(400.0), 54.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Song overview"));
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, CornerRadius::same(4), pal.ruler_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0, pal.grid_line),
        StrokeKind::Inside,
    );

    if duration_sec <= 0.0 {
        return actions;
    }

    let x_of = |t: f64| -> f32 {
        rect.left() + ((t / duration_sec).clamp(0.0, 1.0) as f32) * rect.width()
    };
    let t_of = |x: f32| -> f64 {
        f64::from(((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0)) * duration_sec
    };

    // Pitch min/max across song
    let (mut min_m, mut max_m) = (45.0_f64, 69.0_f64);
    for n in notes {
        if !n.excluded {
            let m = n.shifted_midi(semitone_shift);
            min_m = min_m.min(m);
            max_m = max_m.max(m);
        }
    }
    let span_m = (max_m - min_m).max(12.0);

    // Draw note overview bars (highlight excursions outside comfortable range in red)
    for n in notes {
        if n.excluded {
            continue;
        }
        let m = n.shifted_midi(semitone_shift);
        let x0 = x_of(n.start_sec);
        let x1 = x_of(n.end_sec).max(x0 + 1.5);
        let y = rect.bottom() - 6.0 - (((m - min_m) / span_m) as f32) * (rect.height() - 12.0);
        let is_excursion = comfortable_range.is_some_and(|r| !r.contains(m));
        let col = if is_excursion {
            pal.excursion
        } else if n.confidence == ConfidenceClass::Ambiguous && !n.user_approved {
            pal.target_ambiguous_fill
        } else {
            pal.target_fill
        };
        painter.line_segment([Pos2::new(x0, y), Pos2::new(x1, y)], Stroke::new(3.0, col));
    }

    // Active A–B loop overlay
    if let Some(lreg) = loop_region
        && lreg.enabled
    {
        let lx0 = x_of(lreg.start_sec());
        let lx1 = x_of(lreg.end_sec());
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(lx0, rect.top()), Pos2::new(lx1, rect.bottom())),
            CornerRadius::ZERO,
            pal.loop_shade,
        );
        painter.line_segment(
            [Pos2::new(lx0, rect.top()), Pos2::new(lx0, rect.bottom())],
            Stroke::new(2.0, pal.playhead),
        );
        painter.line_segment(
            [Pos2::new(lx1, rect.top()), Pos2::new(lx1, rect.bottom())],
            Stroke::new(2.0, pal.playhead),
        );
    }

    // Current playhead marker
    let px = x_of(playhead_sec);
    painter.line_segment(
        [Pos2::new(px, rect.top()), Pos2::new(px, rect.bottom())],
        Stroke::new(2.0, pal.playhead),
    );

    // Interaction: click seeks, drag selects A–B phrase loop anchored at pointer press origin.
    if response.drag_started()
        && let Some(pos) = ui
            .input(|i| i.pointer.press_origin())
            .or_else(|| response.interact_pointer_pos())
    {
        *drag_anchor = Some(t_of(pos.x));
    }
    if response.dragged()
        && let (Some(a), Some(pos)) = (*drag_anchor, response.interact_pointer_pos())
    {
        let b = t_of(pos.x);
        if (b - a).abs() >= 0.4 {
            actions.new_loop_sec = Some((a.min(b), a.max(b)));
        }
    }
    if response.drag_stopped() {
        *drag_anchor = None;
    }
    if response.clicked()
        && let Some(pos) = response.interact_pointer_pos()
    {
        actions.seek_to_sec = Some(t_of(pos.x));
    }

    actions
}
