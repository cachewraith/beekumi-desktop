//! The Tasks tab's list (#303): the search, Open / In progress / Done and Mine over the issues,
//! the ones that have a chat first, each with what that chat does. A row opens its issue; Start
//! chat, under the pointer or the keyboard, starts one without opening it.

use beekumi_i18n::{mark, t, tn, tr};
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use beekumi_core::task_link::{TaskScope, TaskSource};
use beekumi_git::GhState;
use beekumi_tasks::{chats_of, gh_note, grouped, matching, merged, Filter, Row, Stage};

use super::super::groups::{bone, head_row, held, line as line_under, Head};
use super::super::ui::{self, z, Btn, Pal};
use super::super::{now_ms, ChangesPanel};
use super::repos::{lines, more_text, plain, quiet_text, same_for_all, Group, Line, Said};
use super::{row_id, state_ink, state_word, Item, Tasks};
use crate::a11y::{ring_shadow, A11y as _};
use crate::tokens::{cpx, r2, r3};

const FILTERS: [(Filter, &str); 3] = [
    (Filter::Open, mark!("Open")),
    (Filter::Doing, mark!("In progress")),
    (Filter::Done, mark!("Done")),
];

/// What picking a row of one of the list's choices does.
type Pick = Rc<dyn Fn(&mut ChangesPanel, &mut Context<ChangesPanel>)>;

/// The lines the keyboard goes to: where each is among the list's children, and its focus.
type Stops = Rc<Vec<(usize, FocusHandle)>>;

/// What the list shows now, as the trackers last answered.
pub(super) struct Shown {
    pub in_chat: Vec<Row>,
    pub rest: Vec<Row>,
    errors: Vec<(TaskSource, String)>,
    busy: bool,
}

/// Whether the repository's part of a list with others in it may just be missing: this folder has no
/// repository on GitHub or a connected server. Anything else (gh isn't signed in) is worth a line.
fn nothing_on_github(e: &str) -> bool {
    // As `Fail::say` starts it.
    let e = e.strip_prefix("GitHub: ").unwrap_or(e);
    gh_note(GhState::NotGithub) == Some(e)
        || gh_note(GhState::OtherHost) == Some(e)
        || e == t!("This repository has no remote.")
        || e.starts_with("fatal: not a git repository")
}

/// Why the list is empty: a title and a line. `only`: it is of a repository's issues alone.
fn none_text(
    filter: Filter,
    mine: bool,
    typed: &str,
    only: Option<TaskSource>,
) -> (String, String) {
    if let (Filter::Doing, Some(s)) = (filter, only) {
        return (
            t!("{label} has no “In progress”", label = s.label()),
            t!("Its issues are only open or done. Linear and Jira have it.").into(),
        );
    }
    let (title, line) = match filter {
        _ if !typed.is_empty() => {
            let line = t!("No issue here matches “{text}”.", text = typed);
            return (t!("No matches").into(), line);
        }
        _ if mine => (
            t!("Nothing assigned to you"),
            t!("Turn off Mine to see everyone\u{2019}s issues."),
        ),
        Filter::Open => (t!("No open issues"), t!("New issues show up here.")),
        Filter::Doing => (
            t!("Nothing in progress"),
            t!("Issues show up here once someone starts them."),
        ),
        Filter::Done => (t!("Nothing done yet"), t!("Finished issues show up here.")),
    };
    (title.into(), line.into())
}

/// The row the arrow key goes to from `at` of `n`.
fn step(at: usize, n: usize, key: &str) -> Option<usize> {
    match key {
        "down" => (at + 1 < n).then_some(at + 1),
        "up" => at.checked_sub(1),
        "home" => (n > 0).then_some(0),
        "end" => n.checked_sub(1),
        _ => None,
    }
}

