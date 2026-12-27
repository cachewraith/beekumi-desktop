//! The press (#300): a tint of the words' own colour that fades in over a control while the
//! button is held on it and out when it is let go, from wherever it got to. [`super::glow`] and
//! [`super::hover_fill`] have it; what has neither takes [`press`] as a child.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::*;

use super::leave::{Level, TOUCH};

/// How strong the tint is on a quiet fill and on a solid one.
const QUIET: f32 = 0.06;
const SOLID: f32 = 0.14;

thread_local! {
    /// A control took the press under way: what it sits in stays as it is.
    static TAKEN: Cell<bool> = const { Cell::new(false) };
}

/// A control's press: held down on it, and how far the tint is.
#[derive(Clone)]
pub(super) struct Press {
    down: Rc<Cell<bool>>,
    level: Level,
}

impl Default for Press {
    fn default() -> Self {
        Press {
            down: Rc::default(),
            level: Level::still(false),
        }
    }
}

impl Press {
    /// Tints `bounds` as far as the press is and follows the button; whether it still moves.
    pub(super) fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        radii: Corners<Pixels>,
        solid: bool,
        hitbox: &Hitbox,
        window: &mut Window,
    ) -> bool {
        // Slid off it, letting go does nothing: it is no longer pressed.
        let on = self.down.get() && hitbox.is_hovered(window);
        self.level.turn(on, TOUCH);
        let (level, moving) = self.level.now(TOUCH);
        if level > 0. {
            let ink = window.text_style().color;
            let most = if solid { SOLID } else { QUIET };
            let tint = Hsla {
                a: most * level,
                ..ink
            };
            window.paint_quad(fill(bounds, tint).corner_radii(radii));
        }
        let view = window.current_view();
        let (down, hit) = (self.down.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                return TAKEN.with(|t| t.set(false));
            }
            // The innermost control hears it first.
            let mine = e.button == MouseButton::Left && hit.is_hovered(window);
            if mine && !TAKEN.with(|t| t.replace(true)) {
                down.set(true);
                cx.notify(view);
            }
        });
        if self.down.get() {
            let down = self.down.clone();
            window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                    down.set(false);
                    cx.notify(view);
                }
            });
            let (down, hit) = (self.down.clone(), hitbox.clone());
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                // Let go outside the window.
                let let_go = e.pressed_button != Some(MouseButton::Left);
                if let_go {
                    down.set(false);
                }
                if let_go || hit.is_hovered(window) != on {
                    cx.notify(view);
                }
            });
        }
        moving
    }
}

/// The press alone, for a control whose fill is its own: a child of it, covering it. `radius` as
/// the control's corners.
pub fn press(radius: impl Into<AbsoluteLength>) -> Pressed {
    chosen(false, transparent_black(), radius)
}

/// [`press`] over the `fill` that marks one of several as chosen, which fades in and out.
pub fn chosen(on: bool, fill: Hsla, radius: impl Into<AbsoluteLength>) -> Pressed {
    Pressed {
        on,
        fill,
        radius: radius.into(),
    }
}

pub struct Pressed {
    on: bool,
    fill: Hsla,
    radius: AbsoluteLength,
}

impl IntoElement for Pressed {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Pressed {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some("press".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (cover(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Hitbox {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        _: &mut App,
    ) {
        let Some(id) = id else { return };
        let radius = self.radius.to_pixels(window.rem_size());
        let radii = Corners::all(radius).clamp_radii_for_quad_size(bounds.size);
        let moving = window.with_element_state(id, |was: Option<(Level, Press)>, window| {
            let (mut chosen, mut press) =
                was.unwrap_or_else(|| (Level::still(self.on), Press::default()));
            chosen.turn(self.on, TOUCH);
            let (level, turning) = chosen.now(TOUCH);
            if level > 0. {
                let bg = self.fill.opacity(level);
                window.paint_quad(fill(bounds, bg).corner_radii(radii));
            }
            let pressing = press.paint(bounds, radii, false, hitbox, window);
            (turning || pressing, (chosen, press))
        });
        if moving {
            window.request_animation_frame();
        }
    }
}

/// The layout of something that covers its parent.
pub(super) fn cover(window: &mut Window, cx: &mut App) -> LayoutId {
    let mut style = Style {
        position: Position::Absolute,
        ..Default::default()
    };
    style.inset = Edges::all(px(0.).into());
    window.request_layout(style, [], cx)
}
