//! All repositories of a folder at once (#308): one foldable heading for each, in Changes over
//! its changed files and in Tasks over its issues (`tasks/list.rs`); those with nothing to show
//! share one quiet line at the end. A heading is words only: what is under it has the colour.
//! What acts on a repository is in its heading's menu, or in the footer with its name: nothing
//! acts on several at once.

use beekumi_i18n::{mark, t, tn, tr};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::diff::{file_card, push_card, Plain, Row, RowKind, Src};
use super::repos::name_and_branch;
use super::ui::{self, z, Pal};
use super::{footer, ChangesPanel, GitAsk, Source, Tab, NOTE_TRUNCATED};
use crate::a11y::{ring_shadow, A11y as _};
use crate::branch_picker::PickerMode;
use crate::tokens::{r2, ROW, TEXT_META, TEXT_UI};

/// The space between two groups.
pub(super) const GAP: u8 = 12;

/// What a heading says; `key` is its place in what is folded.
pub(super) struct Head {
    pub key: String,
    pub name: String,
    pub branch: Option<String>,
    pub open: bool,
    /// At its right end, the count last.
    pub end: Vec<AnyElement>,
    /// It has a menu: the repository, by its place in the list.
    pub menu: Option<usize>,
}

/// What a repository's menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    Commit,
    Pull,
    Push,
    Switch,
    Pr,
    Only,
}

const DOES: [(Do, &str); 6] = [
    (Do::Commit, mark!("Commit\u{2026}")),
    (Do::Pull, mark!("Pull")),
    (Do::Push, mark!("Push")),
    (Do::Switch, mark!("Switch branch\u{2026}")),
    (Do::Pr, mark!("Create pull request\u{2026}")),
    (Do::Only, mark!("Show only this one")),
];

/// What its menu offers: git's own actions where it can be read and is on a branch; a diff in
/// a tab of its own has no footer to ask them in.
fn offered(what: Do, readable: bool, branch: bool, changed: usize, own_tab: bool) -> bool {
    match what {
        Do::Only => true,
        Do::Switch => readable,
        _ if own_tab || !readable => false,
        Do::Commit => changed > 0,
        Do::Pull | Do::Push | Do::Pr => branch,
    }
}

/// Where the heading of the group on screen is held: it stays at the top while its rows
/// scroll, until the next one pushes it out. `head` and `next` are how far the group's own
/// heading and what follows the group are under the top edge, `next` None when it is not
/// measured (further down than the screen).
pub(super) fn held(head: f32, next: Option<f32>, h: f32) -> Option<f32> {
    let gone = next.is_some_and(|n| n <= 0.);
    (head < 0. && !gone).then(|| next.map_or(0., |n| (n - h).min(0.)))
}

/// A faint bar where a repository's answer will be.
pub(super) fn bone(p: &Pal) -> Div {
    div()
        .h(z(ROW))
        .px(z(8.))
        .flex()
        .items_center()
        .child(div().h(z(8.)).w(relative(0.45)).rounded(z(4.)).bg(p.fill2))
}

/// One grey line under a heading: what went wrong with that repository.
pub(super) fn line(text: impl Into<SharedString>, p: &Pal) -> Div {
    div()
        .min_h(z(ROW))
        .px(z(8.))
        .py(z(5.))
        .text_size(z(TEXT_META))
        .line_height(z(18.))
        .text_color(p.fa)
        .child(text.into())
}