impl Tasks {
    /// Someone else's name, else nothing: one's own would stand on every row.
    fn who<'a>(&self, r: &'a Row) -> Option<&'a str> {
        let me = |c: &beekumi_tasks::Connection| c.source == r.source && c.who == r.who;
        let own = r.own || self.connected().iter().any(me);
        (!own && !r.who.is_empty()).then_some(r.who.as_str())
    }

    pub(super) fn shown(&self, cx: &App) -> Shown {
        let typed = self.query.read(cx).value();
        let sources = self.shown_sources();
        let several = sources.len() > 1;
        let mut errors = vec![];
        let mut lists: Vec<Vec<Row>> = vec![];
        let mut busy = self.connections.value.is_none();
        for source in sources {
            let Some(slot) = self.lists.get(&(source, None)) else {
                busy = true;
                continue;
            };
            busy |= slot.busy;
            match &slot.value {
                Some(Ok(rows)) if source == TaskSource::Github => {
                    lists.push(matching(rows.clone(), &typed))
                }
                Some(Ok(rows)) => lists.push(rows.clone()),
                Some(Err(e)) if several && super::of_folder(source) && nothing_on_github(e) => {}
                Some(Err(e)) => errors.push((source, e.clone())),
                None => {}
            }
        }
        let (in_chat, rest) = grouped(merged(lists), &self.chats);
        Shown {
            in_chat,
            rest,
            errors,
            busy,
        }
    }
}

