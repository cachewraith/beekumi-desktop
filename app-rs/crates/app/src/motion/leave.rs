//! What opens and what leaves (#300). GPUI draws a view from its state, so what a click closes is
//! gone from the next frame. [`kept`] remembers a menu's or a list's state a moment longer and
//! [`Pop`] draws it fading: without clicks, keys or a place in the accessibility tree, as the
//! action itself was done at the click. A dialog is an entity and leaves in `shell/leaving.rs`.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui_kit::*;

use super::{ms, ui_ease};

/// How long something takes to come and to go (ms, before the Animations speed): it goes a
/// little faster than it comes.
#[derive(Clone, Copy)]
pub struct Times {
    pub come: u64,
    pub go: u64,
}

/// A press and a button's hover fill.
pub const TOUCH: Times = Times { come: 120, go: 120 };
/// Menus, lists and popovers (`refresh-pop`).
pub const POP: Times = Times { come: 130, go: 110 };
/// Dialogs and the dimmed layer under them.
pub const DIALOG: Times = Times { come: 200, go: 140 };
/// The right panel and the space it takes.
pub const PANEL: Times = Times { come: 180, go: 150 };

/// How far (0-1) something is toward on, turning back from where it is when that changes.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    on: bool,
    at: Instant,
    from: f32,
}

impl Level {
    /// On or off for good: nothing to animate.
    pub fn still(on: bool) -> Self {
        Level {
            on,
            at: Instant::now(),
            from: end(on),
        }
    }

    pub fn on(&self) -> bool {
        self.on
    }

    /// How far it is now, and whether it still moves.
    pub fn now(&self, t: Times) -> (f32, bool) {
        self.after(self.at.elapsed(), ms(if self.on { t.come } else { t.go }))
    }

    /// How far it is `ran` after the last turn, when a whole one takes `all` (None: no motion).
    fn after(&self, ran: Duration, all: Option<Duration>) -> (f32, bool) {
        let to = end(self.on);
        let ran = all.map_or(1., |d| (ran.as_secs_f32() / d.as_secs_f32()).min(1.));
        if ran >= 1. || self.from == to {
            return (to, false);
        }
        (self.from + (to - self.from) * ui_ease()(ran), true)
    }

    /// Turns toward `on`, from where it is now.
    pub fn turn(&mut self, on: bool, t: Times) {
        if self.on != on {
            let from = self.now(t).0;
            *self = Level {
                on,
                at: Instant::now(),
                from,
            };
        }
    }
}

fn end(on: bool) -> f32 {
    if on {
        1.
    } else {
        0.
    }
}

thread_local! {
    /// Something that leaves is being built or drawn.
    static LEAVING: Cell<bool> = const { Cell::new(false) };
}

/// Whether what is built now is on its way out: it must not take the keyboard, and lists open
/// in it don't show.
pub fn leaving() -> bool {
    LEAVING.with(Cell::get)
}

struct Kept<T> {
    level: Level,
    value: Option<T>,
}

impl<T: Clone> Kept<T> {
    /// Takes this frame's state; what to draw of it, if anything.
    fn step(&mut self, now: Option<T>) -> Option<(T, Pop)> {
        match now {
            Some(v) => {
                // Opened anew it has its own way in; caught while it left, it turns back.
                if !self.level.on() && self.level.now(POP).0 <= 0. {
                    self.level = Level::still(true);
                }
                self.level.turn(true, POP);
                self.value = Some(v);
            }
            None => self.level.turn(false, POP),
        }
        let (level, moving) = self.level.now(POP);
        if !self.level.on() && !moving {
            self.value = None;
        }
        let pop = Pop {
            level,
            moving,
            going: !self.level.on(),
        };
        self.value.clone().map(|v| (v, pop))
    }
}

/// The state of a menu or list that opens and closes: `now` while it is open, then what it last
/// was while it fades out. Call it in every render, under a key of its own in that view, and draw
/// what comes back through [`Pop::wrap`]. Plain values, at most a text field: it is let go by a
/// frame, and a hidden window draws none.
pub fn kept<T: Clone + 'static>(
    key: impl Into<ElementId>,
    now: Option<T>,
    window: &mut Window,
) -> Option<(T, Pop)> {
    if leaving() {
        return None;
    }
    window.with_global_id(key.into(), |id, window| {
        window.with_element_state(id, |was: Option<Kept<T>>, _| {
            let mut k = was.unwrap_or(Kept {
                level: Level::still(false),
                value: None,
            });
            (k.step(now), k)
        })
    })
}

/// [`kept`] for something that is only open or not.
pub fn kept_open(key: impl Into<ElementId>, open: bool, window: &mut Window) -> Option<Pop> {
    kept(key, open.then_some(()), window).map(|(_, pop)| pop)
}

/// How something from [`kept`] is drawn this frame.
#[derive(Clone, Copy)]
pub struct Pop {
    level: f32,
    moving: bool,
    going: bool,
}

impl Pop {
    pub fn at(level: f32, moving: bool, going: bool) -> Self {
        Pop {
            level,
            moving,
            going,
        }
    }

    /// All there, with its own way in.
    pub fn open() -> Self {
        Pop::at(1., false, false)
    }