/// The heading's own look; what a click and the arrows do is added where it is drawn.
pub(super) fn head_row(h: &mut Head, focus: Option<&FocusHandle>, p: &Pal) -> Stateful<Div> {
    let ring = p.acct;
    let (tx, id) = (p.tx, h.key.clone());
    let chevron = crate::motion::chevron(
        format!("dp-head-{id}-{}", focus.is_some()),
        h.open,
        crate::icons::named_or_blank("Chevron", z(12.), p.fa),
    );
    let count = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(z(8.))
        .text_size(z(TEXT_META))
        .text_color(p.fa)
        .when(h.menu.is_some(), |d| {
            d.group_hover("dp-head", |s| s.opacity(0.))
        })
        .children(std::mem::take(&mut h.end));
    div()
        .id(SharedString::from(format!("dp-head-{id}")))
        .group("dp-head")
        .role(Role::Button)
        .aria_label(match &h.branch {
            Some(b) => format!("{}, {b}", h.name),
            None => h.name.clone(),
        })
        .aria_expanded(h.open)
        .when_some(focus, |d, f| d.track_focus(f))
        .focus_visible(move |s| s.shadow(ring_shadow(ring)))
        .relative()
        .flex_none()
        .h(z(ROW))
        .px(z(8.))
        .flex()
        .items_center()
        .gap(z(6.))
        .rounded(r2())
        .text_size(z(TEXT_UI))
        .text_color(tx.opacity(0.86))
        .hover(move |s| s.text_color(tx))
        .cursor_pointer()
        .child(crate::motion::press(r2()))
        .child(div().flex_none().size(z(12.)).child(chevron))
        .child(name_and_branch(&h.name, h.branch.as_deref(), p))
        .child(count)
}

impl ChangesPanel {
    /// Is the group open: as the user left it, else as it started (`Repos::starts`).
    pub(super) fn group_open(&self, key: &str) -> bool {
        self.repos.open(key)
    }

    pub(super) fn fold(&mut self, key: &str, open: bool, cx: &mut Context<Self>) {
        self.repos.fold.insert(key.to_string(), open);
        if let Some(p) = &mut self.pane {
            p.fold.insert(key.to_string(), open);
            let (id, key) = (p.id.clone(), key.to_string());
            self.with_shell(cx, move |s, cx| s.keep_fold(&id, key, open, cx));
        }
        self.read_missing(cx);
        self.touch();
        cx.notify();
    }

    /// The `\u{2026}` of a heading: under the pointer, or with the keyboard on it.
    pub(super) fn head_menu(&self, i: usize, p: &Pal, cx: &mut Context<Self>) -> Option<Div> {
        let name = self.repos.list.get(i)?.at.name.clone();
        let label = t!("What to do in {repo}", repo = name);
        let this = cx.entity().downgrade();
        let button = ui::icon_btn("dp-head-more", "More", label, true, p)
            .tab_ring(p.acct)
            .opacity(0.)
            .group_hover("dp-head", |s| s.opacity(1.))
            .focus_visible(|s| s.opacity(1.))
            .on_click(move |e, _, cx| {
                cx.stop_propagation();
                let (at, keys) = (e.position(), e.is_keyboard());
                let _ = this.update(cx, |this, cx| this.offer_does(&name, at, keys, cx));
            });
        Some(
            div()
                .absolute()
                .right(z(2.))
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .child(button),
        )
    }

    fn offer_does(&mut self, name: &str, at: Point<Pixels>, keys: bool, cx: &mut Context<Self>) {
        let Some(r) = self.repos.named(name) else {
            return;
        };
        let readable = !matches!(r.now, None | Some(Err(_)));
        let (branch, changed) = (r.branch().is_some(), r.changed());
        let does: Vec<(Do, &str)> = (DOES.into_iter())
            .filter(|(d, _)| offered(*d, readable, branch, changed, self.own_tab))
            .collect();
        let (this, name) = (cx.entity().downgrade(), name.to_string());
        let choice = crate::shell::Choice {
            label: t!("Repository"),
            items: (does.iter())
                .map(|(_, label)| (tr(label).to_string(), None, false))
                .collect(),
            run: Box::new(move |i, window, cx| {
                let what = does[i].0;
                let _ = this.update(cx, |this, cx| this.act_in(&name, what, at, window, cx));
            }),
        };
        self.offer(choice, at, keys, cx);
    }

