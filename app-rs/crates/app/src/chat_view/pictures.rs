//! Diagrams drawn in answers, plans and side chats (#309): which code blocks become a picture,
//! the picture itself with its buttons, and the calm place it takes while it is still being
//! written. One that can't be drawn is a code block again, with a line saying so. The Markdown
//! itself never changes: Copy, Reply and Read aloud have it as written.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash as _, Hasher as _};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use beekumi_diagrams::{kind_of, Kind, Look, Refusal, Spot};
use beekumi_i18n::t;
use gpui_kit::component::text::{markdown_ast::Node, MarkdownExtensions, MarkdownNode};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::a11y::A11y as _;
use crate::pictures::{self, Key};
use crate::tokens::cpx;

/// The height of the place a picture takes until it is there, in CSS px.
const PLACE_H: f32 = 160.;
/// How long a picture takes to fade in, and its place to get its height.
const FADE_MS: u64 = 220;
/// The most lines of values under the pointer.
const TIP_ROWS: usize = 12;
/// Sources remembered as shown in code.
const AS_CODE_MAX: usize = 2_000;

/// Why a source that could be a picture is shown as code.
#[derive(Clone, Copy, Debug, PartialEq)]
enum AsCode {
    /// Show source was pressed.
    Asked,
    Refused(Refusal),
}

/// By source, and the order they came in.
type CodeSources = (HashMap<u64, AsCode>, VecDeque<u64>);

/// The sources shown as code. The Markdown is parsed off the window's thread, so not a global.
static AS_CODE: Mutex<Option<CodeSources>> = Mutex::new(None);
/// Goes up when that changes: every text view reads its Markdown again.
static CHANGES: AtomicU64 = AtomicU64::new(0);

fn id_of(kind: Kind, code: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (kind, code).hash(&mut h);
    h.finish()
}

fn as_code(id: u64) -> Option<AsCode> {
    AS_CODE.lock().ok()?.as_ref()?.0.get(&id).copied()
}

fn set_as_code(id: u64, why: Option<AsCode>) {
    if let Ok(mut kept) = AS_CODE.lock() {
        let (known, order) = kept.get_or_insert_default();
        match why {
            Some(why) => {
                if known.insert(id, why).is_none() {
                    order.push_back(id);
                }
                if order.len() > AS_CODE_MAX {
                    order.pop_front().map(|old| known.remove(&old));
                }
            }
            None => {
                known.remove(&id);
                order.retain(|k| *k != id);
            }
        }
    }
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

fn refused(key: &Key, why: Refusal) {
    set_as_code(id_of(key.kind, &key.code), Some(AsCode::Refused(why)));
}

/// A code block that is, or is about to be, a picture.
struct Block {
    /// None: its first line isn't written yet.
    kind: Option<Kind>,
    code: Arc<str>,
    /// Its last line is there. Until then it isn't drawn: half a diagram is another one.
    whole: bool,
}

/// What a code block is while its answer is `streaming`; None is code as ever.
fn block_of(lang: &str, code: &str, source: &str, streaming: bool) -> Option<Block> {
    let whole = !streaming || closed(source);
    // A tree still being written is as good to read as code; it changes once, at its end.
    let kind = kind_of(lang, code).filter(|k| whole || *k != Kind::Tree);
    let begun = !whole && lang == "mermaid" && !code.trim_end_matches(' ').contains('\n');
    if kind.is_none() && !begun {
        return None;
    }
    if kind.is_some_and(|k| as_code(id_of(k, code)).is_some()) {
        return None;
    }
    Some(Block {
        kind,
        code: code.into(),
        whole,
    })
}

/// Whether a fenced block's source has its closing fence.
fn closed(source: &str) -> bool {
    let mut lines = source.trim_end().lines();
    let (first, last) = (lines.next(), lines.next_back());
    let bare = |l: &str| {
        l.trim_start_matches([' ', '\t', '>'])
            .trim_end()
            .to_string()
    };
    let Some((first, last)) = first.zip(last) else {
        return false;
    };
    let (first, last) = (bare(first), bare(last));
    let Some(mark) = last.chars().next().filter(|c| matches!(c, '`' | '~')) else {
        return false;
    };
    let opened = first.chars().skip_while(|c| !matches!(c, '`' | '~'));
    let opened = opened.take_while(|c| *c == mark).count();
    last.chars().all(|c| c == mark) && opened >= 3 && last.len() >= opened
}

/// What a kind of picture is called.
pub(super) fn name_of(kind: Option<Kind>) -> &'static str {
    match kind {
        Some(Kind::Flowchart) => t!("Flowchart"),
        Some(Kind::Sequence) => t!("Sequence diagram"),
        Some(Kind::State) => t!("State diagram"),
        Some(Kind::Class) => t!("Class diagram"),
        Some(Kind::Er) => t!("Entity diagram"),
        Some(Kind::Mindmap) => t!("Mind map"),
        Some(Kind::Timeline) => t!("Timeline"),
        Some(Kind::Gantt) => t!("Gantt chart"),
        Some(Kind::Chart) => t!("Chart"),
        Some(Kind::Pie) => t!("Pie chart"),
        Some(Kind::Pyramid) => t!("Pyramid"),
        Some(Kind::Tree) => t!("Folder tree"),
        None => t!("Diagram"),
    }
}

