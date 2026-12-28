//! What an answer's Markdown looks like beyond [`super::ic::md_style`] (#309): tables that scroll
//! inside themselves under a header told apart, clear steps between the headings, and notes, tips
//! and warnings (`> [!NOTE]`) with an icon and a thin bar.

use beekumi_i18n::{mark, tr};
use gpui_kit::component::text::{MarkdownExtensions, TextViewStyle};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use crate::tokens::cpx;

/// GitHub's five alerts: the name after `!`, the title and the icon.
const NOTES: [(&str, &str, &str); 5] = [
    ("note", mark!("Note"), "Info"),
    ("tip", mark!("Tip"), "Sparkle"),
    ("important", mark!("Important"), "Bell"),
    ("warning", mark!("Warning"), "Warn"),
    ("caution", mark!("Caution"), "Error"),
];

/// Its bar's and icon's colour: the theme's own for that state.
fn ink(name: &str, cx: &App) -> Hsla {
    let theme = cx.theme();
    match name {
        "tip" => theme.success,
        "important" => theme.primary,
        "warning" => theme.warning,
        "caution" => theme.danger,
        _ => theme.info,
    }
}

/// Headings over text of `text` px: each a step above the next, the third the text's own size.
pub(super) fn heading_size(level: u8, text: f32) -> f32 {
    let size = match level {
        1 => text * 1.36,
        2 => text * 1.17,
        _ => text,
    };
    (size * 2.).round() / 2.
}

/// `style` with the tables and headings of #309.
pub(super) fn over(mut style: TextViewStyle, cx: &App) -> TextViewStyle {
    let theme = cx.theme();
    let text = super::prefs::chat_size(cx);
    // Wider than the chat, it scrolls inside itself; until then its cells wrap.
    // The wheel goes on with the chat.
    style.table.overflow.x = Some(Overflow::Scroll);
    style.table.restrict_scroll_to_axis = Some(true);
    // Numbers on the right stay clear of the words in the next column.
    style.table_cell = style.table_cell.pr(cpx(20.));
    // The same space under a paragraph, a list, a table, a note and code.
    style.paragraph_gap = rems(12. / 16.);
    style.table_head = style
        .table_head
        .text_color(theme.foreground)
        .font_weight(FontWeight::SEMIBOLD)
        .border_color(theme.input);
    style.heading_font_size(move |level, _| cpx(heading_size(level, text)))
}

/// The notes, as part of what a text view knows of Markdown.
pub(super) fn notes(mut known: MarkdownExtensions) -> MarkdownExtensions {
    for (name, title, icon) in NOTES {
        known = known.block_surface(name, move |_, cx| {
            let ink = ink(name, cx);
            div()
                .mb(cpx(2.))
                .border_l_2()
                .border_color(ink)
                .pl(cpx(14.))
                .py(cpx(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(cpx(6.))
                        .mb(cpx(4.))
                        .text_color(ink)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(super::ic::ic(icon, 14., ink))
                        .child(tr(title)),
                )
        });
    }
    known
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn headings_step_down_to_the_text_at_every_chat_size() {
        for text in 11..=17 {
            let text = text as f32;
            let size = |l| heading_size(l, text);
            assert!(size(1) - size(2) >= 1.5, "{text}");
            assert!(size(2) - size(3) >= 1.5, "{text}");
            assert_eq!(size(3), text);
        }
    }

    #[test]
    fn every_note_has_its_icon() {
        for (name, _, icon) in NOTES {
            assert!(crate::icons_svg::icon_body(icon).is_some(), "{name}");
        }
    }
}
