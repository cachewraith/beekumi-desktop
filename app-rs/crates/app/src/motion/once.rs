//! What plays once as it comes (`super::animate`), and a way to say it was there already (#310).
//! GPUI's own `with_animation` forgets that it ran as soon as its element isn't drawn for a
//! frame: a chat coming back to the front would fade its cards in again.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui_kit::*;

thread_local! {
    static STILL: Cell<bool> = const { Cell::new(false) };
}

/// While it lives, what is built with `super::animate` for the first time is at its end already.
pub struct Still(bool);

/// For a view that builds itself: `on` when it was not on screen the frame before.
#[must_use]
pub fn still_when(on: bool) -> Still {
    Still(STILL.replace(on))
}

impl Drop for Still {
    fn drop(&mut self) {
        STILL.set(self.0);
    }
}

/// How far (0-1, linear) one that began at `start` is; None: it was there already.
fn ran(start: Option<Instant>, now: Instant, dur: Duration) -> f32 {
    let Some(start) = start.filter(|_| !dur.is_zero()) else {
        return 1.;
    };
    (now.duration_since(start).as_secs_f32() / dur.as_secs_f32()).min(1.)
}

/// `el` as `f` draws it from 0 to 1 over `dur`, the first time it is drawn.
pub struct Once<E> {
    id: ElementId,
    el: Option<E>,
    dur: Duration,
    still: bool,
    f: Box<dyn Fn(E, f32) -> E>,
}

pub fn once<E: IntoElement + 'static>(
    el: E,
    id: ElementId,
    dur: Duration,
    f: impl Fn(E, f32) -> E + 'static,
) -> Once<E> {
    Once {
        id,
        el: Some(el),
        dur,
        still: STILL.get(),
        f: Box::new(f),
    }
}

impl<E: IntoElement + 'static> IntoElement for Once<E> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<E: IntoElement + 'static> Element for Once<E> {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Option<AnyElement>) {
        let now = Instant::now();
        let t = id.map_or(1., |id| {
            window.with_element_state(id, |was: Option<Option<Instant>>, _| {
                let start = was.unwrap_or((!self.still).then_some(now));
                (ran(start, now, self.dur), start)
            })
        });
        if t < 1. {
            window.request_animation_frame();
        }
        let mut el = (self.el.take()).map(|el| (self.f)(el, t).into_any_element());
        let layout = match &mut el {
            Some(el) => el.request_layout(window, cx),
            None => window.request_layout(Style::default(), [], cx),
        };
        (layout, el)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        el: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(el) = el {
            el.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        el: &mut Option<AnyElement>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(el) = el {
            el.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::*;

    #[test]
    fn it_runs_once_and_not_at_all_when_it_was_there() {
        let (now, dur) = (Instant::now(), Duration::from_millis(200));
        assert_eq!(ran(Some(now), now, dur), 0.);
        assert_eq!(ran(Some(now), now + dur / 2, dur), 0.5);
        assert_eq!(ran(Some(now), now + dur * 3, dur), 1.);
        assert_eq!(ran(None, now, dur), 1.);
        assert_eq!(ran(Some(now), now, Duration::ZERO), 1.);
    }

    /// Only what the view builds while it says so: a dialog drawn after it still fades in.
    #[test]
    fn being_there_already_ends_with_its_view() {
        let still = || once(div(), "x".into(), Duration::ZERO, |d, _| d).still;
        assert!(!still());
        {
            let _outer = still_when(true);
            assert!(still());
            {
                let _inner = still_when(false);
                assert!(!still());
            }
            assert!(still());
        }
        assert!(!still());
    }
}
