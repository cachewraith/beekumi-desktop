//! The cable from a project to its chats, and a card's coloured surface (#302). Every chat has
//! its own curve off the trunk and ends in a plug on its card's left edge; the colour of what a
//! chat does runs from the project down to it. While one works a light runs down the cable,
//! the plug pulses as it arrives, and the light goes on along the card's border, over and
//! under at once.
//!
//! GPUI has no gradient borders and a drawn path costs a pass over the whole window, so
//! everything here is plain boxes: a border is the card's own border drawn in strips, each cut
//! to its place and in its strength.

use super::beat::due;
use super::*;
use crate::chat_places::{RowState, RowTone};
use crate::motion::mix;
use crate::theme::readable_on;
use std::cell::RefCell;
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_4, TAU};
use std::rc::Rc;
use std::time::Instant;

/// How far a project's cards sit in from the list's left edge, past the cable (CSS px). The
/// plugs are centred on it.
pub(super) const INDENT: f32 = 24.;
/// The trunk's middle: under the middle of the project's icon.
const TRUNK_X: f32 = 15.5;
/// The trunk starts under the project's icon, this far over the first card.
const RISE: f32 = 3.;
const BEND: f32 = 5.;
/// Room over and under each row.
const GAP: f32 = 1.;
const WIRE: f32 = 1.5;
const PLUG: f32 = 6.;
/// Where the cable meets a card (the middle of its title) and a plain row, below their top.
pub(super) const CARD_Y: f32 = 17.;
pub(super) const ROW_Y: f32 = 14.;

// ---- What a chat does, and its colours -------------------------------------------------------

/// What a card shows of what its chat does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Look {
    Rest,
    Working,
    Background,
    NeedsYou,
    Failed,
}

impl Look {
    pub(super) fn of(status: Option<&str>, state: Option<&RowState>) -> Look {
        match state.map(|s| s.tone) {
            Some(RowTone::Working) if status == Some("background") => Look::Background,
            Some(RowTone::Working) => Look::Working,
            Some(RowTone::Warn) => Look::NeedsYou,
            Some(RowTone::Bad) => Look::Failed,
            Some(RowTone::Done) | None => Look::Rest,
        }
    }

    /// The state's colour: its cable, plug, background and border.
    pub(super) fn color(self, p: &Pal) -> Option<Hsla> {
        match self {
            Look::Rest => None,
            Look::Working | Look::Background => Some(p.working),
            Look::NeedsYou => Some(p.warn),
            Look::Failed => Some(p.err),
        }
    }

    /// Only an agent at work moves, and only it keeps the clock going.
    pub(super) fn moves(self) -> bool {
        self == Look::Working
    }
}

/// How strong a state's background is at a card's left and right edge.
fn fade(open: bool) -> (f32, f32) {
    if open {
        (0.24, 0.08)
    } else {
        (0.17, 0.03)
    }
}

/// The text colours of a card: each reads (4.5:1) on what is under it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Inks {
    pub title: Hsla,
    pub line2: Hsla,
    /// The state's word, on its label for the loud ones, and the time on line 2.
    pub state: Hsla,
}

/// `lit`: under the pointer or the keyboard; `open`: the chat in front.
pub(super) fn inks(look: Look, open: bool, lit: bool, dim: bool, p: &Pal) -> Inks {
    let on = |c: Hsla| mix(p.side, c.opacity(1.), c.a);
    let Some(color) = look.color(p) else {
        let bright = open || lit;
        return Inks {
            title: match () {
                _ if bright => p.tx,
                _ if dim => p.mu,
                _ => readable_on(mix(p.side, p.tx, 0.865), p.side),
            },
            line2: readable_on(on(if bright { p.mu } else { p.fa }), p.side),
            state: readable_on(p.ok, p.side),
        };
    };
    let (left, right) = fade(open);
    let under = |a: f32| mix(p.side, color, a);
    // The word starts past the middle of the card.
    let word = under((left + right) / 2.);
    let label = match look {
        Look::NeedsYou | Look::Failed => mix(word, color, super::cards::LABEL),
        _ => word,
    };
    Inks {
        title: readable_on(p.tx, under(left)),
        line2: readable_on(on(p.mu), under(left)),
        state: readable_on(color, label),
    }
}

/// The cable at rest and lit: greys between the sidebar and its text, opaque so that where two
/// lie over each other nothing shows.
fn greys(p: &Pal) -> (Hsla, Hsla) {
    (mix(p.side, p.tx, 0.225), mix(p.side, p.tx, 0.64))
}

// ---- Colours that change -------------------------------------------------------------------