    /// Closed already, and fading: leave out the layer that catches clicks beside it.
    pub fn going(&self) -> bool {
        self.going
    }

    pub fn level(&self) -> f32 {
        self.level
    }

    /// `child` as far as it is there. Always wrap, also what stays: the ids under it must not
    /// change when it starts to leave, or its own way in would start again.
    pub fn wrap(&self, child: impl IntoElement) -> Div {
        div()
            .opacity(self.level)
            .child(super::keep_ticking_while(self.moving))
            .child(inert(self.going, child))
    }

    /// The layer under it that takes the clicks beside it, when that is drawn on its own: let go
    /// with the first frame of the way out.
    pub fn layer(&self, child: impl IntoElement) -> Div {
        div().child(Inert {
            id: "pop-layer",
            ..inert(self.going, child)
        })
    }
}

/// A page's dialog on its way out, when more than plain values make it (inputs, a sign-in): a
/// timer lets it go, as a hidden window draws no frame that would.
pub struct Away<T> {
    /// Only empty while it is drawn from somewhere else.
    pub value: Option<T>,
    level: Level,
    _let_go: Task<()>,
}

impl<T> Away<T> {
    /// `slot`: where the view keeps it. None with animations off: it is gone at once.
    pub fn new<V: 'static>(
        value: T,
        cx: &mut Context<V>,
        slot: impl Fn(&mut V) -> &mut Option<Away<T>> + 'static,
    ) -> Option<Self> {
        let all = ms(DIALOG.go)?;
        let mut level = Level::still(true);
        level.turn(false, DIALOG);
        cx.notify();
        let let_go = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(all).await;
            let _ = this.update(cx, |this, cx| {
                *slot(this) = None;
                cx.notify();
            });
        });
        Some(Away {
            value: Some(value),
            level,
            _let_go: let_go,
        })
    }

    pub fn pop(&self) -> Pop {
        let (level, moving) = self.level.now(DIALOG);
        Pop::at(level, moving, true)
    }
}

/// `child`, and while `on` out of reach: it gets no pointer, isn't said by a screen reader and
/// doesn't take the keyboard.
pub fn inert(on: bool, child: impl IntoElement) -> Inert {
    Inert {
        id: "pop",
        on,
        child: child.into_any_element(),
    }
}

pub struct Inert {
    id: &'static str,
    on: bool,
    child: AnyElement,
}

impl Inert {
    fn within<R>(on: bool, f: impl FnOnce() -> R) -> R {
        let was = LEAVING.with(|l| l.replace(l.get() || on));
        let r = f();
        LEAVING.with(|l| l.set(was));
        r
    }
}

impl IntoElement for Inert {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Inert {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<Role> {
        self.on.then_some(Role::Group)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_hidden();
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let id = Self::within(self.on, || self.child.request_layout(window, cx));
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // A hitbox is only met inside the mask it was made under: under an empty one, never.
        let mask = self.on.then(|| ContentMask {
            bounds: Bounds::default(),
        });
        Self::within(self.on, || {
            window.with_content_mask(mask, |window| self.child.prepaint(window, cx));
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::within(self.on, || self.child.paint(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::{Inert, Kept, Level};
    use std::time::Duration;

    const ALL: Option<Duration> = Some(Duration::from_millis(100));

    fn half() -> Duration {
        Duration::from_millis(50)
    }

    #[test]
    fn a_level_goes_all_the_way_and_stops() {
        let mut l = Level::still(false);
        assert_eq!(l.after(half(), ALL), (0., false));
        l.on = true;
        let (mid, moving) = l.after(half(), ALL);
        assert!(moving && mid > 0. && mid < 1.);
        assert_eq!(l.after(Duration::from_millis(100), ALL), (1., false));
        // Animations off: there at once.
        assert_eq!(l.after(Duration::ZERO, None), (1., false));
    }

    #[test]
    fn turning_back_starts_from_where_it_is() {
        let mut l = Level::still(false);
        l.on = true;
        let mid = l.after(half(), ALL).0;
        let back = Level {
            on: false,
            from: mid,
            ..l
        };
        assert_eq!(back.after(Duration::ZERO, ALL), (mid, true));
        let later = back.after(half(), ALL).0;
        assert!(later < mid && later > 0.);
        assert_eq!(back.after(Duration::from_secs(1), ALL), (0., false));
    }

    #[test]
    fn what_never_opened_has_nothing_to_keep() {
        let mut k = Kept {
            level: Level::still(false),
            value: None::<u8>,
        };
        assert!(k.step(None).is_none());
        // Open: drawn whole, its own motion brings it in.
        let (v, pop) = k.step(Some(7)).unwrap();
        assert_eq!((v, pop.level, pop.going), (7, 1., false));
        // Closed and faded: gone, and nothing is held.
        k.level = Level::still(false);
        assert!(k.step(None).is_none());
        assert!(k.value.is_none());
    }

    #[test]
    fn only_what_leaves_is_marked() {
        assert!(!super::leaving());
        Inert::within(true, || {
            assert!(super::leaving());
            // Something open inside something that leaves goes with it.
            Inert::within(false, || assert!(super::leaving()));
        });
        assert!(!super::leaving());
    }
}
