//! A picture's buttons, at its top right while it is pointed at (#309): Copy source, Save as PNG
//! or SVG, Show source and Open large. What a press did is said in their place for a moment.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beekumi_diagrams::{Kind, Look, Refusal, Want, ROOM};
use beekumi_i18n::t;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::a11y::A11y as _;
use crate::pictures;
use crate::tokens::cpx;

/// How long what a press did is said.
const SAID_FOR: Duration = Duration::from_millis(2_500);
/// The pixels a saved PNG has for a CSS px.
const PNG_SCALE: f32 = 3.;

/// The picture the buttons are of.
#[derive(Clone)]
pub(super) struct Of {
    pub kind: Kind,
    pub code: Arc<str>,
    pub look: Arc<Look>,
}

/// The last press: of which source, what to say, and when.
type Said = (Kind, Arc<str>, String, Instant);

static SAID: Mutex<Option<Said>> = Mutex::new(None);

fn say(of: &Of, what: String, cx: &mut App) {
    if let Ok(mut said) = SAID.lock() {
        *said = Some((of.kind, of.code.clone(), what, Instant::now()));
    }
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SAID_FOR).await;
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

fn said(of: &Of) -> Option<String> {
    let said = SAID.lock().ok()?.clone()?;
    let (kind, code, what, at) = said;
    (kind == of.kind && code == of.code && at.elapsed() < SAID_FOR).then_some(what)
}

pub(super) fn bar(group: &SharedString, of: &Of, cx: &App) -> AnyElement {
    let said = said(of);
    let shown = said.is_some();
    let (copy, source, large) = (of.clone(), of.clone(), of.clone());
    frame(cx)
        .absolute()
        .top(cpx(4.))
        .right(cpx(4.))
        .when(!shown, |d| {
            d.opacity(0.).group_hover(group.clone(), |d| d.opacity(1.))
        })
        .children(said.map(|what| note(what, cx)))
        .child(
            button("pic-copy", t!("Copy source"), cx)
                .child(icon("Copy", cx))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.code.to_string()));
                    say(&copy, t!("Copied").to_string(), cx);
                }),
        )
        .children(save_buttons(of, cx))
        .child(
            button("pic-source", t!("Show source"), cx)
                .child(icon("Eye", cx))
                .on_click(move |_, window, _| {
                    super::pictures::show_source(source.kind, &source.code);
                    window.refresh();
                }),
        )
        .child(
            button("pic-large", t!("Open large"), cx)
                .child(icon("Maximize", cx))
                .on_click(move |_, window, cx| {
                    super::picture_large::open(large.clone(), window, cx);
                }),
        )
        .into_any_element()
}

/// The strip the buttons are on.
pub(super) fn frame(cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .p(cpx(2.))
        .rounded(crate::tokens::r2())
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .text_size(cpx(crate::tokens::TEXT_META))
        .text_color(theme.muted_foreground)
}

pub(super) fn note(what: String, cx: &App) -> AnyElement {
    div()
        .id("pic-said")
        .role(Role::Status)
        .aria_label(what.clone())
        .max_w(cpx(240.))
        .px(cpx(6.))
        .truncate()
        .text_color(cx.theme().foreground)
        .child(what)
        .into_any_element()
}

/// What was last said of this picture, if it was just now.
pub(super) fn note_of(of: &Of, cx: &App) -> Option<AnyElement> {
    said(of).map(|what| note(what, cx))
}

pub(super) fn save_buttons(of: &Of, cx: &App) -> [Stateful<Div>; 2] {
    let (png, svg) = (of.clone(), of.clone());
    [
        button("pic-png", t!("Save as PNG"), cx)
            .child("PNG")
            .on_click(move |_, _, cx| save(&png, "png", Want::Png(PNG_SCALE), cx)),
        button("pic-svg", t!("Save as SVG"), cx)
            .child("SVG")
            .on_click(move |_, _, cx| save(&svg, "svg", Want::Svg, cx)),
    ]
}

pub(super) fn icon(name: &str, cx: &App) -> AnyElement {
    super::ic::ic(name, 14., cx.theme().muted_foreground)
}

pub(super) fn button(id: &'static str, label: &'static str, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .a11y_button(label)
        .flex_none()
        .min_w(cpx(24.))
        .h(cpx(24.))
        .px(cpx(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::tokens::r1())
        .cursor_pointer()
        .child(crate::motion::glow(
            None,
            cx.theme().secondary,
            crate::tokens::r1(),
        ))
        .tooltip(move |window, cx| crate::tooltip::tip(label).build(window, cx))
}

/// The file's name before its ending, in plain words whatever language the app is in.
fn file_stem(kind: Kind) -> &'static str {
    match kind {
        Kind::Flowchart => "flowchart",
        Kind::Sequence => "sequence-diagram",
        Kind::State => "state-diagram",
        Kind::Class => "class-diagram",
        Kind::Er => "entity-diagram",
        Kind::Mindmap => "mind-map",
        Kind::Timeline => "timeline",
        Kind::Gantt => "gantt",
        Kind::Chart => "chart",
        Kind::Pie => "pie-chart",
        Kind::Pyramid => "pyramid",
        Kind::Tree => "folder-tree",
    }
}

/// Asks where, then draws the picture into that file, as wide as the chat shows it at most.
fn save(of: &Of, ending: &'static str, want: Want, cx: &mut App) {
    let Some(painter) = pictures::painter(cx) else {
        return;
    };
    let name = format!("{}.{ending}", file_stem(of.kind));
    let pick = cx.prompt_for_new_path(&beekumi_core::paths::home_dir(), Some(&name));
    let of = of.clone();
    cx.spawn(async move |cx| {
        // Cancelled (or no dialog): nothing to do, nothing to say.
        let Ok(Ok(Some(path))) = pick.await else {
            return;
        };
        let source = (of.kind, of.code.to_string(), ROOM.1 as u32);
        let drawn = pictures::draw_once(&painter, source, &of.look, want).await;
        let written = match drawn {
            Ok(drawn) => {
                let write = async move { write(path, &drawn.bytes) };
                cx.background_executor().spawn(write).await
            }
            Err(why) => Err(why_not(why).to_string()),
        };
        let what = match written {
            Ok(()) => t!("Saved").to_string(),
            Err(e) => t!("Could not save the picture: {e}", e = e),
        };
        cx.update(|cx| say(&of, what, cx));
    })
    .detach();
}

fn write(path: PathBuf, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

fn why_not(why: Refusal) -> &'static str {
    match why {
        Refusal::TooBig => t!("Too big to draw as a picture"),
        _ => t!("Couldn't be drawn as a picture"),
    }
}