impl ChangesPanel {
    pub(super) fn task_list(
        &mut self,
        p: &Pal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let bar = self.tasks_bar(p, cx);
        let (rows, stuck) = if self.repos.all() {
            let rows = self.grouped_rows(p, window, cx);
            (rows, self.stuck_task_head(p, window, cx))
        } else {
            (self.task_rows(p, window, cx), None)
        };
        let connect = self.tasks.connections.value.is_some() && self.tasks.connected().is_empty();
        // Over what scrolls: Start chat may have been pressed far down the list.
        let error = (self.tasks.start_error.clone().filter(|_| !self.tasks.open)).map(|e| {
            div()
                .id("tk-row-err")
                .role(Role::Alert)
                .flex_none()
                .px(z(20.))
                .pb(z(8.))
                .child(ui::hint(e, true, p))
        });
        div()
            .flex()
            .flex_col()
            .child(bar)
            .children(error)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("tk-issues")
                            .track_scroll(&self.tasks.list_scroll)
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .px(z(8.))
                            .pb(z(8.))
                            .children(rows),
                    )
                    .children(stuck),
            )
            .when(connect, |d| {
                d.child(
                    div().flex_none().flex().px(z(9.)).py(z(6.)).child(
                        ui::btn(
                            "tk-connect",
                            t!("Connect Linear or Jira"),
                            Btn::Ghost,
                            true,
                            p,
                        )
                        .tab_ring(p.acct)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.with_shell_window(window, cx, |s, window, cx| {
                                s.open_integrations(window, cx)
                            })
                        })),
                    ),
                )
            })
    }

    fn tasks_bar(&mut self, p: &Pal, cx: &mut Context<Self>) -> Div {
        let (filter, mine) = (self.tasks.filter, self.tasks.mine);
        let states = ui::seg("tk-states", p)
            .role(Role::TabList)
            .aria_label(t!("Status"))
            .children(FILTERS.map(|(f, label)| {
                ui::seg_btn(format!("tk-is-{label}"), tr(label), f == filter, 8., 12., p)
                    .tab_ring(p.acct)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tasks.list_scroll.set_offset(Point::default());
                        this.choose(cx, |t| t.filter = f)
                    }))
            }));
        let ink = if mine { p.tx } else { p.mu };
        let tx = p.tx;
        let whose = div()
            .id("tk-mine")
            .a11y_toggle(t!("Only issues assigned to me"), mine)
            .tab_ring(p.acct)
            .relative()
            .ml_auto()
            .flex_none()
            .h(z(crate::tokens::CTL))
            .px(z(10.))
            .flex()
            .items_center()
            .gap(z(6.))
            .rounded(r2())
            .text_size(z(12.))
            .text_color(ink)
            .cursor_pointer()
            .hover(move |s| s.text_color(tx))
            .child(crate::motion::glow(mine.then_some(p.fill2), p.fill2, r2()))
            .child(ui::icon("User", true, ink))
            .child(t!("Mine"))
            .tooltip(|window, cx| {
                crate::tooltip::tip(t!("Only issues assigned to me")).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tasks.list_scroll.set_offset(Point::default());
                this.choose(cx, |t| t.mine = !mine)
            }));
        let mut picks = vec![];
        let sources = self.tasks.sources();
        if sources.len() > 1 {
            let (now, all_repos) = (self.tasks.source, self.repos.all());
            let all = std::iter::once(None).chain(sources.into_iter().map(Some));
            let rows = all.map(|s| {
                let run = move |this: &mut Self, cx: &mut Context<Self>| {
                    this.choose(cx, |t| t.source = s)
                };
                let label = match s {
                    None => t!("All sources"),
                    // They can be on GitHub and on servers.
                    Some(s) if all_repos && super::of_folder(s) => t!("Repositories"),
                    Some(s) => s.label(),
                };
                (label.to_string(), s == now, Rc::new(run) as Pick)
            });
            picks.push(task_chip("tk-source", t!("Source"), rows.collect(), p, cx));
        }
        picks.extend(self.scope_pick(p, cx));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .pl(z(12.))
                    .pr(z(8.))
                    .py(z(4.))
                    .flex()
                    .items_center()
                    .gap(z(4.))
                    .child(ui::search(&self.tasks.query, p))
                    .child(
                        ui::icon_btn("tk-refresh", "Restart", t!("Refresh"), true, p)
                            .tab_ring(p.acct)
                            .on_click(cx.listener(|this, _, _, cx| this.bump(cx))),
                    ),
            )
            .child(
                div()
                    .px(z(12.))
                    .pt(z(4.))
                    .pb(z(8.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(z(8.))
                    .child(states)
                    .child(whose),
            )
            .when(!picks.is_empty(), |d| {
                d.child(
                    div()
                        .px(z(8.))
                        .pb(z(4.))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .children(picks),
                )
            })
    }

    /// The Linear team or Jira project, once that source is picked; this project remembers it.
    fn scope_pick(&mut self, p: &Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        let source = self.tasks.source.filter(|s| !super::of_folder(*s))?;
        self.pane.as_ref()?;
        let (what, all) = if source == TaskSource::Linear {
            (t!("Team"), t!("All teams"))
        } else {
            (t!("Project"), t!("All projects"))
        };
        let now = self.scope_of(source);
        let mut scopes: Vec<TaskScope> = match self.tasks.scopes.get(&source)?.value.as_ref() {
            Some(Ok(s)) => s.clone(),
            // The list says what is wrong; the remembered one can still be let go.
            _ => vec![],
        };
        // Its team was renamed, or can't be seen any more: still what is chosen.
        if let Some(n) = now.as_ref().filter(|n| scopes.iter().all(|s| s.id != n.id)) {
            scopes.insert(0, n.clone());
        }
        let now = now.map(|n| n.id);
        let rows = std::iter::once(None)
            .chain(scopes.into_iter().map(Some))
            .map(|scope| {
                let label = scope.as_ref().map_or(all.to_string(), |s| s.name.clone());
                let on = scope.as_ref().map(|s| &s.id) == now.as_ref();
                let run = move |this: &mut Self, cx: &mut Context<Self>| {
                    let Some(pane) = this.pane.as_ref().map(|p| p.id.clone()) else {
                        return;
                    };
                    let scope = scope.clone();
                    this.with_shell(cx, move |s, cx| s.set_task_scope(&pane, source, scope, cx));
                };
                (label, on, Rc::new(run) as Pick)
            })
            .collect();
        Some(task_chip("tk-scope", what, rows, p, cx))
    }

    /// The issues of the list in its order, for an issue's neighbours.
    pub(super) fn listed(&self, cx: &App) -> Vec<Item> {
        if !self.repos.all() {
            let shown = self.tasks.shown(cx);
            let all = shown.in_chat.into_iter().chain(shown.rest);
            return all.map(|row| Item { row, repo: None }).collect();
        }
        let typed = self.tasks.query.read(cx).value().trim().to_string();
        let groups = self.tasks.groups(&self.repos, &typed);
        let (lines, _) = lines(&groups, !typed.is_empty());
        (lines.into_iter())
            .filter_map(|l| match l {
                Line::Issue(_, item) => Some(item),
                _ => None,
            })
            .collect()
    }

    /// Every repository's issues, each under its heading.
    fn grouped_rows(
        &mut self,
        p: &Pal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let typed = self.tasks.query.read(cx).value().trim().to_string();
        let mut groups = self.tasks.groups(&self.repos, &typed);
        let mut out: Vec<AnyElement> = vec![];
        self.tasks.heads.clear();
        if let Some(why) = same_for_all(&groups) {
            groups.retain(|g| g.repo.is_none() || g.said != Said::Failed(why.clone()));
            out.push(self.trouble(TaskSource::Github, &why, groups.is_empty(), p, cx));
        }
        let (lines, quiet) = lines(&groups, !typed.is_empty());
        if lines.is_empty() && out.is_empty() {
            let filter = self.tasks.filter;
            let text = none_text(filter, self.tasks.mine, &typed, None);
            out.push(if self.tasks.asking() {
                let text = ui::empty(t!("Asking\u{2026}"), p);
                text.px(z(12.)).into_any_element()
            } else {
                nothing(text.0, text.1, p).into_any_element()
            });
            self.tasks.row_focus.clear();
            return out;
        }
        // Where each line is among the children, and what takes the keyboard there.
        let id = |l: &Line| match l {
            Line::Head(g) => Some(format!("head-{}", groups[*g].key)),
            Line::More(g, _) => Some(format!("more-{}", groups[*g].key)),
            Line::Issue(_, item) => Some(row_id(item)),
            _ => None,
        };
        let from = out.len();
        let mut stops = vec![];
        let mut ids = std::collections::HashSet::new();
        for (n, line) in lines.iter().enumerate() {
            if let Some(id) = id(line) {
                let focus = (self.tasks.row_focus.entry(id.clone()))
                    .or_insert_with(|| cx.focus_handle().tab_stop(true));
                stops.push((from + n, focus.clone()));
                ids.insert(id);
            }
        }
        self.tasks.row_focus.retain(|id, _| ids.contains(id));
        let stops: Stops = Rc::new(stops);
        let mut stop = 0;
        for (n, line) in lines.into_iter().enumerate() {
            let el = match line {
                Line::Head(g) => {
                    self.tasks.heads.push((from + n, g));
                    let head = self.task_head(&groups[g], Some((stop, &stops)), p, cx);
                    div()
                        .when(n > 0, |d| d.pt(z(12.)))
                        .child(head)
                        .into_any_element()
                }
                Line::Issue(_, item) => {
                    let row = self.task_row(item, stop, &stops, false, p, window, cx);
                    div().pl(z(12.)).child(row).into_any_element()
                }
                Line::More(g, more) => self.more_row(&groups[g].key, more, stop, &stops, p, cx),
                Line::Failed(_, why) => line_under(plain(&why).to_string(), p)
                    .pl(z(26.))
                    .into_any_element(),
                Line::Loading(_) => bone(p).pl(z(26.)).into_any_element(),
            };
            let stopped = stops.get(stop).is_some_and(|s| s.0 == from + n);
            stop += usize::from(stopped);
            out.push(el);
        }
        if !quiet.is_empty() {
            self.tasks.heads.push((out.len(), usize::MAX));
            let text = quiet_text(quiet.len(), self.tasks.filter, self.tasks.mine);
            let line = self.quiet_line(text, p, cx);
            out.push(div().pt(z(12.)).child(line).into_any_element());
            if self.repos.quiet_open {
                out.extend(quiet.into_iter().map(|i| self.quiet_repo(i, p, cx)));
            }
        }
        self.tasks.groups = groups;
        out
    }

    /// A group's heading; without `stop` it is the one held over its rows.
    fn task_head(
        &mut self,
        g: &Group,
        stop: Option<(usize, &Stops)>,
        p: &Pal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // What is under it shows either way while there are no issues.
        let (key, open) = (g.key.clone(), g.open || !matches!(g.said, Said::Rows(_)));
        let mut h = Head {
            key: key.clone(),
            name: g.name.clone(),
            branch: g.branch.clone(),
            open,
            end: g
                .count()
                .map(IntoElement::into_any_element)
                .into_iter()
                .collect(),
            menu: g.repo,
        };
        let menu = g.repo.and_then(|i| self.head_menu(i, p, cx));
        let focus = stop.map(|(i, stops)| stops[i].1.clone());
        let el = head_row(&mut h, focus.as_ref(), p)
            .children(menu)
            .on_click({
                let key = key.clone();
                cx.listener(move |this, _, _, cx| this.fold(&key, !open, cx))
            });
        let Some((i, stops)) = stop else {
            return el.into_any_element();
        };
        let stops = stops.clone();
        el.on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
            if e.keystroke.modifiers.modified() {
                return;
            }
            match e.keystroke.key.as_str() {
                "right" if !open => this.fold(&key, true, cx),
                "left" if open => this.fold(&key, false, cx),
                k => return this.step_row(i, &stops, k, window, cx),
            }
            cx.stop_propagation();
        }))
        .into_any_element()
    }

    /// `Show 7 more`: the rest of a group's issues.
    fn more_row(
        &self,
        key: &str,
        n: usize,
        i: usize,
        stops: &Stops,
        p: &Pal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (key, mu, ring) = (key.to_string(), p.mu, p.acct);
        let (focus, stops) = (stops[i].1.clone(), stops.clone());
        div()
            .id(SharedString::from(format!("tk-more-{key}")))
            .a11y_button(more_text(n))
            .track_focus(&focus)
            .focus_visible(move |s| s.shadow(ring_shadow(ring)))
            .relative()
            .h(z(crate::tokens::ROW))
            .pl(z(24.))
            .pr(z(8.))
            .flex()
            .items_center()
            .rounded(r2())
            .text_size(z(12.))
            .text_color(p.fa)
            .cursor_pointer()
            .hover(move |s| s.text_color(mu))
            .child(crate::motion::press(r2()))
            .child(more_text(n))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tasks.whole.insert(key.clone());
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                if !e.keystroke.modifiers.modified() {
                    this.step_row(i, &stops, &e.keystroke.key, window, cx);
                }
            }))
            .into_any_element()
    }

    /// An arrow key on line `i`: the keyboard goes to the next one that takes it.
    fn step_row(
        &mut self,
        i: usize,
        stops: &Stops,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(to) = step(i, stops.len(), key) else {
            return;
        };
        let (child, focus) = &stops[to];
        self.tasks.list_scroll.scroll_to_item(*child);
        window.focus(focus, cx);
        cx.stop_propagation();
    }

    /// The heading of the issues at the top of the list, while it is scrolled away itself.
    fn stuck_task_head(&mut self, p: &Pal, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let scroll = &self.tasks.list_scroll;
        let edge = scroll.bounds().top() - scroll.offset().y;
        // The heading is at the end of its line, under the space before it.
        let h = z(crate::tokens::ROW).to_pixels(window.rem_size());
        let top = |ix: usize| {
            let b = scroll.bounds_for_item(ix)?;
            Some(f32::from(b.bottom() - h - edge))
        };
        let heads = &self.tasks.heads;
        let n = heads
            .iter()
            .rposition(|(ix, _)| top(*ix).is_some_and(|t| t < 0.))?;
        let next = heads.get(n + 1).and_then(|(ix, _)| top(*ix));
        let shift = held(top(heads[n].0)?, next, f32::from(h))?;
        let group = self.tasks.groups.get(heads[n].1)?.clone();
        let head = self.task_head(&group, None, p, cx);
        Some(
            div()
                .absolute()
                .top(px(shift))
                .left_0()
                .right_0()
                .px(z(8.))
                .bg(p.bg)
                .child(div().id("tk-stuck").child(head)),
        )
    }

    /// The list's lines, each a child of what scrolls, so the arrows can bring one into view.
    fn task_rows(
        &mut self,
        p: &Pal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let shown = self.tasks.shown(cx);
        let sources = self.tasks.shown_sources();
        let mut out: Vec<AnyElement> = vec![];
        let empty = shown.in_chat.is_empty() && shown.rest.is_empty();
        for (source, e) in &shown.errors {
            out.push(self.trouble(*source, e, empty, p, cx));
        }
        if empty {
            if shown.busy {
                out.push(
                    ui::empty(t!("Asking\u{2026}"), p)
                        .px(z(12.))
                        .into_any_element(),
                );
            } else if shown.errors.is_empty() {
                let typed = self.tasks.query.read(cx).value().trim().to_string();
                let only = (sources.first().copied())
                    .filter(|s| sources.len() == 1 && super::of_folder(*s));
                let (title, line) = none_text(self.tasks.filter, self.tasks.mine, &typed, only);
                out.push(nothing(title, line, p).into_any_element());
            }
            self.tasks.row_focus.clear();
            return out;
        }
        let heading = |text: &'static str| {
            div()
                .px(z(12.))
                .pt(z(12.))
                .pb(z(4.))
                .text_size(z(12.))
                .text_color(p.fa)
                .child(text)
                .into_any_element()
        };
        let with = shown.in_chat.len();
        let all = shown.in_chat.into_iter().chain(shown.rest);
        let rows: Vec<Item> = all.map(|row| Item { row, repo: None }).collect();
        // Where each row is among the children, and what takes the keyboard there.
        let mut at = out.len();
        let stops: Vec<(usize, FocusHandle)> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                at += usize::from(with > 0 && (i == 0 || i == with));
                let focus = (self.tasks.row_focus.entry(row_id(r)))
                    .or_insert_with(|| cx.focus_handle().tab_stop(true));
                at += 1;
                (at - 1, focus.clone())
            })
            .collect();
        let ids: std::collections::HashSet<String> = rows.iter().map(row_id).collect();
        self.tasks.row_focus.retain(|id, _| ids.contains(id));
        let stops: Stops = Rc::new(stops);
        let several = sources.len() > 1;
        for (i, r) in rows.into_iter().enumerate() {
            if with > 0 && i == 0 {
                out.push(heading(t!("In a chat")));
            }
            if with > 0 && i == with {
                out.push(heading(t!("No chat yet")));
            }
            out.push(self.task_row(r, i, &stops, several, p, window, cx));
        }
        out
    }

    /// What went wrong with a tracker, and Try again: alone in the list, or over what the
    /// others gave.
    fn trouble(
        &self,
        source: TaskSource,
        e: &str,
        alone: bool,
        p: &Pal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = if alone { Btn::Plain } else { Btn::Ghost };
        let again = ui::btn(
            format!("tk-again-{}", source.as_str()),
            t!("Try again"),
            kind,
            true,
            p,
        )
        .tab_ring(p.acct)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.choose(cx, |t| {
                t.lists.retain(|(s, _), _| *s != source);
            })
        }));
        let el = if alone {
            let title = t!("Can’t read issues from {label}", label = source.label());
            nothing(title, e.to_string(), p).child(div().mt(z(14.)).child(again))
        } else {
            div()
                .px(z(12.))
                .py(z(6.))
                .child(ui::hint(e.to_string(), true, p))
                .child(div().flex().ml(z(-11.)).child(again))
        };
        el.id(SharedString::from(format!("tk-err-{}", source.as_str())))
            .role(Role::Alert)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn task_row(
        &mut self,
        item: Item,
        i: usize,
        stops: &Stops,
        several: bool,
        p: &Pal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = row_id(&item);
        let r = item.row.clone();
        let group = SharedString::from(id.clone());
        let its = chats_of(&r, &self.tasks.chats);
        let chat = its.first().map(|c| c.state);
        let said = chat.and_then(state_word);
        let starting = (self.tasks.starting.as_ref())
            .is_some_and(|s| s.source == r.source && s.key == r.key && s.repo == item.repo);
        let focus = stops[i].1.clone();
        let keyed = focus.is_focused(window) && window.last_input_was_keyboard();
        let when = (r.updated).map(|t| super::super::history::ago(t, now_ms()));
        let (tx, mu, ring) = (p.tx, p.mu, p.acct);
        let title = div()
            .flex_1()
            .min_w(px(0.))
            .truncate()
            .text_size(z(13.))
            .line_height(z(18.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if keyed { tx } else { tx.opacity(0.86) })
            .group_hover(group.clone(), move |s| s.text_color(tx))
            .child(r.title.clone());
        let facts = div()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(z(10.))
            .whitespace_nowrap()
            .child(div().flex_none().child(r.key.clone()))
            .children(kinds(&r.labels, p))
            .children(
                self.tasks
                    .who(&r)
                    .map(|w| div().flex_none().child(w.to_string())),
            )
            .when(several, |d| {
                d.child(div().flex_none().child(r.source.label()))
            })
            .children(r.comments.filter(|n| *n > 0).map(|n| {
                div()
                    .flex_none()
                    .child(tn!(n, "{n} comment", "{n} comments"))
            }));
        let line = div()
            .mt(z(3.))
            .flex()
            .items_center()
            .gap(z(10.))
            .text_size(z(12.))
            .line_height(z(16.))
            .text_color(if keyed { mu } else { p.fa })
            .group_hover(group.clone(), move |s| s.text_color(mu))
            .child(facts)
            .children(chat.zip(said).map(|(s, word)| {
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(state_ink(s, p, cx))
                    .child(word)
            }));
        let can = self.can_start(item.repo.as_deref()).0
            && chat.is_none()
            && r.status.stage != Stage::Done;
        let free = self.tasks.starting.is_none();
        let start = (can && (free || starting)).then(|| {
            let row = item.clone();
            let (lit, press) = (p.bg.blend(p.fill2), p.tx.opacity(crate::tokens::PRESS));
            div()
                .id("tk-start-row")
                .a11y_button(t!("Start a chat for {key}", key = r.key))
                .tab_ring(ring)
                .absolute()
                .right(z(9.))
                .bottom(z(7.))
                .h(z(22.))
                .px(z(9.))
                .flex()
                .items_center()
                .rounded(r2())
                .bg(lit)
                .text_size(z(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tx)
                .cursor_pointer()
                .when(!keyed && !starting, |d| d.opacity(0.))
                .group_hover(group.clone(), |s| s.opacity(1.))
                .focus_visible(move |s| s.opacity(1.).shadow(ring_shadow(ring)))
                .child(crate::motion::glow(None, press, r2()))
                .child(if starting {
                    t!("Starting\u{2026}")
                } else {
                    t!("Start chat")
                })
                // The row under it stays shut.
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.start_from_row(&row, window, cx)
                }))
        });
        let label = match said {
            Some(word) => format!("{} {}, {}, {word}", r.key, r.title, r.status.name),
            None => format!("{} {}, {}", r.key, r.title, r.status.name),
        };
        let dens = crate::theme::density(cx);
        let ring_icon = ring_mark(r.status.stage, p, cx);
        let stops = stops.clone();
        div()
            .id(SharedString::from(id))
            .group(group)
            .role(Role::Button)
            .aria_label(label)
            .track_focus(&focus)
            .focus_visible(move |s| s.shadow(ring_shadow(ring)))
            .relative()
            .flex_none()
            .mb(z(2.))
            .min_h(z(crate::tokens::ROW2 * dens))
            .px(z(12.))
            .py(z(7. * dens))
            .flex()
            .items_center()
            .gap(z(10.))
            .rounded(r3())
            .cursor_pointer()
            .child(crate::motion::press(r3()))
            .child(div().self_start().mt(z(1.)).child(ring_icon))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(z(10.))
                            .child(title)
                            .children(when.map(|w| {
                                div()
                                    .flex_none()
                                    .text_size(z(12.))
                                    .line_height(z(18.))
                                    .text_color(p.fa)
                                    .child(w)
                            })),
                    )
                    .child(line),
            )
            .children(start)
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.modifiers.modified() {
                    return;
                }
                this.step_row(i, &stops, &e.keystroke.key, window, cx);
            }))
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_issue(item.clone(), window, cx)),
            )
            .into_any_element()
    }
}

