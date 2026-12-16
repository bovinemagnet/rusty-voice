//! Reusable GPUI UI primitives (buttons, toggles, checkboxes, text inputs,
//! labels, progress bars) wrapped with [`SemanticProbe`] for layout-accurate
//! accessibility and UI automation parity.

use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, Rgba, SharedString, Window, div, prelude::*, px,
};

use super::semantic::{SemanticProbe, SemanticRegistry, Theme};

/// Identifies each text input field owned by [`super::GpuiRustyVoiceView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextFieldId {
    Search,
    LowNote,
    HighNote,
    RangeExerciseStart,
    NewProfileName,
    LoopName,
}

impl TextFieldId {
    pub const ALL: [Self; 6] = [
        Self::Search,
        Self::LowNote,
        Self::HighNote,
        Self::RangeExerciseStart,
        Self::NewProfileName,
        Self::LoopName,
    ];
}

/// Renders a semantic text label so headings, status indicators, and score readouts
/// are visible in both the rendered window and the semantic tree.
pub fn label(
    reg: &SemanticRegistry,
    text: impl Into<String>,
    color: Rgba,
    size_px: f32,
    bold: bool,
) -> AnyElement {
    let text = text.into();
    let mut el = div().text_color(color).text_size(px(size_px));
    if bold {
        el = el.font_weight(gpui::FontWeight::SEMIBOLD);
    }
    SemanticProbe::new(
        reg.clone(),
        text.clone(),
        "Label",
        true,
        None,
        None,
        el.child(text),
    )
    .into_any_element()
}

/// Renders a standard interactive button (or visibly disabled button when `enabled == false`).
#[allow(clippy::too_many_arguments)]
pub fn button<V: 'static>(
    reg: &SemanticRegistry,
    theme: &Theme,
    id: impl Into<ElementId>,
    text: impl Into<String>,
    enabled: bool,
    cx: &mut Context<V>,
    on_click: impl Fn(&mut V, &ClickEvent, &mut Window, &mut Context<V>) + 'static,
) -> AnyElement {
    let text = text.into();
    let base = div()
        .id(id)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(theme.border)
        .text_size(px(12.0))
        .whitespace_nowrap();

    let styled = if enabled {
        let hover = theme.button_hover;
        base.bg(theme.button_bg)
            .text_color(theme.text)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(on_click))
            .child(text.clone())
    } else {
        base.bg(theme.button_disabled_bg)
            .text_color(theme.button_disabled_text)
            .child(text.clone())
    };

    SemanticProbe::new(reg.clone(), text, "Button", enabled, None, None, styled).into_any_element()
}

/// Renders a selectable toggle / tab / pill button with `checked: Some(selected)`.
#[allow(clippy::too_many_arguments)]
pub fn toggle_button<V: 'static>(
    reg: &SemanticRegistry,
    theme: &Theme,
    id: impl Into<ElementId>,
    text: impl Into<String>,
    selected: bool,
    enabled: bool,
    cx: &mut Context<V>,
    on_click: impl Fn(&mut V, &ClickEvent, &mut Window, &mut Context<V>) + 'static,
) -> AnyElement {
    let text = text.into();
    let base = div()
        .id(id)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .border_1()
        .text_size(px(12.0))
        .whitespace_nowrap();

    let styled = if !enabled {
        base.bg(theme.button_disabled_bg)
            .border_color(theme.border)
            .text_color(theme.button_disabled_text)
            .child(text.clone())
    } else if selected {
        base.bg(theme.accent)
            .border_color(theme.accent)
            .text_color(theme.accent_text)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .cursor_pointer()
            .on_click(cx.listener(on_click))
            .child(text.clone())
    } else {
        let hover = theme.button_hover;
        base.bg(theme.button_bg)
            .border_color(theme.border)
            .text_color(theme.text)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(on_click))
            .child(text.clone())
    };

    SemanticProbe::new(
        reg.clone(),
        text,
        "ToggleButton",
        enabled,
        Some(selected),
        None,
        styled,
    )
    .into_any_element()
}