/// What the chat's text views know of Markdown: the notes, and the pictures unless Settings →
/// Diagrams in answers is off. `streaming`: the answer is still being written.
pub(super) fn known(streaming: bool, cx: &App) -> MarkdownExtensions {
    let known = super::md_look::notes(Default::default());
    if !super::prefs::get().diagrams || !pictures::ready(cx) {
        return known;
    }
    let revision = CHANGES.load(Ordering::Relaxed) * 2 + 1 + u64::from(streaming);
    known
        .parser_revision(revision)
        .block_parser(move |node, cx| {
            let Node::Code(code) = node else { return None };
            let source = cx.node_source(node)?;
            let lang = code.lang.as_deref().unwrap_or("");
            let block = block_of(lang, &code.value, source, streaming)?;
            Some(
                MarkdownNode::new("picture", block)
                    .text(code.value.clone())
                    .markdown(source.to_string()),
            )
        })
        .block_renderer("picture", draw)
}

fn draw(node: &MarkdownNode, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(block) = node.data::<Block>() else {
        return div().into_any_element();
    };
    let name = SharedString::from(name_of(block.kind));
    let Some(kind) = block.kind.filter(|_| block.whole) else {
        return place(name, None, cx);
    };
    // The same picture may be in an answer twice.
    let at = node.source_range().map_or(0, |r| r.start);
    let frame = Frame {
        kind,
        code: block.code.clone(),
        look: Arc::new(pictures::look(super::prefs::chat_size(cx), cx)),
        come: 1.,
        place: (window.current_view().as_u64(), at),
    };
    let Some(since) = pictures::since(kind, &block.code, cx) else {
        return place(name, Some(frame), cx);
    };
    let id = SharedString::from(format!("pic-{at}"));
    let come = crate::motion::ms(FADE_MS).map_or(1., |ms| {
        (since.elapsed().as_secs_f32() / ms.as_secs_f32()).min(1.)
    });
    let come = crate::motion::ease_out()(come);
    let label = said(&name, &frame.key(0), cx);
    let bar = bar(&id, kind, &block.code, cx);
    div()
        .group(id.clone())
        .relative()
        .w_full()
        .child(
            div()
                .id(id)
                .role(Role::Image)
                .aria_label(label)
                .w_full()
                .flex()
                .flex_col()
                .items_start()
                // Wider than the chat, it scrolls sideways; the wheel goes on with the chat.
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .opacity(come)
                .child(Frame { come, ..frame }),
        )
        .child(bar)
        .into_any_element()
}

/// What a screen reader says of a picture: its kind, its words, and a chart's exact values.
fn said(name: &str, key: &Key, cx: &App) -> String {
    let Some(shape) = pictures::shape(key, cx) else {
        return name.to_string();
    };
    let mut said = format!("{name}. {}", shape.words);
    for spot in shape.spots.iter() {
        if said.len() > 1_000 {
            break;
        }
        let rows: Vec<String> = spot
            .rows
            .iter()
            .map(|r| format!("{} {}", r.name, r.value))
            .collect();
        said += &format!(". {}: {}", spot.title, rows.join(", "));
    }
    said
}