/// An empty list's words, in its middle.
pub(super) fn nothing(
    title: impl Into<SharedString>,
    line: impl Into<SharedString>,
    p: &Pal,
) -> Div {
    div()
        .px(z(24.))
        .py(z(48.))
        .flex()
        .flex_col()
        .items_center()
        .text_center()
        .text_size(z(13.))
        .line_height(z(20.))
        .text_color(p.mu)
        .child(
            div()
                .mb(z(4.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.tx)
                .child(title.into()),
        )
        .child(line.into())
}

/// The ring before an issue: empty to do, half filled in progress, a tick when done.
pub(super) fn ring_mark(stage: Stage, p: &Pal, cx: &App) -> Div {
    let ink = match stage {
        Stage::Todo => p.fa,
        Stage::Doing => crate::theme::working(cx),
        Stage::Done => p.ok,
    };
    div().flex_none().size(z(16.)).p(z(1.)).child(
        div()
            .relative()
            .size_full()
            .rounded_full()
            .border(cpx(1.6))
            .border_color(ink)
            .flex()
            .items_center()
            .justify_center()
            .map(|d| match stage {
                Stage::Todo => d,
                Stage::Doing => d.child(div().ml(z(3.)).w(z(3.)).h(z(6.)).rounded_r(z(3.)).bg(ink)),
                Stage::Done => d.children(crate::icons::named("Check", z(9.), ink)),
            }),
    )
}

/// The labels, each with a dot: red for a bug, blue for something new.
pub(super) fn kinds(list: &[String], p: &Pal) -> Vec<Div> {
    list.iter()
        .map(|l| {
            let ink = match l.to_lowercase().as_str() {
                "bug" => p.err,
                "enhancement" | "feature" => p.cy,
                _ => p.fa,
            };
            div()
                .flex_none()
                .max_w_full()
                .flex()
                .items_center()
                .gap(z(5.))
                .child(div().flex_none().size(z(6.)).rounded_full().bg(ink))
                .child(div().min_w(px(0.)).truncate().child(l.clone()))
        })
        .collect()
}

/// One of the list's choices: the current row's word, opening the rest.
fn task_chip(
    id: &'static str,
    label: &'static str,
    rows: Vec<(String, bool, Pick)>,
    p: &Pal,
    cx: &mut Context<ChangesPanel>,
) -> AnyElement {
    let now = rows.iter().find(|r| r.1).or(rows.first());
    let word = now.map_or(String::new(), |r| r.0.clone());
    let this = cx.entity().downgrade();
    ui::chip(id, word, label, p, move |at, keys, _, cx| {
        let picks: Vec<Pick> = rows.iter().map(|r| r.2.clone()).collect();
        let me = this.clone();
        let choice = crate::shell::Choice {
            label,
            items: rows.iter().map(|r| (r.0.clone(), None, r.1)).collect(),
            run: Box::new(move |i, _, cx| {
                let _ = me.update(cx, |this, cx| (picks[i])(this, cx));
            }),
        };
        let _ = this.update(cx, |this, cx| this.offer(choice, at, keys, cx));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use beekumi_tasks::Fail;
    use core::prelude::v1::test;

    #[test]
    fn a_folder_off_github_is_silent_only_beside_other_sources() {
        let said = |s: &str| nothing_on_github(&Fail::Said(s.into()).say(TaskSource::Github));
        assert!(said(gh_note(GhState::NotGithub).unwrap()));
        assert!(nothing_on_github(gh_note(GhState::OtherHost).unwrap()));
        assert!(said("This repository has no remote."));
        assert!(!said(gh_note(GhState::SignedOut).unwrap()));
        assert!(!said("HTTP 502"));
    }

    #[test]
    fn an_empty_list_says_what_is_empty() {
        let title = |f, mine, typed: &str, github: bool| {
            none_text(f, mine, typed, github.then_some(TaskSource::Github)).0
        };
        assert_eq!(title(Filter::Open, false, "", true), "No open issues");
        assert_eq!(
            title(Filter::Doing, false, "", false),
            "Nothing in progress"
        );
        assert_eq!(title(Filter::Done, false, "", true), "Nothing done yet");
        assert_eq!(
            title(Filter::Open, true, "", true),
            "Nothing assigned to you"
        );
        // Neither a search nor Mine is why GitHub has nothing in progress.
        for (mine, typed) in [(false, ""), (true, ""), (false, "x")] {
            assert!(title(Filter::Doing, mine, typed, true).contains("GitHub has no"));
        }
        let (t, line) = none_text(Filter::Done, true, "log in", None);
        assert_eq!(t, "No matches");
        assert!(line.contains("log in"));
    }

    #[test]
    fn arrows_stop_at_the_ends() {
        assert_eq!(step(0, 3, "down"), Some(1));
        assert_eq!(step(2, 3, "down"), None);
        assert_eq!(step(0, 3, "up"), None);
        assert_eq!(step(2, 3, "home"), Some(0));
        assert_eq!(step(0, 3, "end"), Some(2));
        assert_eq!(step(0, 3, "a"), None);
    }
}