thread_local! {
    /// Per window and key: the colour it left, the one it goes to, and since when. A chat may
    /// be open in one window and only listed in another.
    static SHOWN: RefCell<HashMap<(WindowId, SharedString), (Hsla, Hsla, Instant)>> =
        RefCell::default();
}

/// `key`'s colour on its way to `to` (`ms`, from wherever it got to), and whether it still moves.
fn eased(window: WindowId, key: SharedString, to: Hsla, ms: u64) -> (Hsla, bool) {
    SHOWN.with_borrow_mut(|shown| {
        let now = Instant::now();
        let at = |(a, b, since): (Hsla, Hsla, Instant)| {
            let t = crate::motion::ms(ms).map_or(1., |d| {
                (since.elapsed().as_secs_f32() / d.as_secs_f32()).min(1.)
            });
            let color = if t < 1. {
                mix(a, b, crate::motion::ui_ease()(t))
            } else {
                b
            };
            (color, t < 1. && a != b)
        };
        let e = shown.entry((window, key)).or_insert((to, to, now));
        if e.1 != to {
            *e = (at(*e).0, to, now);
        }
        at(*e)
    })
}

// ---- A line cut into places ---------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Bend {
    Straight,
    /// The first half of a quarter circle, and the second.
    Leaving,
    Arriving,
}

/// A stretch of a line and the box it lies in, to cut the line anywhere along it. A corner is
/// two: along one axis up to its diagonal, then along the other.
#[derive(Clone, Copy)]
struct Piece {
    len: f32,
    vertical: bool,
    from: f32,
    to: f32,
    /// The box across the axis.
    across: (f32, f32),
    bend: Bend,
    /// What the box takes before its start and after its end (the outside of a corner).
    pad: (f32, f32),
}

impl Piece {
    fn at(&self, f: f32) -> f32 {
        let along = match self.bend {
            Bend::Straight => f,
            Bend::Leaving => (f * FRAC_PI_4).sin() / FRAC_1_SQRT_2,
            Bend::Arriving => 1. - ((1. - f) * FRAC_PI_4).sin() / FRAC_1_SQRT_2,
        };
        self.from + (self.to - self.from) * along
    }

    /// The box of this stretch from `a` to `b` (0–1 of it): left, top, right, bottom.
    fn cut(&self, a: f32, b: f32) -> [f32; 4] {
        let dir = (self.to - self.from).signum();
        let start = self.at(a) - if a <= 0. { dir * self.pad.0 } else { 0. };
        let end = self.at(b) + if b >= 1. { dir * self.pad.1 } else { 0. };
        let (s0, s1) = (start.min(end), start.max(end));
        let (c0, c1) = (
            self.across.0.min(self.across.1),
            self.across.0.max(self.across.1),
        );
        if self.vertical {
            [c0, s0, c1, s1]
        } else {
            [s0, c0, s1, c1]
        }
    }
}

fn length(pieces: &[Piece]) -> f32 {
    pieces.iter().map(|p| p.len).sum()
}

/// The boxes of a line from `a` to `b` along it.
fn cuts(pieces: &[Piece], a: f32, b: f32) -> Vec<[f32; 4]> {
    let mut start = 0.;
    let mut out = vec![];
    for p in pieces {
        let (f0, f1) = ((a - start) / p.len, (b - start) / p.len);
        start += p.len;
        if p.len > 0. && f1 > 0. && f0 < 1. {
            out.push(p.cut(f0.max(0.), f1.min(1.)));
        }
    }
    out
}

/// Half of a card's border from its plug: up over the top (or down under the bottom) to the
/// middle of its right edge. `pad`: how far a line on it may reach outside the card.
fn half(card: [f32; 4], plug: f32, radius: f32, up: bool, pad: f32) -> [Piece; 7] {
    let [l, t, r, b] = card;
    // Inward from the edge this half runs along.
    let (edge, s) = if up { (t, 1.) } else { (b, -1.) };
    let round = edge + s * radius;
    let split = edge + s * radius * (1. - FRAC_1_SQRT_2);
    let mid = (t + b) / 2.;
    let outside = edge - s * pad;
    let corner = radius * FRAC_PI_4;
    let cut = radius * (1. - FRAC_1_SQRT_2);
    let piece = |vertical, from: f32, to: f32, across, bend| Piece {
        len: match bend {
            Bend::Straight => (to - from).abs(),
            _ => corner,
        },
        vertical,
        from,
        to,
        across,
        bend,
        pad: (0., 0.),
    };
    let (left, right) = ((l - pad, l + radius), (r - radius, r + pad));
    [
        piece(true, plug, round, left, Bend::Straight),
        piece(true, round, split, left, Bend::Leaving),
        Piece {
            pad: (cut + pad, 0.),
            ..piece(false, l + cut, l + radius, (outside, split), Bend::Arriving)
        },
        piece(
            false,
            l + radius,
            r - radius,
            (outside, round),
            Bend::Straight,
        ),
        Piece {
            pad: (0., cut + pad),
            ..piece(false, r - radius, r - cut, (outside, split), Bend::Leaving)
        },
        piece(true, split, round, right, Bend::Arriving),
        piece(true, round, mid, right, Bend::Straight),
    ]
}

