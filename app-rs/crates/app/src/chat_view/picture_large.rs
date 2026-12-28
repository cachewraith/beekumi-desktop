//! A picture opened large over the whole window (#309): the wheel zooms where the pointer is, a
//! trackpad and a drag move it, a double click fits it again, and Esc closes.

use std::sync::Arc;

use beekumi_diagrams::ROOM;
use beekumi_i18n::t;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use super::picture_bar::{button, frame, icon, note_of, save_buttons, Of};
use crate::a11y::A11y as _;
use crate::pictures::{self, Key};
use crate::tokens::cpx;

/// The furthest in and out from the size that fits.
const ZOOM: (f32, f32) = (0.5, 12.);
/// One press of + or a step of the wheel.
const STEP: f32 = 1.2;
/// The most a small picture is made bigger to fill the window.
const FIT_MAX: f32 = 2.;
/// Free around it, in CSS px.
const EDGE: f32 = 56.;

struct Large {
    of: Of,
    window: WindowId,
    focus: FocusHandle,
    /// What had the keyboard before.
    before: Option<FocusHandle>,
    /// 1 fits the window.
    zoom: f32,
    /// How far its middle is from the window's.
    pan: Point<Pixels>,
    /// Where the pointer was last, while it drags.
    drag: Option<Point<Pixels>>,
}

#[derive(Default)]
struct Open(Option<Entity<Large>>);

impl Global for Open {}

pub(super) fn open(of: Of, window: &mut Window, cx: &mut App) {
    let before = window.focused(cx);
    let id = window.window_handle().window_id();
    let large = cx.new(|cx| Large {
        of,
        window: id,
        focus: cx.focus_handle(),
        before,
        zoom: 1.,
        pan: Point::default(),
        drag: None,
    });
    let focus = large.read(cx).focus.clone();
    let key = large.read(cx).key();
    pictures::retry(&key, cx);
    cx.set_global(Open(Some(large)));
    window.focus(&focus, cx);
    window.refresh();
}

fn opened(window: &Window, cx: &App) -> Option<Entity<Large>> {
    let large = cx.try_global::<Open>()?.0.clone()?;
    (large.read(cx).window == window.window_handle().window_id()).then_some(large)
}

/// Closes the one in this window; false when there is none.
pub(crate) fn close(window: &mut Window, cx: &mut App) -> bool {
    let Some(large) = opened(window, cx) else {
        return false;
    };
    let before = large.read(cx).before.clone();
    cx.set_global(Open(None));
    if let Some(before) = before {
        window.focus(&before, cx);
    }
    window.refresh();
    true
}

/// The layer over the window, if one is open in it.
pub(crate) fn layer(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let large = opened(window, cx)?;
    let size = window.viewport_size();
    let id = large.entity_id();
    let sheet = div().w(size.width).h(size.height).occlude().child(large);
    Some(
        deferred(
            anchored()
                .position(point(px(0.), px(0.)))
                .child(crate::motion::fade_in(sheet, ("picture-large", id), 160)),
        )
        .with_priority(4)
        .into_any_element(),
    )
}

/// The pan that keeps what is under `at` (from the window's middle) there while the picture
/// goes from one zoom to another.
fn pan_to(pan: Point<Pixels>, at: Point<Pixels>, by: f32) -> Point<Pixels> {
    at - (at - pan).map(|v| v * by)
}

impl Large {
    fn key(&self) -> Key {
        Key {
            kind: self.of.kind,
            code: self.of.code.clone(),
            room: pictures::room_of(self.of.kind, ROOM.1),
            large: true,
        }
    }

    /// Zooms by `by` around a place in the window; None is its middle.
    fn zoom_by(&mut self, by: f32, at: Option<Point<Pixels>>, window: &Window) {
        let to = (self.zoom * by).clamp(ZOOM.0, ZOOM.1);
        let middle = middle(window);
        let at = at.map_or(Point::default(), |p| p - middle);
        self.pan = pan_to(self.pan, at, to / self.zoom);
        self.zoom = to;
    }

    fn fit(&mut self) {
        self.zoom = 1.;
        self.pan = Point::default();
    }

