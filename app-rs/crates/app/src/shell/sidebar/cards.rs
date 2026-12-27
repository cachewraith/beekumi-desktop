//! The sidebar's chat cards (#266, #302), after Orca's: a roomy two-line block per chat, with no
//! box of its own at rest. Line 1 is the chat and its state, or how long ago it was active; line
//! 2 its provider's logo and where it runs, and while it works for how long. The pointer only
//! makes the words and the cable brighter; the open chat has a thin outline, and a state colours
//! the card (`cable.rs`, which also draws the cable from the project to its cards). Only drawing;
//! what line 2 says is `chat_places::card_line2`.

use super::*;
use crate::chat_places::{CardLine2, CardPart, RowIcon, RowState};
use beekumi_git::PrState;
use beekumi_i18n::t;

/// The hover buttons, small enough to cover line 2 only.
pub(super) const ACT_SIZE: f32 = 22.;
/// How strong a loud state's label is on the card.
pub(super) const LABEL: f32 = 0.15;

pub(super) struct Card {
    pub title: String,
    pub inks: super::cable::Inks,
    pub surface: super::cable::Surface,
    /// The state word with its icon.
    pub state: Option<AnyElement>,
    pub line2: CardLine2,
    pub pr: Option<(u64, Option<PrState>)>,
    /// "5m", where the state would be.
    pub time: Option<String>,
    /// "2m 16s": how long its agent has worked, at the end of line 2.
    pub worked: Option<String>,
    /// The provider's logo.
    pub mark: AnyElement,
    /// The room the hover buttons take on line 2.
    pub hover_pad: f32,
    pub group: SharedString,
    /// The hover buttons show without a hover: the focus is in the row, or its menu is open.
    pub acts_shown: bool,
}

/// A state as its icon alone, on a narrow row (the tooltip has the word).
pub(super) fn state_icon(st: &RowState, ink: Hsla, p: &Pal) -> AnyElement {
    let g = match st.icon {
        Some(RowIcon::Approve) => Glyph::Shield,
        Some(RowIcon::Login) => Glyph::Login,
        Some(RowIcon::Done) => Glyph::Check,
        Some(RowIcon::Failed) => Glyph::Error,
        // Background, the one state without its own.
        None => Glyph::Activity,
    };
    glyph(g, 12., ink, p.side).flex_none().into_any_element()
}

/// "#42 open", for the tooltip.
pub(super) fn pr_words(n: u64, state: Option<PrState>) -> String {
    let state = match state {
        Some(PrState::Open) => t!("(open)"),
        Some(PrState::Draft) => t!("(draft)"),
        Some(PrState::Merged) => t!("(merged)"),
        Some(PrState::Closed) => t!("(closed)"),
        None => "",
    };
    if state.is_empty() {
        t!("pull request #{n}", n = n)
    } else {
        t!("pull request #{n} {state}", n = n, state = state)
    }
}

/// `ago`'s "now" or "5m" as words.
pub(super) fn ago_words(ago: &str) -> String {
    crate::lang::ago_words(ago)
}