    fn act_in(
        &mut self,
        name: &str,
        what: Do,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.repos.named(name).map(|r| r.at.clone()) else {
            return;
        };
        match what {
            Do::Only => return self.pick_repo(Some(found.name), cx),
            Do::Switch => {
                let Some(pane) = self.pane.as_ref().map(|p| p.id.clone()) else {
                    return;
                };
                return self.with_shell_window(window, cx, move |s, window, cx| {
                    let (dir, name, mode) = (found.dir, Some(found.name), PickerMode::Switch);
                    s.open_branches_in(pane, dir, name, mode, Some(at), window, cx)
                });
            }
            _ => {}
        }
        self.tab = Tab::Changes;
        // One is on its way in another repository: its answer comes first.
        if self.foot.busy.is_some() {
            return;
        }
        if what == Do::Commit {
            if self.source != Source::Uncommitted {
                self.set_source(Source::Uncommitted, cx);
            }
            // What goes into the commit is to be seen.
            self.fold(&key_of(Tab::Changes, name), true, cx);
        }
        let aim = footer::Aim {
            at: found,
            box_too: what == Do::Commit,
        };
        self.foot.aim(Some(aim), cx);
        match what {
            Do::Commit => self.foot.ask(GitAsk::Commit, window, cx),
            Do::Pull => self.foot.ask(GitAsk::Pull, window, cx),
            Do::Push => self.foot.ask(GitAsk::Push, window, cx),
            _ => self.start_pr(window, cx),
        }
        self.touch();
        cx.notify();
    }

    /// The Changes tab's rows on All: a heading, its files, the next; the unchanged in one line.
    pub(super) fn all_rows(&self) -> Vec<Row> {
        let split = self.prefs.split;
        let asking = self.discard.as_ref().map(|d| d.change.path.as_str());
        let mut rows = vec![];
        let gap = |rows: &mut Vec<Row>| {
            if !rows.is_empty() {
                rows.push(Row::plain(RowKind::Pad(GAP)));
            }
        };
        let mut quiet = vec![];
        for (i, r) in self.repos.list.iter().enumerate() {
            if r.is_quiet() {
                quiet.push(i);
                continue;
            }
            gap(&mut rows);
            rows.push(Row::plain(RowKind::Repo(i)));
            let read = match (&r.now, &r.diff) {
                (Some(Ok(_)), _) if !self.group_open(&key_of(Tab::Changes, &r.at.name)) => continue,
                (Some(Ok(_)), Some(Ok(d))) => d,
                _ => {
                    rows.push(Row::plain(RowKind::RepoNote(i)));
                    continue;
                }
            };
            for (n, f) in self.work.iter().enumerate() {
                if r.at.inner(&f.file.path).is_some() {
                    let asked = asking == Some(&f.file.path);
                    file_card(&mut rows, Src::Work, n, f, split, asked);
                }
            }
            let mut card = vec![];
            for (kind, list) in [
                (Plain::NotShown, &self.not_shown),
                (Plain::Untracked, &self.untracked),
            ] {
                for (n, c) in list.iter().enumerate() {
                    if r.at.inner(&c.path).is_some() {
                        card.push(RowKind::PlainItem(kind, n));
                        if asking == Some(&c.path) {
                            card.push(RowKind::PlainAsk(kind, n));
                        }
                    }
                }
            }
            push_card(&mut rows, card);
            if read.truncated {
                rows.push(Row::plain(RowKind::Note(NOTE_TRUNCATED)));
            }
        }
        if !quiet.is_empty() {
            gap(&mut rows);
            rows.push(Row::plain(RowKind::Quiet(quiet.len())));
            if self.repos.quiet_open {
                rows.extend(quiet.into_iter().map(|i| Row::plain(RowKind::QuietRepo(i))));
            }
        }
        rows
    }