/// The quiet place of a picture still written or drawn.
fn place(name: SharedString, frame: Option<Frame>, cx: &App) -> AnyElement {
    div()
        .id("pic-place")
        .role(Role::Image)
        .aria_label(name.clone())
        .relative()
        .w_full()
        .h(cpx(PLACE_H))
        .rounded(crate::tokens::r3())
        .bg(cx.theme().foreground.opacity(crate::tokens::FILL / 2.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(cpx(crate::tokens::TEXT_META))
        .text_color(crate::theme::faint(cx))
        .child(name)
        .children(frame.map(|f| div().absolute().inset_0().child(f)))
        .into_any_element()
}

/// A picture's buttons, at its top right while it is pointed at.
fn bar(group: &SharedString, kind: Kind, code: &Arc<str>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (code, id) = (code.clone(), id_of(kind, code));
    div()
        .absolute()
        .top(cpx(4.))
        .right(cpx(4.))
        .flex()
        .items_center()
        .p(cpx(2.))
        .rounded(crate::tokens::r2())
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .opacity(0.)
        .group_hover(group.clone(), |d| d.opacity(1.))
        .child(
            button("pic-copy", "Copy", t!("Copy source"), cx).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
            }),
        )
        .child(
            button("pic-source", "Eye", t!("Show source"), cx).on_click(move |_, window, _| {
                set_as_code(id, Some(AsCode::Asked));
                window.refresh();
            }),
        )
        .into_any_element()
}