    fn wheel(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let zooms = e.modifiers.control || e.modifiers.platform;
        match e.delta {
            // A trackpad moves it as it moves any page.
            ScrollDelta::Pixels(by) if !zooms => self.pan += by,
            ScrollDelta::Pixels(by) => {
                self.zoom_by((f32::from(by.y) / 200.).exp(), Some(e.position), window);
            }
            ScrollDelta::Lines(by) => {
                let by = if by.y == 0. { by.x } else { by.y };
                // A step a notch, however many lines the system makes of one.
                self.zoom_by(STEP.powf(by.clamp(-1., 1.)), Some(e.position), window);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let step = cpx(60.);
        match e.keystroke.key.as_str() {
            "+" | "=" => self.zoom_by(STEP, None, window),
            "-" => self.zoom_by(1. / STEP, None, window),
            "0" => self.fit(),
            "left" => self.pan.x += step,
            "right" => self.pan.x -= step,
            "up" => self.pan.y += step,
            "down" => self.pan.y -= step,
            "escape" => {
                cx.stop_propagation();
                window.defer(cx, |window, cx| {
                    close(window, cx);
                });
                return;
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

fn middle(window: &Window) -> Point<Pixels> {
    let size = window.viewport_size();
    point(size.width / 2., size.height / 2.)
}

impl Render for Large {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // In the theme of now, should it change while this is open.
        self.of.look = Arc::new(pictures::look(super::prefs::chat_size(cx), cx));
        let (key, look) = (self.key(), self.of.look.clone());
        let name = super::pictures::name_of(Some(self.of.kind));
        let label = super::pictures::said(name, &key, cx);
        let (zoom, pan) = (self.zoom, self.pan);
        let picture = canvas(
            move |bounds, window, cx| {
                let shape = pictures::shape(&key, cx);
                let (w, h) = shape.map_or((400., 300.), |s| (s.width, s.height));
                let room = bounds.size.map(|v| f32::from(v - cpx(EDGE * 2.)).max(40.));
                let fits = (room.width / w).min(room.height / h);
                let scale = fits.min(FIT_MAX * crate::tokens::zoom()) * zoom;
                let screen = window.scale_factor();
                let refused = super::pictures::refused;
                let image = pictures::pixels(&key, &look, scale * screen, refused, cx)?;
                let size = size(px(w * scale), px(h * scale));
                let middle = bounds.center() + pan;
                let origin = point(middle.x - size.width / 2., middle.y - size.height / 2.);
                let origin = origin.map(|v| px((f32::from(v) * screen).round() / screen));
                Some((Bounds { origin, size }, image))
            },
            |_, painted, window, _| {
                if let Some((at, image)) = painted {
                    let _ = window.paint_image(at, at, Corners::default(), image, 0, false);
                }
            },
        );
        let percent = format!("{}%", (zoom * 100.).round());
        let bar = frame(cx)
            .absolute()
            .top(cpx(14.))
            .right(cpx(14.))
            .children(note_of(&self.of, cx))
            .child(
                button("large-out", t!("Zoom out"), cx)
                    .child("\u{2212}")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.zoom_by(1. / STEP, None, window);
                        cx.notify();
                    })),
            )
            .child(
                button("large-fit", t!("Fit the window"), cx)
                    .min_w(cpx(44.))
                    .child(percent)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.fit();
                        cx.notify();
                    })),
            )
            .child(
                button("large-in", t!("Zoom in"), cx)
                    .child("+")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.zoom_by(STEP, None, window);
                        cx.notify();
                    })),
            )
            .children(save_buttons(&self.of, cx))
            .child(
                button("large-close", t!("Close"), cx)
                    .child(icon("Close", cx))
                    .on_click(|_, window, cx| {
                        close(window, cx);
                    }),
            );
        div()
            .id("picture-large")
            .a11y_dialog(label)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .child(
                div()
                    .id("large-stage")
                    .absolute()
                    .inset_0()
                    .cursor(if self.drag.is_some() {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .on_scroll(cx.listener(Self::wheel))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, _, cx| {
                            this.drag = Some(e.position);
                            if e.click_count == 2 {
                                this.fit();
                            }
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        let Some(from) = this.drag else { return };
                        // Let go outside the window.
                        this.drag = e.dragging().then_some(e.position);
                        if this.drag.is_some() {
                            this.pan += e.position - from;
                        }
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.drag = None;
                            cx.notify();
                        }),
                    )
                    .child(picture.size_full()),
            )
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn zooming_keeps_what_is_under_the_pointer() {
        let p = |x: f32, y: f32| point(px(x), px(y));
        // In the middle nothing moves; elsewhere the picture moves the other way.
        assert_eq!(pan_to(p(0., 0.), p(0., 0.), 2.), p(0., 0.));
        assert_eq!(pan_to(p(0., 0.), p(100., 40.), 2.), p(-100., -40.));
        let there = pan_to(p(5., -3.), p(100., 40.), 1.5);
        let back = pan_to(there, p(100., 40.), 1. / 1.5);
        assert!((f32::from(back.x) - 5.).abs() < 0.01 && (f32::from(back.y) + 3.).abs() < 0.01);
    }
}