/// A state that needs the user as a tinted label ("Needs you", "Failed").
/// `ink`: `color` as it reads on the label.
pub(super) fn pill(
    word: &'static str,
    icon: Option<Glyph>,
    color: Hsla,
    ink: Hsla,
    p: &Pal,
) -> Div {
    div()
        .flex_none()
        .h(z(17.))
        .px(z(6.))
        .flex()
        .items_center()
        .gap(z(4.))
        .rounded(crate::tokens::r1())
        .bg(color.opacity(LABEL))
        .text_size(z(11.))
        .line_height(z(17.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .children(icon.map(|g| glyph(g, 10., ink, p.side)))
        .child(word)
}

pub(super) fn card_row(row: Stateful<Div>, c: Card, p: &Pal) -> Stateful<Div> {
    let line1 = div()
        .h(z(18.))
        .flex()
        .items_center()
        .gap(z(8.))
        .child(
            div()
                .flex_1()
                // Never squeezed to nothing by the state beside it.
                .min_w(z(48.))
                .truncate()
                .text_color(c.inks.title)
                .when(c.surface.open, |d| d.font_weight(FontWeight::MEDIUM))
                .child(c.title),
        )
        .map(|d| match c.state {
            Some(state) => d.child(state),
            None => d.children(c.time.map(|t| {
                div()
                    .flex_none()
                    .text_size(z(11.))
                    .text_color(c.inks.line2)
                    .child(t)
            })),
        });

    let part = |part: CardPart| {
        // The wake time is never cut; names give way to it.
        let keep = matches!(part, CardPart::Wakes(_));
        let (CardPart::Wakes(name)
        | CardPart::Machine(name)
        | CardPart::Project(name)
        | CardPart::Folder(name)
        | CardPart::Branch(name)) = part;
        div()
            .flex_shrink(if keep { 0. } else { 1. })
            .min_w(px(0.))
            .truncate()
            .child(name)
    };
    let pr = c.pr.map(|(n, state)| {
        let (g, color) = match state {
            Some(PrState::Open) => (Glyph::PullRequest, p.ok),
            Some(PrState::Draft) => (Glyph::PrDraft, p.mu),
            Some(PrState::Merged) => (Glyph::PrMerged, p.acct),
            Some(PrState::Closed) => (Glyph::PrClosed, p.err),
            None => (Glyph::PullRequest, p.mu),
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(z(3.))
            .group_hover(c.group.clone(), |s| s.hidden())
            .when(c.acts_shown, |d| d.hidden())
            .child(glyph(g, 12., color, p.side))
            .child(format!("#{n}"))
    });
    let worked = c.worked.map(|t| {
        div()
            .flex_none()
            .group_hover(c.group.clone(), |s| s.hidden())
            .when(c.acts_shown, |d| d.hidden())
            // Its digits all as wide, or it shakes as it counts.
            .font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
            .text_color(c.inks.state)
            .child(t)
    });
    let pad = c.hover_pad;
    let line2 = div()
        .h(z(16.))
        .flex()
        .items_center()
        .gap(z(6.))
        .overflow_hidden()
        .text_size(z(12.))
        .line_height(z(16.))
        .text_color(c.inks.line2)
        .group_hover(c.group.clone(), move |s| s.pr(z(pad)))
        .when(c.acts_shown, |d| d.pr(z(pad)))
        .child(
            div()
                .w(z(14.))
                .flex_none()
                .flex()
                .justify_center()
                .child(c.mark),
        )
        .children(c.line2.parts.into_iter().map(part))
        .child(div().flex_1())
        .children(pr)
        .children(worked);

    row.flex()
        .flex_col()
        .gap(z(4.))
        .py(z(8.))
        .px(z(11.))
        .rounded(crate::tokens::r3())
        .text_size(z(13.))
        .line_height(z(18.))
        .child(super::cable::surface(c.surface, p))
        .child(line1)
        .child(line2)
}

/// Whether two names say the same: "Shop-Api-v2" and "Shop Api v2".
pub(super) fn same_name(a: &str, b: &str) -> bool {
    let plain = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    plain(a) == plain(b)
}

impl Shell {
    /// The folders of the chats with a card on show: in an open project, or pinned.
    pub(in crate::shell) fn sidebar_folders(&self) -> Vec<String> {
        let c = self.config();
        let open = &c.settings.sidebar_open_projects;
        c.workspaces
            .iter()
            .filter(|w| w.machine_id.is_none())
            .flat_map(|w| {
                let shown = open.contains(&w.id);
                w.panes.iter().filter(move |p| shown || p.pinned)
            })
            .map(|p| p.cwd.clone())
            .collect()
    }

    /// The distinct pull requests known for a project's chats.
    pub(super) fn project_prs(&self, w: &beekumi_core::config::Workspace) -> usize {
        let home = home_dir();
        w.panes
            .iter()
            .filter_map(|pane| {
                let branch = self.git_heads.get(&pane.cwd)?.branch;
                crate::changes::known_pr(&resolve_user_path(&pane.cwd, &home), branch.as_deref())
            })
            .map(|(n, _)| n)
            .collect::<std::collections::HashSet<_>>()
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::same_name;
    use core::prelude::v1::test;

    #[test]
    fn a_folder_named_like_its_project_is_not_news() {
        assert!(same_name("Shop-Api-v2", "Shop Api v2"));
        assert!(same_name("shop", "Shop"));
        assert!(!same_name("backend", "Shop Api"));
    }
}