// ---- The light's course -------------------------------------------------------------------

/// Where the light is in the cable at `t` of the loop: its tail and head (parts of the way)
/// and its strength.
fn cable_light(t: f32) -> Option<(f32, f32, f32)> {
    const END: f32 = 0.42;
    if !(0. ..END).contains(&t) {
        return None;
    }
    let head = 1.16 * t / END;
    let strength = (t / 0.06).min((END - t) / 0.08).clamp(0., 1.);
    Some(((head - 0.16).max(0.), head.min(1.), strength))
}

/// The plug as the light reaches it: the strength and width (CSS px) of the ring round it.
fn plug_pulse(t: f32) -> (f32, f32) {
    let ease = |f: f32| f * f * (3. - 2. * f);
    let k = match t {
        t if t <= 0.32 => 0.,
        t if t <= 0.42 => ease((t - 0.32) / 0.1),
        t if t <= 0.64 => ease(1. - (t - 0.42) / 0.22),
        _ => 0.,
    };
    (1. - 0.65 * k, WIRE + 4.5 * k)
}

/// How long the light's tail is on the border, and its glow (parts of the way round).
const TAIL: f32 = 0.3;
const GLOW: f32 = 0.16;

/// The light's head on the border at `t`, past 1 while its tail runs out.
fn border_light(t: f32) -> Option<f32> {
    let u = (t - 0.38) / 0.52;
    (0. ..1.).contains(&u).then_some(1.34 * u - 0.02)
}

/// The light's strength `d` behind its head.
fn tail(d: f32) -> f32 {
    if !(0. ..TAIL).contains(&d) {
        return 0.;
    }
    0.8 * (1. - (d / TAIL).powf(1.7))
}

// ---- Drawing ------------------------------------------------------------------------------

/// What drawing needs of the window: CSS px as px, and the screen's pixels to a px.
#[derive(Clone, Copy)]
struct Scale {
    k: f32,
    sf: f32,
}

impl Scale {
    fn of(window: &Window) -> Self {
        Scale {
            k: f32::from(window.rem_size()) / 16.,
            sf: window.scale_factor(),
        }
    }

    fn snap(&self, v: f32) -> f32 {
        (v * self.sf).round() / self.sf
    }
}

fn rect([l, t, r, b]: [f32; 4]) -> Bounds<Pixels> {
    Bounds::from_corners(point(px(l), px(t)), point(px(r), px(b)))
}

/// Paints inside `cut` only, whole screen pixels so that neighbours neither overlap nor gap.
fn within(cut: [f32; 4], s: Scale, window: &mut Window, paint: impl FnOnce(&mut Window)) {
    let bounds = rect(cut.map(|v| s.snap(v)));
    if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
        window.with_content_mask(Some(ContentMask { bounds }), paint);
    }
}

/// An upright line `w` wide with soft edges, as a browser draws one between pixels.
fn upright(x: f32, w: f32, (y0, y1): (f32, f32), ink: Hsla, s: Scale, window: &mut Window) {
    if y1 <= y0 {
        return;
    }
    let (l, r) = ((x - w / 2.) * s.sf, (x + w / 2.) * s.sf);
    let (whole_l, whole_r) = (l.ceil(), r.floor());
    for (a, b, cover) in [
        (l.floor(), whole_l, whole_l - l),
        (whole_l, whole_r, 1.),
        (whole_r, r.ceil(), r - whole_r),
    ] {
        if b > a && cover > 0.01 {
            let bounds = rect([a / s.sf, y0, b / s.sf, y1]);
            window.paint_quad(fill(bounds, ink.opacity(ink.a * cover)));
        }
    }
}

/// The cable's way to one chat.
struct Way {
    /// The trunk's middle, on half a screen pixel.
    x: f32,
    top: f32,
    /// Where it leaves the trunk.
    turn: f32,
    /// It ends in a plug; else it runs on to the row.
    plug: bool,
}