fn button(id: &'static str, icon: &str, label: &'static str, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    div()
        .id(id)
        .a11y_button(label)
        .flex_none()
        .size(cpx(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::tokens::r1())
        .cursor_pointer()
        .child(crate::motion::glow(
            None,
            theme.secondary,
            crate::tokens::r1(),
        ))
        .tooltip(move |window, cx| crate::tooltip::tip(label).build(window, cx))
        .child(super::ic::ic(icon, 14., theme.muted_foreground))
}

/// In the head of a code block that could be a picture: why it isn't one, or the way back.
pub(super) fn head_note(code: &str, lang: &str, cx: &App) -> Option<AnyElement> {
    let id = id_of(kind_of(lang, code)?, code);
    let faint = crate::theme::faint(cx);
    let said = match as_code(id)? {
        AsCode::Asked => {
            let button = div()
                .id("pic-back")
                .a11y_button(t!("Show picture"))
                .cursor_pointer()
                .px(cpx(6.))
                .rounded(crate::tokens::r1())
                .child(crate::motion::glow(
                    None,
                    cx.theme().secondary,
                    crate::tokens::r1(),
                ))
                .child(t!("Show picture"))
                .on_click(move |_, window, _| {
                    set_as_code(id, None);
                    window.refresh();
                });
            return Some(button.into_any_element());
        }
        AsCode::Refused(Refusal::TooBig) => t!("Too big to draw as a picture"),
        AsCode::Refused(_) => t!("Couldn't be drawn as a picture"),
    };
    let note = div().min_w_0().truncate().text_color(faint).child(said);
    Some(note.into_any_element())
}

thread_local! {
    /// The spot the pointer is on: of which picture (its view and place), and which one.
    static OVER: Cell<Option<((u64, usize), usize)>> = const { Cell::new(None) };
}

/// The picture's pixels: as wide as the room allows, asked for in the size they are shown.
struct Frame {
    kind: Kind,
    code: Arc<str>,
    look: Arc<Look>,
    /// How far it has come in, 0 to 1.
    come: f32,
    place: (u64, usize),
}

/// What is painted: the pixels and where, and the spot pointed at with what it says.
struct Painted {
    image: Arc<RenderImage>,
    at: Bounds<Pixels>,
    hitbox: Hitbox,
    /// Window px for a px of the picture's own.
    scale: f32,
    spots: Arc<[Spot]>,
    lit: Option<Bounds<Pixels>>,
    tip: Option<AnyElement>,
}

impl Frame {
    fn key(&self, room: u32) -> Key {
        Key {
            kind: self.kind,
            code: self.code.clone(),
            room,
        }
    }
}

impl IntoElement for Frame {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Frame {
    /// The width there is, in CSS px, once it was asked for.
    type RequestLayoutState = Rc<Cell<Option<f32>>>;
    type PrepaintState = Option<Painted>;

    fn id(&self) -> Option<ElementId> {
        None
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let given = Rc::new(Cell::new(None));
        let mut style = Style {
            flex_shrink: 0.,
            ..Default::default()
        };
        if pictures::since(self.kind, &self.code, cx).is_none() {
            style.size = size(relative(1.).into(), relative(1.).into());
            return (window.request_layout(style, [], cx), given);
        }
        let (key, text, come, room_given) =
            (self.key(0), self.look.text_px(), self.come, given.clone());
        let id = window.request_measured_layout(style, move |known, available, _, cx| {
            let zoom = crate::tokens::zoom();
            let room = match known
                .width
                .map_or(available.width, AvailableSpace::Definite)
            {
                AvailableSpace::Definite(w) => Some(f32::from(w) / zoom),
                _ => None,
            };
            let of = Key {
                room: pictures::room_of(key.kind, room.unwrap_or(f32::MAX)),
                ..key.clone()
            };
            let Some(shape) = pictures::shape(&of, cx) else {
                return size(px(0.), px(0.));
            };
            if room.is_some() {
                room_given.set(room);
            }
            let scale = pictures::shown_scale(&shape, room.unwrap_or(shape.width), text);
            let height = PLACE_H + (shape.height * scale - PLACE_H) * come;
            size(cpx(shape.width * scale), cpx(height))
        });
        (id, given)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        given: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Beyond the edge of the screen it isn't drawn.
        let seen = window.content_mask().bounds.intersect(&bounds);
        if seen.is_empty() {
            return None;
        }
        if self.come < 1. {
            window.request_animation_frame();
        }
        let screen = window.scale_factor();
        let zoom = crate::tokens::zoom();
        let room = given.get().unwrap_or(f32::from(bounds.size.width) / zoom);
        let key = self.key(pictures::room_of(self.kind, room));
        let shape = pictures::shape(&key, cx);
        // Window px for a px of its own.
        let scale = shape
            .as_ref()
            .map_or(zoom, |s| f32::from(bounds.size.width) / s.width);
        let image = pictures::pixels(&key, &self.look, scale * screen, refused, cx)?;
        let shape = shape?;
        // On whole pixels of the screen, so none is mixed with its neighbour.
        let snap = |v: Pixels| px((f32::from(v) * screen).round() / screen);
        let origin = point(snap(bounds.origin.x), snap(bounds.origin.y));
        let whole = size(bounds.size.width, px(shape.height * scale));
        let drawn = image.size(0).map(|d| px(d.0 as f32 / screen));
        let close = |a: Pixels, b: Pixels| f32::from(a - b).abs() * screen < 2.;
        let exact = close(drawn.width, whole.width) && close(drawn.height, whole.height);
        let at = Bounds {
            origin,
            size: if exact { drawn } else { whole },
        };
        let over = OVER.get().filter(|(place, _)| *place == self.place);
        let spot = over.and_then(|(_, i)| shape.spots.get(i));
        let lit = spot.and_then(|s| match s.at {
            beekumi_diagrams::Area::Box([x, y, w, h]) => Some(Bounds {
                origin: origin + point(px(x * scale), px(y * scale)),
                size: size(px(w * scale), px(h * scale)),
            }),
            _ => None,
        });
        let tip = spot.map(|s| {
            let [x, y] = s.at.top();
            let mut tip = tip(s, origin + point(px(x * scale), px(y * scale)), cx);
            tip.prepaint_as_root(origin, AvailableSpace::min_size(), window, cx);
            tip
        });
        Some(Painted {
            image,
            at,
            hitbox: window.insert_hitbox(seen, HitboxBehavior::Normal),
            scale,
            spots: shape.spots,
            lit,
            tip,
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        painted: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(painted) = painted.take() else {
            return;
        };
        // While its place grows, the rest of it waits.
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(lit) = painted.lit {
                let wash = cx.theme().foreground.opacity(crate::tokens::FILL);
                let round = Corners::all(cpx(crate::tokens::R1));
                window.paint_quad(fill(lit, wash).corner_radii(round));
            }
            let (at, image) = (painted.at, painted.image);
            let _ = window.paint_image(at, at, Corners::default(), image, 0, false);
        });
        if let Some(mut tip) = painted.tip {
            tip.paint(window, cx);
        }
        if painted.spots.is_empty() {
            return;
        }
        let (place, view) = (self.place, window.current_view());
        let (at, scale, spots, hitbox) = (painted.at, painted.scale, painted.spots, painted.hitbox);
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let to = (e.position - at.origin).map(|v| f32::from(v) / scale);
            let on = spots.iter().position(|s| s.at.has(to.x, to.y));
            let on = on.filter(|_| hitbox.is_hovered(window)).map(|i| (place, i));
            let was = OVER.get();
            if on != was && (on.is_some() || was.is_some_and(|(p, _)| p == place)) {
                OVER.set(on);
                cx.notify(view);
            }
        });
        window.on_mouse_event(move |_: &MouseExitEvent, _, _, cx| {
            if OVER.get().is_some_and(|(p, _)| p == place) {
                OVER.set(None);
                cx.notify(view);
            }
        });
    }
}