/// Renders a checkbox control with accessible `CheckBox` role and `checked` state.
#[allow(clippy::too_many_arguments)]
pub fn checkbox<V: 'static>(
    reg: &SemanticRegistry,
    theme: &Theme,
    id: impl Into<ElementId>,
    text: impl Into<String>,
    checked: bool,
    cx: &mut Context<V>,
    on_toggle: impl Fn(&mut V, &ClickEvent, &mut Window, &mut Context<V>) + 'static,
) -> AnyElement {
    let text = text.into();
    let hover = theme.button_hover;
    let box_bg = if checked {
        theme.accent
    } else {
        theme.input_bg
    };
    let box_text = if checked {
        theme.accent_text
    } else {
        theme.text
    };

    let row = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .px(px(6.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(cx.listener(on_toggle))
        .child(
            div()
                .w(px(14.0))
                .h(px(14.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(if checked { theme.accent } else { theme.border })
                .bg(box_bg)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .text_color(box_text)
                .child(if checked { "✓" } else { "" }),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme.text)
                .whitespace_nowrap()
                .child(text.clone()),
        );

    SemanticProbe::new(
        reg.clone(),
        text,
        "CheckBox",
        true,
        Some(checked),
        None,
        row,
    )
    .into_any_element()
}

/// Renders a single-line focusable text input backed by a `FocusHandle`.
///
/// Handles mouse focus, Cmd/Ctrl+A select-all, Backspace, Escape blur, and character
/// entry while stopping key-event propagation so typing inside a text field never
/// triggers global playback shortcuts.
#[allow(clippy::too_many_arguments)]
pub fn text_input<V: 'static>(
    reg: &SemanticRegistry,
    theme: &Theme,
    id: impl Into<ElementId>,
    accessible_name: impl Into<String>,
    placeholder: impl Into<String>,
    value: &str,
    width_px: f32,
    focus_handle: FocusHandle,
    focused: bool,
    cx: &mut Context<V>,
    on_focus_click: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    on_key_down: impl Fn(&mut V, &KeyDownEvent, &mut Window, &mut Context<V>) + 'static,
) -> AnyElement {
    let accessible_name = accessible_name.into();
    let placeholder = placeholder.into();
    let is_empty = value.is_empty();
    let display: SharedString = if is_empty {
        if focused {
            "|".into()
        } else {
            placeholder.into()
        }
    } else if focused {
        format!("{value}|").into()
    } else {
        value.to_string().into()
    };

    let border_col = if focused {
        theme.input_focus_border
    } else {
        theme.border
    };
    let text_col = if is_empty && !focused {
        theme.muted_text
    } else {
        theme.text
    };

    let field = div()
        .id(id)
        .track_focus(&focus_handle)
        .w(px(width_px))
        .h(px(24.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .bg(theme.input_bg)
        .border_1()
        .border_color(border_col)
        .flex()
        .items_center()
        .overflow_hidden()
        .cursor_text()
        .text_size(px(12.0))
        .text_color(text_col)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _ev, window, cx| {
                on_focus_click(this, window, cx);
                cx.stop_propagation();
            }),
        )
        .on_key_down(cx.listener(on_key_down))
        .child(display);

    SemanticProbe::new(
        reg.clone(),
        accessible_name,
        "TextInput",
        true,
        None,
        Some(value.to_string()),
        field,
    )
    .into_any_element()
}

/// Applies a [`KeyDownEvent`] to a mutable string field with select-all support.
///
/// Returns `true` if the text changed or focus should be cleared (`Escape`).
pub fn apply_text_key_event(
    buf: &mut String,
    select_all: &mut bool,
    ev: &KeyDownEvent,
    root_focus: &FocusHandle,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let ks = &ev.keystroke;
    let cmd_or_ctrl = ks.modifiers.platform || ks.modifiers.control;

    if cmd_or_ctrl && ks.key.eq_ignore_ascii_case("a") {
        *select_all = true;
        return;
    }

    match ks.key.as_str() {
        "escape" => {
            *select_all = false;
            window.focus(root_focus, cx);
        }
        "backspace" => {
            if *select_all {
                buf.clear();
                *select_all = false;
            } else {
                buf.pop();
            }
        }
        "enter" | "tab" => {
            *select_all = false;
        }
        _ => {
            // Only insert actual character input (`key_char`); bare key events such as
            // simulated `Key("Space")` without a `key_char` are still swallowed by the
            // focused input so they cannot trigger transport shortcuts.
            if !cmd_or_ctrl
                && let Some(ch) = ks.key_char.as_deref()
                && !ch.is_empty()
                && !ch.chars().all(char::is_control)
            {
                if *select_all {
                    buf.clear();
                    *select_all = false;
                }
                buf.push_str(ch);
            }
        }
    }
}

/// Renders a horizontal progress bar.
pub fn progress_bar(
    theme: &Theme,
    fraction: f32,
    width_px: f32,
    caption: Option<String>,
) -> AnyElement {
    let pct = fraction.clamp(0.0, 1.0);
    let fill_w = (width_px * pct).max(0.0);
    div()
        .relative()
        .w(px(width_px))
        .h(px(16.0))
        .rounded(px(4.0))
        .bg(theme.input_bg)
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .child(div().h_full().w(px(fill_w)).bg(theme.accent))
        .when_some(caption, |el, text| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.0))
                    .text_color(theme.text)
                    .child(text),
            )
        })
        .into_any_element()
}

/// Renders a subtle vertical divider between toolbar control groups.
pub fn vsep(theme: &Theme) -> AnyElement {
    div()
        .w(px(1.0))
        .h(px(18.0))
        .bg(theme.border)
        .mx(px(2.0))
        .into_any_element()
}

/// Renders a subtle horizontal divider between sections.
pub fn hsep(theme: &Theme) -> AnyElement {
    div()
        .w_full()
        .h(px(1.0))
        .bg(theme.border)
        .my(px(4.0))
        .into_any_element()
}