impl Way {
    /// Draws it from `a` to `b` (parts of the way).
    fn draw(&self, w: f32, ink: Hsla, (a, b): (f32, f32), s: Scale, window: &mut Window, cx: &App) {
        let r = BEND * s.k;
        let trunk = self.turn - self.top;
        let whole = trunk + r * TAU / 4.;
        let (a, b) = (a * whole, b * whole);
        let y = (self.top + a, self.top + b.min(trunk));
        upright(self.x, w * s.k, y, ink, s, window);
        let half = |vertical, from, to, across, bend, pad| Piece {
            len: r * FRAC_PI_4,
            vertical,
            from,
            to,
            across,
            bend,
            pad: (pad, 0.),
        };
        let (cut, wide) = (r * (1. - FRAC_1_SQRT_2), 4. * s.k);
        let (left, right) = (self.x - wide, self.x + r + wide);
        let split = self.turn + r - cut;
        let corner = [
            half(true, self.turn, split, (left, right), Bend::Leaving, 0.),
            half(
                false,
                self.x + cut,
                self.x + r,
                (split, self.turn + r + wide),
                Bend::Arriving,
                cut + wide,
            ),
        ];
        for cut in cuts(&corner, a - trunk, b - trunk) {
            within(cut, s, window, |window| self.bend(w, ink, s, window, cx));
        }
    }

    /// The round corner, as an icon: drawn once per size, then only placed.
    fn bend(&self, w: f32, ink: Hsla, s: Scale, window: &mut Window, cx: &App) {
        // In the icons' 16-unit box, a whole number of screen pixels.
        let side = (16. * s.k * s.sf).ceil();
        let unit = 16. / side;
        let css = s.k * s.sf * unit;
        let left = (self.x * s.sf).floor() - (5. * s.k * s.sf).ceil();
        let x = (self.x * s.sf - left) * unit;
        let r = BEND * css;
        let on = if self.plug {
            String::new()
        } else {
            format!("H{:.3}", x + (INDENT - TRUNK_X) * css)
        };
        let body = format!(
            r#"<path d="M{x:.3} -2V0Q{x:.3} {r:.3} {:.3} {r:.3}{on}" stroke-width="{:.3}" stroke-linecap="butt" />"#,
            x + r,
            w * css,
        );
        let bounds = Bounds::new(
            point(px(left / s.sf), px(self.turn)),
            size(px(side / s.sf), px(side / s.sf)),
        );
        let path = crate::icons::path_of(&body);
        let _ = window.paint_svg(bounds, path, None, TransformationMatrix::unit(), ink, cx);
    }
}

/// A disc round (`x`, `y`), `d` wide.
fn disc(x: f32, y: f32, d: f32, ink: Hsla, s: Scale, window: &mut Window) {
    let r = (d * s.sf / 2.).round() / s.sf;
    let bounds = rect([x - r, y - r, x + r, y + r]);
    window.paint_quad(fill(bounds, ink).corner_radii(px(r)));
}

/// One row's end of the cable.
#[derive(Clone)]
pub(super) struct Wire {
    /// The row's own key: its colours fade.
    pub key: String,
    pub look: Look,
    pub lit: bool,
    pub open: bool,
    /// Where the cable meets the row, below its top.
    pub y: f32,
    pub plug: bool,
}

impl Wire {
    /// A row that is no chat (a group's heading, "New chat").
    pub(super) fn plain(key: String, y: f32) -> Self {
        Wire {
            key,
            look: Look::Rest,
            lit: false,
            open: false,
            y,
            plug: false,
        }
    }
}

/// The colours of one wire: the coloured way over the grey one (clear at rest), and its plug's
/// ring and middle.
fn wire_inks(w: &Wire, p: &Pal) -> (Hsla, Hsla, Hsla) {
    let (quiet, bright) = greys(p);
    match w.look.color(p) {
        Some(c) if w.look.moves() || w.look == Look::Background => (mix(p.side, c, 0.6), c, c),
        Some(c) => (c, c, c),
        None if w.open => (bright, bright, bright),
        None if w.lit => (bright, bright, p.side),
        None => (bright.opacity(0.), quiet, p.side),
    }
}

/// Whose colour the trunk has on its way to row `i`: of the chats it still leads to, the one that
/// asks for the most. Drawn once, not one over the other, or their soft edges would mix.
fn trunk_of(wires: &[Wire], i: usize) -> Option<usize> {
    let asks = |w: &Wire| match w.look {
        Look::NeedsYou => 6,
        Look::Failed => 5,
        Look::Working => 4,
        Look::Background => 3,
        Look::Rest if w.open => 2,
        Look::Rest if w.lit => 1,
        Look::Rest => 0,
    };
    (i..wires.len())
        .filter(|&j| asks(&wires[j]) > 0)
        .max_by_key(|&j| asks(&wires[j]))
}