    pub(super) fn repo_row(
        &mut self,
        kind: RowKind,
        p: &Pal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match kind {
            RowKind::Repo(i) => self.repo_head(i, false, p, cx),
            RowKind::RepoNote(i) if self.all_turn() => {
                let name = self.repos.list.get(i).map_or("", |r| &r.at.name);
                line(self.turn_note(name), p).pl(z(26.)).into_any_element()
            }
            RowKind::RepoNote(i) => match self.repos.list.get(i).map(|r| (&r.now, &r.diff)) {
                Some((Some(Err(e)), _) | (_, Some(Err(e)))) => {
                    line(e.clone(), p).pl(z(26.)).into_any_element()
                }
                _ => bone(p).pl(z(26.)).into_any_element(),
            },
            RowKind::QuietRepo(i) => self.quiet_repo(i, p, cx),
            RowKind::Quiet(n) => {
                let text = tn!(
                    n,
                    "{n} repository with no changes",
                    "{n} repositories with no changes"
                );
                self.quiet_line(text, p, cx).into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    /// One quiet line for those with nothing to show; a click lists them.
    pub(super) fn quiet_line(
        &self,
        text: String,
        p: &Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (mu, open) = (p.mu, self.repos.quiet_open);
        div()
            .id("dp-quiet")
            .a11y_button(text.clone())
            .aria_expanded(open)
            .tab_ring(p.acct)
            .relative()
            .flex_none()
            .h(z(ROW))
            .px(z(8.))
            .flex()
            .items_center()
            .rounded(r2())
            .text_size(z(TEXT_META))
            .text_color(p.fa)
            .cursor_pointer()
            .hover(move |s| s.text_color(mu))
            .child(crate::motion::press(r2()))
            .child(div().min_w(px(0.)).truncate().child(text))
            .on_click(cx.listener(|this, _, _, cx| {
                this.repos.quiet_open = !this.repos.quiet_open;
                this.touch();
                cx.notify();
            }))
    }

    /// One of the quiet ones, listed: a click shows it on its own.
    pub(super) fn quiet_repo(&self, i: usize, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(r) = self.repos.list.get(i) else {
            return div().into_any_element();
        };
        let (name, tx) = (r.at.name.clone(), p.tx);
        div()
            .id(SharedString::from(format!("dp-quiet-{name}")))
            .a11y_button(t!("Show only {repo}", repo = name))
            .tab_ring(p.acct)
            .relative()
            .flex_none()
            .h(z(ROW))
            .px(z(8.))
            .pl(z(20.))
            .flex()
            .items_center()
            .rounded(r2())
            .text_size(z(TEXT_UI))
            .text_color(p.mu)
            .cursor_pointer()
            .hover(move |s| s.text_color(tx))
            .child(crate::motion::press(r2()))
            .child(name_and_branch(&name, r.branch(), p))
            .on_click(cx.listener(move |this, _, _, cx| this.pick_repo(Some(name.clone()), cx)))
            .into_any_element()
    }

    /// A repository's heading in Changes; `stuck`: held over its rows.
    fn repo_head(&mut self, i: usize, stuck: bool, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(r) = self.repos.list.get(i) else {
            return div().into_any_element();
        };
        let (name, key) = (r.at.name.clone(), key_of(Tab::Changes, &r.at.name));
        let mut end = vec![];
        let turn = self.all_turn();
        if turn {
            let (added, removed, files) = self.turn_counts(&r.at);
            if added + removed > 0 {
                end.push(ui::counts(added, removed, p).into_any_element());
            }
            end.extend((files > 0).then(|| files.to_string().into_any_element()));
        } else if let Some(Ok(n)) = &r.now {
            if n.added + n.removed > 0 {
                end.push(ui::counts(n.added, n.removed, p).into_any_element());
            }
            end.push(n.status.changed.to_string().into_any_element());
        }
        let mut h = Head {
            // The line under it shows either way.
            open: if turn {
                self.turn_open(&key)
            } else {
                self.group_open(&key) || !matches!(r.now, Some(Ok(_)))
            },
            branch: r.branch().map(String::from),
            name,
            end,
            menu: Some(i),
            key: key.clone(),
        };
        let open = h.open;
        let focus = (!stuck).then(|| self.repos.focus(&key, cx));
        let menu = self.head_menu(i, p, cx);
        head_row(&mut h, focus.as_ref(), p)
            .children(menu)
            .on_click({
                let key = key.clone();
                cx.listener(move |this, _, _, cx| {
                    this.fold(&key, !open, cx);
                    if stuck {
                        this.show_head(i);
                    }
                })
            })
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.modifiers.modified() {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "right" if !open => this.fold(&key, true, cx),
                    "left" if open => this.fold(&key, false, cx),
                    k @ ("up" | "down") => this.step_head(i, k == "down", window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    fn head_ix(&self, i: usize) -> Option<usize> {
        self.rows.iter().position(|r| r.kind == RowKind::Repo(i))
    }

    /// Scrolls to the heading itself.
    fn show_head(&mut self, i: usize) {
        if let Some(item_ix) = self.head_ix(i) {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    /// The keyboard goes to the heading before or after.
    fn step_head(&mut self, i: usize, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let heads = |r: &Row| match r.kind {
            RowKind::Repo(n) => Some(n),
            _ => None,
        };
        let to = if down {
            self.rows.iter().filter_map(heads).find(|n| *n > i)
        } else {
            self.rows.iter().rev().filter_map(heads).find(|n| *n < i)
        };
        let Some((n, ix)) = to.and_then(|n| Some((n, self.head_ix(n)?))) else {
            return;
        };
        let key = key_of(Tab::Changes, &self.repos.list[n].at.name);
        self.list.scroll_to_reveal_item(ix);
        window.focus(&self.repos.focus(&key, cx), cx);
        cx.notify();
    }

    /// The heading of the rows at the top of the list, while it is scrolled away itself.
    pub(super) fn stuck_head(
        &mut self,
        p: &Pal,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let top = self.list.logical_scroll_top();
        let at = top.item_ix.min(self.rows.len().checked_sub(1)?);
        let (ix, i) = self.rows[..=at]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(ix, r)| match r.kind {
                RowKind::Repo(i) => Some(Some((ix, i))),
                RowKind::Quiet(_) => Some(None),
                _ => None,
            })??;
        let head = if ix < top.item_ix {
            -1.
        } else {
            -f32::from(top.offset_in_item)
        };
        let after = (self.rows[ix + 1..].iter())
            .position(|r| matches!(r.kind, RowKind::Repo(_) | RowKind::Quiet(_)))
            .map(|n| ix + 1 + n);
        let edge = self.list.viewport_bounds().top();
        let next = (after.filter(|n| *n >= top.item_ix))
            .and_then(|n| self.list.bounds_for_item(n))
            .map(|b| f32::from(b.top() - edge));
        let h = f32::from(z(ROW).to_pixels(window.rem_size()));
        let shift = held(head, next, h)?;
        let head = self.repo_head(i, true, p, cx);
        Some(
            div()
                .absolute()
                .top(px(shift))
                .left_0()
                .right_0()
                .px(z(8.))
                .bg(p.bg)
                .child(div().id("dp-stuck").child(head)),
        )
    }
}

/// A group's place in what is folded: `/` is in no folder's name.
pub(super) fn key_of(tab: Tab, name: &str) -> String {
    let tab = if tab == Tab::Tasks {
        "tasks"
    } else {
        "changes"
    };
    format!("{tab}/{name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_heading_is_held_until_the_next_one_pushes_it_out() {
        // Its own place is still on screen.
        assert_eq!(held(0., Some(300.), 28.), None);
        assert_eq!(held(40., None, 28.), None);
        assert_eq!(held(-5., Some(300.), 28.), Some(0.));
        assert_eq!(held(-5., None, 28.), Some(0.));
        assert_eq!(held(-200., Some(20.), 28.), Some(-8.));
        assert_eq!(held(-200., Some(0.), 28.), None);
    }

    #[test]
    fn a_menu_offers_only_what_can_be_done_there() {
        let list = |readable, branch, changed, own_tab| {
            (DOES.into_iter())
                .map(|(d, _)| d)
                .filter(|d| offered(*d, readable, branch, changed, own_tab))
                .collect::<Vec<_>>()
        };
        assert_eq!(list(true, true, 2, false).len(), DOES.len());
        assert!(!list(true, true, 0, false).contains(&Do::Commit));
        // A detached HEAD: nothing to push or pull.
        assert_eq!(
            list(true, false, 1, false),
            [Do::Commit, Do::Switch, Do::Only]
        );
        assert_eq!(list(false, false, 0, false), [Do::Only]);
        assert_eq!(list(true, true, 2, true), [Do::Switch, Do::Only]);
    }

    #[test]
    fn a_group_is_remembered_by_tab_and_name() {
        assert_eq!(key_of(Tab::Tasks, "api"), "tasks/api");
        assert_eq!(key_of(Tab::Changes, "api"), "changes/api");
    }
}
