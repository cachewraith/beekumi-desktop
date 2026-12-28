//! The message box of the chat and the side chat, which shows Markdown as it is typed (#305):
//! bold is bold, code is on its tint, the signs step back. What each piece is comes from
//! `beekumi_chat::sent::typing`; the text stays as typed.
//!
//! The kit's text area can't style its text, its code editor can: this is that editor without
//! what makes it one (line numbers, folds, closed brackets, search), as tall as its lines.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;

use beekumi_chat::sent::typing::{looks, new_line, Look, NewLine};
use beekumi_i18n::t;
use gpui_kit::component::input::{
    Copy, Cut, Editor, EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
    Paste, Rope, SelectAll,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

/// A line's height, times the text's size, and the box's padding over and under them (the
/// kit's, which doesn't zoom).
const LINE: f32 = 1.43;
const PAD: f32 = 8.;

/// The height of a line of the box, in whole px as the editor draws it.
pub(super) fn line(cx: &App) -> Pixels {
    line_of(super::prefs::chat_size(cx), crate::tokens::zoom())
}

fn line_of(size: f32, zoom: f32) -> Pixels {
    px((size * zoom * LINE).round())
}

/// The editor wraps every line as if nothing in it was bold and keeps 10px free at its end:
/// what so many wider letters take at most. A line with more bold in it keeps the usual
/// weight, or its end would be cut off.
const BOLD_MAX: usize = 28;

/// The editor, and the lines (first and last) its code blocks are on.
pub(super) struct MdBox {
    state: Entity<EditorState>,
    blocks: Blocks,
}

type Blocks = Rc<RefCell<Vec<(usize, usize)>>>;

impl std::ops::Deref for MdBox {
    type Target = Entity<EditorState>;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

#[derive(Clone, Copy)]
struct Palette {
    sign: Hsla,
    quote: Hsla,
    link: Hsla,
    code: Hsla,
}

thread_local! {
    /// The colours of the theme drawn now; the boxes read them as they paint.
    static PALETTE: Cell<Option<Palette>> = const { Cell::new(None) };
}

pub(super) fn new(
    placeholder: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> MdBox {
    let placeholder = placeholder.into();
    let blocks = Blocks::default();
    let seen = blocks.clone();
    let state = cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language("text")
            .placeholder(placeholder)
            .submit_on_enter(true)
            .line_number(false)
            .folding(false)
            .indent_guides(false)
            .auto_close(false)
            .smart_indent(false)
            .searchable(false)
            .scroll_beyond_last_line(Some(0));
        let typed = move |_: &str| {
            Some(Box::new(Typed {
                pieces: Vec::new(),
                blocks: seen.clone(),
            }) as Box<dyn InputHighlighter>)
        };
        state.set_highlighter_factory(Rc::new(typed), cx);
        state
    });
    MdBox { state, blocks }
}

/// The box, as tall as its text within `rows`.
pub(super) fn draw(text: &MdBox, rows: RangeInclusive<usize>, cx: &App) -> AnyElement {
    let (theme, state) = (cx.theme(), &text.state);
    PALETTE.set(Some(Palette {
        sign: crate::theme::faint(cx),
        quote: theme.muted_foreground,
        link: theme.info,
        code: theme.foreground.opacity(0.105),
    }));
    let lines = state.read(cx).display_map().wrap_row_count();
    let lines = lines.clamp(*rows.start(), *rows.end()) as f32;
    let line = line(cx);
    let height = line * lines + px(2. * PAD);
    let menu_of = state.clone();
    div()
        .relative()
        .h(height)
        // The editor is never under two lines.
        .overflow_hidden()
        .child(panels(text, cx))
        .child(
            Editor::new(state)
                .appearance(false)
                .h(height)
                .font_family(crate::fonts::ui())
                // `.cc textarea`: `--chat-size`.
                .text_size(crate::tokens::cpx(super::prefs::chat_size(cx)))
                .line_height(line)
                // Its text starts 2px further in than a text area's.
                .ml(px(-2.))
                // Without the editor's "Go to Definition" and "Show Code Actions".
                .context_menu(move |menu, _, cx| {
                    let none = menu_of.read(cx).selected_range().is_empty();
                    menu.menu_with_disabled(t!("Cut"), none, Box::new(Cut))
                        .menu_with_disabled(t!("Copy"), none, Box::new(Copy))
                        .menu(t!("Paste"), Box::new(Paste))
                        .separator()
                        .menu(t!("Select All"), Box::new(SelectAll))
                }),
        )
        .into_any_element()
}

/// The panels the code blocks are on, behind the text. Drawn once the editor has its place, so
/// they scroll with it.
fn panels(text: &MdBox, cx: &App) -> impl IntoElement {
    let (state, blocks) = (text.state.clone(), text.blocks.clone());
    let fill = crate::theme::chat_colors(cx).code_block;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let state = state.read(cx);
            let line = f32::from(self::line(cx));
            let top = bounds.top() + px(PAD) + state.scroll_offset().y;
            let row = |line| state.display_map().buffer_line_to_display_row_range(line);
            for (first, last) in blocks.borrow().iter() {
                let (Some(a), Some(b)) = (row(*first), row(*last)) else {
                    continue;
                };
                let (y, h) = (a.start as f32 * line, (b.end - a.start) as f32 * line);
                let at = point(bounds.left() + px(4.), top + px(y));
                let panel = Bounds::new(at, size(bounds.size.width - px(8.), px(h)));
                window.paint_quad(
                    gpui_kit::fill(panel, fill)
                        .corner_radii(crate::tokens::r2().to_pixels(window.rem_size())),
                );
            }
        },
    )
    .absolute()
    .inset_0()
}