/// A project's rows on its cable.
pub(super) fn tree(rows: Vec<(AnyElement, Wire)>, light: Option<f32>, p: &Pal) -> Div {
    let tops: Rc<RefCell<Vec<Bounds<Pixels>>>> =
        Rc::new(RefCell::new(vec![Bounds::default(); rows.len()]));
    let p = *p;
    let (els, wires): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let els = els.into_iter().enumerate().map(|(i, row)| {
        let tops = tops.clone();
        div()
            .relative()
            .flex_none()
            .pl(z(INDENT))
            .py(z(GAP))
            .child(
                canvas(move |b, _, _| tops.borrow_mut()[i] = b, |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(row)
    });
    let els: Vec<_> = els.collect();
    div().relative().flex().flex_col().children(els).child(
        canvas(
            |_, _, _| {},
            move |b, _, window, cx| paint_cable(b, &tops.borrow(), &wires, light, &p, window, cx),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

fn paint_cable(
    list: Bounds<Pixels>,
    rows: &[Bounds<Pixels>],
    wires: &[Wire],
    light: Option<f32>,
    p: &Pal,
    window: &mut Window,
    cx: &App,
) {
    let s = Scale::of(window);
    let left = f32::from(list.left());
    let x = (((left + TRUNK_X * s.k) * s.sf).floor() + 0.5) / s.sf;
    let top = f32::from(list.top()) - RISE * s.k;
    let ways: Vec<Way> = (rows.iter().zip(wires))
        .map(|(b, w)| Way {
            x,
            top,
            turn: s.snap(f32::from(b.top()) + (GAP + w.y - BEND) * s.k),
            plug: w.plug,
        })
        .collect();
    let Some(last) = ways.last() else { return };
    let (quiet, _) = greys(p);
    let trunk = (last.top, last.turn);
    upright(x, WIRE * s.k, trunk, quiet, s, window);
    let here = window.window_handle().window_id();
    let mut moving = false;
    let mut ease = |key: String, to: Hsla| {
        let (now, more) = eased(here, key.into(), to, 160);
        moving |= more;
        now
    };
    let mut plugs = vec![];
    let mut hots = vec![];
    for (i, (way, w)) in ways.iter().zip(wires).enumerate() {
        let (hot, ring, middle) = wire_inks(w, p);
        hots.push(ease(format!("cable-{}", w.key), hot));
        if w.plug {
            plugs.push((
                way,
                i,
                ease(format!("ring-{}", w.key), ring),
                ease(format!("plug-{}", w.key), middle),
            ));
        }
    }
    let mut from = top;
    for (i, way) in ways.iter().enumerate() {
        if let Some(on) = trunk_of(wires, i) {
            upright(x, WIRE * s.k, (from, way.turn), hots[on], s, window);
        }
        from = way.turn;
        way.bend(WIRE, quiet, s, window, cx);
        way.bend(WIRE, hots[i], s, window, cx);
    }
    // Only for a card that can be seen: another's would stand still halfway, as nothing ticks.
    let seen = window.content_mask().bounds;
    let lit: Vec<Option<f32>> = (wires.iter().zip(rows))
        .map(|(w, row)| light.filter(|_| due(w.look, *row, seen)))
        .collect();
    for (way, t) in ways.iter().zip(&lit) {
        if let Some((a, b, strength)) = t.and_then(cable_light) {
            let ink = p.working;
            way.draw(6., ink.opacity(0.22 * strength), (a, b), s, window, cx);
            way.draw(2., ink.opacity(strength), (a, b), s, window, cx);
        }
    }
    let at = s.snap(left + INDENT * s.k);
    for (way, i, ring, middle) in plugs {
        let y = s.snap(way.turn + BEND * s.k);
        let (strength, wide) = lit[i].map_or((1., WIRE), plug_pulse);
        let whole = (PLUG + wide) * s.k;
        disc(at, y, whole, ring.opacity(ring.a * strength), s, window);
        let inner = if middle == ring { PLUG } else { PLUG - WIRE };
        disc(at, y, inner * s.k, middle, s, window);
    }
    if moving {
        window.request_animation_frame();
    }
}

/// A card's surface: the outline and faint fill of the open chat, or its state's background and
/// border, and the light going round it.
#[derive(Clone)]
pub(super) struct Surface {
    pub key: String,
    pub look: Look,
    pub open: bool,
    /// The keyboard is on the card itself: its ring is drawn where the border would be.
    pub focused: bool,
    pub light: Option<f32>,
}

/// The surface as the card's first child, which it covers.
pub(super) fn surface(c: Surface, p: &Pal) -> impl IntoElement {
    let p = *p;
    canvas(
        |_, _, _| {},
        move |b, _, window, _| paint_surface(b, &c, &p, window),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn paint_surface(b: Bounds<Pixels>, c: &Surface, p: &Pal, window: &mut Window) {
    let s = Scale::of(window);
    let radius = f32::from(crate::tokens::r3().to_pixels(window.rem_size()));
    let radius = radius.min(CARD_Y * s.k);
    let here = window.window_handle().window_id();
    let (outline, m1) = eased(
        here,
        format!("open-{}", c.key).into(),
        p.tx.opacity(if c.open { 0.16 } else { 0. }),
        120,
    );
    // At rest the last colour goes out: only how clear it is matters then.
    let (color, m2) = eased(
        here,
        format!("face-{}", c.key).into(),
        c.look.color(p).unwrap_or(p.tx.opacity(0.)),
        300,
    );
    if m1 || m2 {
        window.request_animation_frame();
    }
    let open = outline.a / 0.16;
    let there = color.a;
    let line = |w: f32, ink: Hsla, grow: f32| {
        let grown = b.dilate(px(grow));
        quad(
            grown,
            px(radius + grow),
            transparent_black(),
            px(w),
            ink,
            BorderStyle::Solid,
        )
    };
    let quiet = open * (1. - there);
    if quiet > 0.01 {
        window.paint_quad(fill(b, p.tx.opacity(0.04 * quiet)).corner_radii(px(radius)));
        if !c.focused {
            window.paint_quad(line(s.k, p.tx.opacity(0.16 * quiet), 0.));
        }
    }
    if there < 0.01 {
        return;
    }
    let (shut, front) = (fade(false), fade(true));
    let between = |a: f32, b: f32| (a + (b - a) * open) * there;
    window.paint_quad(
        fill(
            b,
            linear_gradient(
                90.,
                linear_color_stop(color.opacity(between(shut.0, front.0)), 0.),
                linear_color_stop(color.opacity(between(shut.1, front.1)), 1.),
            ),
        )
        .corner_radii(px(radius)),
    );
    if c.focused {
        return;
    }
    let [l, t, r, bottom] = [b.left(), b.top(), b.right(), b.bottom()].map(f32::from);
    let card = [l, t, r, bottom];
    // The border fades from left to right, as the background does.
    let strength = |x: f32| {
        let along = ((x - l) / (r - l)).clamp(0., 1.);
        (1. - 0.78 * along) * between(0.6, 1.)
    };
    let sides = [true, false].map(|up| half(card, t + CARD_Y * s.k, radius, up, 3. * s.k));
    if c.look == Look::Background {
        let dash = 4. * s.k;
        for side in &sides {
            let whole = length(side);
            let mut at = 0.;
            while at < whole {
                for cut in cuts(side, at, at + dash) {
                    let ink = color.opacity(strength((cut[0] + cut[2]) / 2.));
                    within(cut, s, window, |w| w.paint_quad(line(s.k, ink, 0.)));
                }
                at += 2. * dash;
            }
        }
    } else {
        const STRIPS: usize = 16;
        for i in 0..STRIPS {
            let x = |i: usize| l + (r - l) * i as f32 / STRIPS as f32;
            let ink = color.opacity(strength((x(i) + x(i + 1)) / 2.));
            within([x(i), t, x(i + 1), bottom], s, window, |w| {
                w.paint_quad(line(s.k, ink, 0.))
            });
        }
    }
    let Some(head) = (c.light.filter(|_| c.look.moves())).and_then(border_light) else {
        return;
    };
    let ink = mix(p.tx, color, 0.7);
    for side in &sides {
        let whole = length(side);
        let mut run = |a: f32, b: f32, what: &PaintQuad| {
            for cut in cuts(side, a.max(0.) * whole, b.min(1.) * whole) {
                within(cut, s, window, |w| w.paint_quad(what.clone()));
            }
        };
        const BANDS: usize = 15;
        for i in 0..BANDS {
            let d = |i: usize| TAIL * i as f32 / BANDS as f32;
            let behind = (d(i) + d(i + 1)) / 2.;
            if behind < GLOW {
                let ink = color.opacity(0.22 * (1. - behind / GLOW) * there);
                let glow = line(5. * s.k, ink, 2. * s.k);
                run(head - d(i + 1), head - d(i), &glow);
            }
            let k = tail(behind) * there;
            run(
                head - d(i + 1),
                head - d(i),
                &line(1.5 * s.k, ink.opacity(k), 0.),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_places::row_state;
    use core::prelude::v1::test;

    fn color(c: beekumi_themes::Rgba) -> Hsla {
        crate::theme::hsla(c)
    }

    fn pal_of(c: &beekumi_themes::UiColors) -> Pal {
        let none = transparent_black();
        Pal {
            tx: color(c.text),
            mu: color(c.muted),
            fa: color(c.muted).opacity(0.72),
            line: none,
            line2: none,
            sel: none,
            hover: none,
            raise: none,
            ok: color(c.ok),
            working: color(c.working),
            warn: color(c.warn),
            err: color(c.err),
            acc: none,
            acct: none,
            panel: none,
            side: color(c.sidebar),
            bg: none,
            btn: crate::page::Inks {
                tx: none,
                mu: none,
                solid: none,
                solid_hover: none,
                on_solid: none,
                danger: none,
                dens: 1.,
            },
        }
    }

    fn ratio(a: Hsla, b: Hsla) -> f64 {
        crate::theme::contrast(a, b)
    }

    const LOOKS: [Look; 5] = [
        Look::Rest,
        Look::Working,
        Look::Background,
        Look::NeedsYou,
        Look::Failed,
    ];

    #[test]
    fn each_state_has_its_look_and_only_working_moves() {
        let look = |status, code| Look::of(status, row_state(status, code).as_ref());
        for (status, code, want) in [
            (Some("running"), None, Look::Working),
            (Some("starting"), None, Look::Working),
            (Some("background"), None, Look::Background),
            (Some("approval"), None, Look::NeedsYou),
            (Some("login"), None, Look::NeedsYou),
            (Some("exited"), Some(1), Look::Failed),
            (Some("exited"), Some(0), Look::Rest),
            (Some("done"), None, Look::Rest),
            (Some("idle"), None, Look::Rest),
            (None, None, Look::Rest),
        ] {
            assert_eq!(look(status, code), want, "{status:?}");
            assert_eq!(want.moves(), want == Look::Working);
        }
    }

    #[test]
    fn the_text_of_every_card_reads_on_every_theme() {
        let community = beekumi_themes::parse_theme_file(&serde_json::json!({
            "name": "x", "mode": "light",
            "colors": { "bg": "#fdf6e3", "text": "#586e75", "accent": "#268bd2" }
        }))
        .unwrap();
        let mut all: Vec<(String, beekumi_themes::UiColors)> = beekumi_themes::built_in_themes()
            .iter()
            .map(|t| {
                let c = beekumi_themes::UiColors::from_vars(&beekumi_themes::theme_vars(t));
                (t.id.clone(), c)
            })
            .collect();
        all.push((
            "community".into(),
            beekumi_themes::UiColors::from_vars(&beekumi_themes::theme_vars(&community)),
        ));
        for (id, c) in &all {
            let p = pal_of(c);
            for look in LOOKS {
                for (open, lit) in [(false, false), (false, true), (true, false)] {
                    let ink = inks(look, open, lit, false, &p);
                    let (left, right) = match look {
                        Look::Rest => (p.side, p.side),
                        _ => {
                            let c = look.color(&p).unwrap();
                            let (a, b) = fade(open);
                            // The word starts past the middle.
                            (mix(p.side, c, a), mix(p.side, c, (a + b) / 2.))
                        }
                    };
                    let label = match look {
                        Look::NeedsYou | Look::Failed => {
                            mix(right, look.color(&p).unwrap(), super::super::cards::LABEL)
                        }
                        _ => right,
                    };
                    let at = format!("{id} {look:?} open {open} lit {lit}");
                    assert!(ratio(ink.line2, left) >= 4.49, "line 2, {at}");
                    assert!(ratio(ink.title, left) >= 4.49, "title, {at}");
                    assert!(ratio(ink.state, label) >= 4.49, "state, {at}");
                }
            }
        }
    }

    #[test]
    fn a_wire_shows_its_state_open_and_hover() {
        let c = beekumi_themes::UiColors::from_vars(&beekumi_themes::theme_vars(
            &beekumi_themes::built_in_themes()[0],
        ));
        let p = pal_of(&c);
        let wire = |look, lit, open| {
            let w = Wire {
                look,
                lit,
                open,
                plug: true,
                ..Wire::plain("x".into(), CARD_Y)
            };
            wire_inks(&w, &p)
        };
        let (quiet, bright) = greys(&p);
        assert_eq!(wire(Look::Rest, false, false).0.a, 0., "only the grey one");
        assert_eq!(wire(Look::Rest, false, false).1, quiet);
        assert_eq!(wire(Look::Rest, true, false), (bright, bright, p.side));
        assert_eq!(wire(Look::Rest, false, true), (bright, bright, bright));
        // A state keeps its colour under the pointer and when open, and fills the plug.
        for (look, c) in [
            (Look::Working, p.working),
            (Look::Background, p.working),
            (Look::NeedsYou, p.warn),
            (Look::Failed, p.err),
        ] {
            for (lit, open) in [(false, false), (true, false), (false, true)] {
                let (_, ring, middle) = wire(look, lit, open);
                assert_eq!((ring, middle), (c, c), "{look:?}");
            }
        }
    }

    #[test]
    fn the_trunk_shows_what_asks_for_the_most_of_the_chats_below() {
        let wire = |look, open, lit| Wire {
            look,
            open,
            lit,
            ..Wire::plain("x".into(), CARD_Y)
        };
        let wires = [
            wire(Look::Working, false, false),
            wire(Look::NeedsYou, false, false),
            wire(Look::Rest, true, false),
            wire(Look::Rest, false, true),
            wire(Look::Rest, false, false),
        ];
        let on = |i| trunk_of(&wires, i);
        assert_eq!(
            [on(0), on(1), on(2), on(3), on(4)],
            [Some(1), Some(1), Some(2), Some(3), None]
        );
    }

    #[test]
    fn the_light_goes_down_the_cable_then_round_the_card() {
        assert_eq!(cable_light(0.), Some((0., 0., 0.)));
        let (a, b, k) = cable_light(0.2).unwrap();
        assert!(a > 0.3 && b < 0.6 && (b - a - 0.16).abs() < 1e-4 && k == 1.);
        assert!(cable_light(0.41).unwrap().2 < 0.2);
        assert_eq!(cable_light(0.5), None);
        // It reaches the plug as it enters the border, and is gone before the loop ends.
        assert!(cable_light(0.38).unwrap().1 >= 1.);
        assert_eq!(border_light(0.37), None);
        assert!(border_light(0.39).unwrap() < 0.05);
        assert!(border_light(0.89).unwrap() - TAIL > 0.99);
        assert_eq!(border_light(0.95), None);
        assert!(tail(0.01) > 0.75 && tail(0.29) < 0.1 && tail(0.31) == 0.);
        assert_eq!(plug_pulse(0.1), (1., WIRE));
        assert_eq!(plug_pulse(0.9), (1., WIRE));
        let (k, w) = plug_pulse(0.42);
        assert!((k - 0.35).abs() < 1e-4 && (w - 6.).abs() < 1e-4);
    }

    #[test]
    fn a_border_is_cut_into_boxes_that_meet_and_never_overlap() {
        let card = [10., 100., 280., 154.];
        for up in [true, false] {
            let side = half(card, 117., 10., up, 3.);
            let whole = length(&side);
            // Up the left edge, over the top, down to the middle.
            let straight = if up { 7. } else { 27. } + 250. + 17.;
            assert!((whole - straight - 10. * TAU / 2.).abs() < 0.01);
            let mut boxes = vec![];
            for i in 0..40 {
                let at = |i: i32| whole * i as f32 / 40.;
                boxes.extend(cuts(&side, at(i), at(i + 1)));
            }
            let area = |b: &[f32; 4]| (b[2] - b[0]).max(0.) * (b[3] - b[1]).max(0.);
            for (i, a) in boxes.iter().enumerate() {
                assert!(area(a) > 0.);
                for b in &boxes[i + 1..] {
                    let both = [
                        a[0].max(b[0]),
                        a[1].max(b[1]),
                        a[2].min(b[2]),
                        a[3].min(b[3]),
                    ];
                    assert!(area(&both) < 0.05, "{a:?} {b:?}");
                }
            }
            // Points on the border are in exactly the box of their place along it.
            let dir = if up { 1. } else { -1. };
            let edge = if up { 100. } else { 154. };
            let mid = std::f32::consts::FRAC_PI_4;
            for th in [0.1f32, 0.5, mid + 0.05, 1.4] {
                let (x, y) = (20. - 10. * th.cos(), edge + dir * (10. - 10. * th.sin()));
                let along = if up { 7. } else { 27. } + 10. * th;
                let hit = cuts(&side, along - 0.5, along + 0.5).iter().any(|b| {
                    x >= b[0] - 0.01 && x <= b[2] + 0.01 && y >= b[1] - 0.01 && y <= b[3] + 0.01
                });
                assert!(hit, "{up} {th}");
            }
        }
    }
}
