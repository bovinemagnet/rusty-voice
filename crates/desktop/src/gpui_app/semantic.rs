//! Per-frame semantic element registry and GPUI layout-bounds probe.
//!
//! Wrapping rendered GPUI elements with [`SemanticProbe`] records each control's
//! accessible name, role, enabled/checked/value state, and exact Taffy-computed
//! `Bounds<Pixels>` during GPUI's real `prepaint` pass. Because the snapshot is
//! cleared at the start of every render pass, removed/unmounted controls are
//! pruned automatically and never leave stale bounds behind.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Rgba, Window, rgb, rgba,
};

/// Snapshot of a rendered GPUI control captured during `prepaint`.
#[derive(Debug, Clone)]
pub struct RenderedElement {
    pub name: String,
    pub role: String,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub value: Option<String>,
    pub bounds: Bounds<Pixels>,
}

/// Shared per-view semantic tree snapshot populated during each frame's `prepaint`.
#[derive(Debug, Default, Clone)]
pub struct SemanticRegistry {
    inner: Rc<RefCell<Vec<RenderedElement>>>,
}

impl SemanticRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        self.inner.borrow_mut().clear();
    }

    pub fn record(&self, element: RenderedElement) {
        self.inner.borrow_mut().push(element);
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<RenderedElement> {
        self.inner.borrow().clone()
    }
}

/// Transparent GPUI [`Element`] wrapper that delegates layout/paint to its child
/// while recording the child's actual laid-out window bounds into [`SemanticRegistry`].
pub struct SemanticProbe {
    child: AnyElement,
    registry: SemanticRegistry,
    name: String,
    role: String,
    enabled: bool,
    checked: Option<bool>,
    value: Option<String>,
}

impl SemanticProbe {
    pub fn new(
        registry: SemanticRegistry,
        name: impl Into<String>,
        role: impl Into<String>,
        enabled: bool,
        checked: Option<bool>,
        value: Option<String>,
        child: impl IntoElement,
    ) -> Self {
        Self {
            child: child.into_any_element(),
            registry,
            name: name.into(),
            role: role.into(),
            enabled,
            checked,
            value,
        }
    }
}

impl Element for SemanticProbe {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.registry.record(RenderedElement {
            name: self.name.clone(),
            role: self.role.clone(),
            enabled: self.enabled,
            checked: self.checked,
            value: self.value.clone(),
            bounds,
        });
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// Visual color theme shared across GPUI views and piano roll, supporting normal
/// dark mode and high-contrast mode (PRD Section 3).
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub app_bg: Rgba,
    pub panel_bg: Rgba,
    pub card_bg: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub muted_text: Rgba,
    pub accent: Rgba,
    pub accent_text: Rgba,
    pub button_bg: Rgba,
    pub button_hover: Rgba,
    pub button_disabled_bg: Rgba,
    pub button_disabled_text: Rgba,
    pub input_bg: Rgba,
    pub input_focus_border: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub danger: Rgba,
    pub banner_bg: Rgba,
    pub modal_backdrop: Rgba,
    // Piano roll colors (matching `crate::piano_roll::Palette`)
    pub roll_bg: Rgba,
    pub ruler_bg: Rgba,
    pub grid_line: Rgba,
    pub octave_line: Rgba,
    pub comfort_shade: Rgba,
    pub target_fill: Rgba,
    pub target_stroke: Rgba,
    pub target_active_fill: Rgba,
    pub target_ambiguous_fill: Rgba,
    pub target_stripe: Rgba,
    pub target_excluded: Rgba,
    pub tolerance_band: Rgba,
    pub playhead: Rgba,
    pub trace_hit: Rgba,
    pub trace_off: Rgba,
    pub contour: Rgba,
    pub excursion: Rgba,
    pub loop_shade: Rgba,
}

impl Theme {
    #[must_use]
    pub fn for_contrast(high_contrast: bool) -> Self {
        if high_contrast {
            Self {
                app_bg: rgb(0x000000),
                panel_bg: rgb(0x0a0a0a),
                card_bg: rgb(0x121212),
                border: rgb(0xffffff),
                text: rgb(0xffffff),
                muted_text: rgb(0xd0d0d0),
                accent: rgb(0x00b4ff),
                accent_text: rgb(0x000000),
                button_bg: rgb(0x1c1c1c),
                button_hover: rgb(0x333333),
                button_disabled_bg: rgb(0x141414),
                button_disabled_text: rgb(0x707070),
                input_bg: rgb(0x000000),
                input_focus_border: rgb(0xffd700),
                success: rgb(0x00ff6e),
                warning: rgb(0xffd700),
                danger: rgb(0xff5050),
                banner_bg: rgb(0x221010),
                modal_backdrop: rgba(0x000000cc),
                roll_bg: rgb(0x000000),
                ruler_bg: rgb(0x121212),
                grid_line: rgb(0x373737),
                octave_line: rgb(0xa0a0a0),
                comfort_shade: rgba(0x008cff2a),
                target_fill: rgb(0x00b4ff),
                target_stroke: rgb(0xffffff),
                target_active_fill: rgb(0xffd700),
                target_ambiguous_fill: rgb(0xc88200),
                target_stripe: rgb(0x000000),
                target_excluded: rgb(0x5a5a5a),
                tolerance_band: rgba(0xffff0032),
                playhead: rgb(0xffffff),
                trace_hit: rgb(0x00ff6e),
                trace_off: rgb(0xff4b6e),
                contour: rgb(0xd2d2ff),
                excursion: rgb(0xff5050),
                loop_shade: rgba(0xffd70037),
            }
        } else {
            Self {
                app_bg: rgb(0x14181f),
                panel_bg: rgb(0x1b2029),
                card_bg: rgb(0x212733),
                border: rgb(0x333c4d),
                text: rgb(0xe8eef6),
                muted_text: rgb(0x9aa7ba),
                accent: rgb(0x428ad6),
                accent_text: rgb(0x0c1016),
                button_bg: rgb(0x283040),
                button_hover: rgb(0x344056),
                button_disabled_bg: rgb(0x1e232d),
                button_disabled_text: rgb(0x636e80),
                input_bg: rgb(0x11151c),
                input_focus_border: rgb(0x60beff),
                success: rgb(0x5aeb82),
                warning: rgb(0xf8d45c),
                danger: rgb(0xf56e6e),
                banner_bg: rgb(0x331c20),
                modal_backdrop: rgba(0x0a0d12b8),
                roll_bg: rgb(0x14181f),
                ruler_bg: rgb(0x1b2029),
                grid_line: rgb(0x262d3a),
                octave_line: rgb(0x4c586c),
                comfort_shade: rgba(0x409cff18),
                target_fill: rgb(0x428ad6),
                target_stroke: rgb(0x9aceff),
                target_active_fill: rgb(0x60beff),
                target_ambiguous_fill: rgb(0xb8863a),
                target_stripe: rgb(0x241c12),
                target_excluded: rgb(0x484e5a),
                tolerance_band: rgba(0x58e09822),
                playhead: rgb(0xf8d45c),
                trace_hit: rgb(0x4ee890),
                trace_off: rgb(0xf57272),
                contour: rgba(0xdce8ff8c),
                excursion: rgb(0xeb6060),
                loop_shade: rgba(0xf8d45c23),
            }
        }
    }
}