/// A spot's exact values, over what they are of: the number first, then whose it is.
fn tip(spot: &Spot, over: Point<Pixels>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let more = spot.rows.len().saturating_sub(TIP_ROWS);
    let rows = spot.rows.iter().take(TIP_ROWS).map(|row| {
        div()
            .flex()
            .items_center()
            .gap(cpx(7.))
            .children(row.colour.map(|c| {
                let key = div().flex_none().w(cpx(10.)).h(cpx(3.));
                key.rounded(cpx(2.)).bg(rgb(c.0))
            }))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(row.value.clone()),
            )
            .child(div().truncate().text_color(muted).child(row.name.clone()))
    });
    let card = div()
        .max_w(cpx(280.))
        .mb(cpx(6.))
        .px(cpx(10.))
        .py(cpx(7.))
        .flex()
        .flex_col()
        .gap(cpx(3.))
        .rounded(crate::tokens::r2())
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .text_size(cpx(crate::tokens::TEXT_META))
        .child(div().truncate().text_color(muted).child(spot.title.clone()))
        .children(rows)
        .when(more > 0, |d| {
            d.child(div().text_color(muted).child(format!("+{more}")))
        });
    deferred(
        anchored()
            .anchor(Anchor::BottomCenter)
            .position(over)
            .snap_to_window_with_margin(px(8.))
            .child(card),
    )
    .with_priority(1)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const FLOW: &str = "flowchart TD\nA-->B";

    #[test]
    fn a_fence_is_closed_by_its_own_kind_only() {
        for closed_one in [
            "```mermaid\nx\n```",
            "```mermaid\nx\n````  \n",
            "~~~mermaid\nx\n~~~",
            "```mermaid\n  > x\n  > ```",
            "> ```mermaid\n> x\n> ```",
        ] {
            assert!(closed(closed_one), "{closed_one}");
        }
        for open in [
            "```mermaid",
            "```mermaid\nx",
            "````mermaid\nx\n```",
            "```mermaid\nx\n~~~",
            "```mermaid\nx\n``",
            "```",
        ] {
            assert!(!closed(open), "{open}");
        }
    }

    #[test]
    fn half_a_diagram_waits_and_a_whole_one_is_drawn() {
        let half = format!("```mermaid\n{FLOW}");
        let whole = format!("{half}\n```");
        let of = |code: &str, source: &str, streaming| block_of("mermaid", code, source, streaming);
        assert!(!of(FLOW, &half, true).unwrap().whole);
        assert!(of(FLOW, &whole, true).unwrap().whole);
        // The answer ended without the last fence.
        assert!(of(FLOW, &half, false).unwrap().whole);
        // Nothing of it written yet: its place is there from the start.
        let begun = of("", "```mermaid", true).unwrap();
        assert!(begun.kind.is_none() && !begun.whole);
        assert!(of("flowch", "```mermaid\nflowch", true).is_some());
        // Half a tree reads as it is written.
        let tree = "src/\n├── a.rs\n└── b.rs";
        assert!(block_of("", tree, &format!("```\n{tree}"), true).is_none());
        assert!(block_of("", tree, &format!("```\n{tree}\n```"), true).is_some());
        // Not one that is drawn, and ordinary code.
        assert!(of("gitGraph\n commit", "```mermaid\ngitGraph\n commit", true).is_none());
        assert!(block_of("rust", FLOW, &whole, false).is_none());
    }

    #[test]
    fn one_that_was_refused_or_opened_is_code_until_asked_back() {
        let code = "flowchart TD\nOnly-->Here";
        let id = id_of(Kind::Flowchart, code);
        let is_code = || block_of("mermaid", code, "", false).is_none();
        assert!(!is_code());
        for why in [AsCode::Asked, AsCode::Refused(Refusal::Wrong)] {
            let before = CHANGES.load(Ordering::Relaxed);
            set_as_code(id, Some(why));
            assert!(is_code());
            assert_ne!(CHANGES.load(Ordering::Relaxed), before);
        }
        set_as_code(id, None);
        assert!(!is_code());
    }
}