/// A new line where the caret is in a list or quote: it goes on, or ends at an empty item.
/// False: it is neither, nothing was done.
pub(super) fn go_on(state: &Entity<EditorState>, window: &mut Window, cx: &mut App) -> bool {
    state.update(cx, |s, cx| {
        if !s.selected_range().is_empty() {
            return false;
        }
        match new_line(&s.value(), s.cursor()) {
            Some(NewLine::GoOn(text)) => s.insert(text, window, cx),
            Some(NewLine::End(line)) => {
                s.set_selected_range(line, cx);
                s.replace("", window, cx);
            }
            None => return false,
        }
        true
    })
}

/// A piece, and whether it may be drawn bold ([`BOLD_MAX`]).
type Piece = (Range<usize>, Look, bool);

struct Typed {
    pieces: Vec<Piece>,
    blocks: Blocks,
}

/// The lines the code blocks among `pieces` are on.
fn block_lines(text: &str, pieces: &[Piece]) -> Vec<(usize, usize)> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (r, ..) in pieces.iter().filter(|p| p.1.block) {
        match out.last_mut().filter(|l| l.end == r.start) {
            Some(l) => l.end = r.end,
            None => out.push(r.clone()),
        }
    }
    let line = |at: usize| text[..at].matches('\n').count();
    out.iter().map(|r| (line(r.start), line(r.end))).collect()
}

fn pieces(text: &str) -> Vec<Piece> {
    let line = |at: usize| text[..at].bytes().filter(|b| *b == b'\n').count();
    let mut bold: HashMap<usize, usize> = HashMap::new();
    let all: Vec<_> = looks(text)
        .into_iter()
        .map(|(r, look)| {
            let on = (look.bold || look.heading).then(|| line(r.start));
            if let Some(l) = on {
                *bold.entry(l).or_default() += text[r.clone()].chars().count();
            }
            (r, look, on)
        })
        .collect();
    all.into_iter()
        .map(|(r, look, on)| {
            let fits = on.is_some_and(|l| bold.get(&l).is_some_and(|n| *n <= BOLD_MAX));
            (r, look, fits)
        })
        .collect()
}

fn style(look: Look, bold: bool, p: Palette) -> HighlightStyle {
    HighlightStyle {
        color: if look.sign || look.bullet {
            Some(p.sign)
        } else if look.link {
            Some(p.link)
        } else if look.quote {
            Some(p.quote)
        } else {
            None
        },
        font_weight: bold.then_some(FontWeight::SEMIBOLD),
        font_style: look.italic.then_some(FontStyle::Italic),
        background_color: look.code.then_some(p.code),
        strikethrough: (look.strike && !look.sign).then(|| StrikethroughStyle {
            thickness: px(1.),
            color: None,
        }),
        ..Default::default()
    }
}

impl InputHighlighter for Typed {
    fn language(&self) -> SharedString {
        "text".into()
    }

    fn update(
        &mut self,
        _: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        let text = text.to_string();
        self.pieces = pieces(&text);
        *self.blocks.borrow_mut() = block_lines(&text, &self.pieces);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        _: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let palette = PALETTE.get();
        let mut out = Vec::new();
        let mut at = range.start;
        let first = self.pieces.partition_point(|(r, ..)| r.end <= range.start);
        for (r, look, bold) in &self.pieces[first..] {
            let (start, end) = (r.start.max(at), r.end.min(range.end));
            if start >= end {
                break;
            }
            if at < start {
                out.push((at..start, HighlightStyle::default()));
            }
            let look = palette.map_or_else(Default::default, |p| style(*look, *bold, p));
            out.push((start..end, look));
            at = end;
        }
        if at < range.end {
            out.push((at..range.end, HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_line_with_much_bold_keeps_its_weight() {
        let long = "b".repeat(BOLD_MAX);
        let bold = |s: &str| pieces(s).iter().map(|p| p.2).collect::<Vec<_>>();
        assert_eq!(bold("**b**"), [true; 3]);
        assert_eq!(
            bold(&format!("**{long}**\n\n**b**"))[..4],
            [false, false, false, true]
        );
        // Two on one line count together.
        let half = &long[..BOLD_MAX / 2];
        assert!(!bold(&format!("**{half}** **{half}**")).contains(&true));
    }

    #[test]
    fn a_line_has_room_for_its_text_at_every_size_and_zoom() {
        assert_eq!(line_of(12., 1.), px(17.));
        assert_eq!(line_of(14., 1.), px(20.));
        for size in [11., 12., 17.] {
            for zoom in [0.8, 1., 1.5, 2.] {
                let line = f32::from(line_of(size, zoom));
                assert!(line >= size * zoom * 1.35, "{size} at {zoom}: {line}");
                assert_eq!(line, line.round());
            }
        }
    }

    #[test]
    fn a_code_block_is_one_panel() {
        let lines = |s: &str| block_lines(s, &pieces(s));
        assert_eq!(lines("a\n```rs\nx\n\ny\n```\nb"), [(1, 5)]);
        assert_eq!(lines("```\na\n```\n```\nb\n```"), [(0, 2), (3, 5)]);
        assert_eq!(lines("a `b`"), []);
    }

    #[test]
    fn the_runs_cover_the_range_without_gaps() {
        let typed = Typed {
            pieces: pieces("a **b** `c` d"),
            blocks: Blocks::default(),
        };
        for range in [0..13, 3..9, 0..1, 5..5] {
            let runs = typed.styles(
                &range,
                &*gpui_kit::component::highlighter::HighlightTheme::default_dark(),
            );
            let mut at = range.start;
            for (r, _) in runs {
                assert_eq!(r.start, at);
                assert!(r.end > r.start);
                at = r.end;
            }
            assert_eq!(at, range.end);
        }
    }
}
