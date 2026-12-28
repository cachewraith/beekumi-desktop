//! One issue as a page over the Tasks list (#303): Back and its neighbours at the top, its text
//! and comments, and a bar that stays at the bottom with what can be done: start a chat, or go
//! to the one it has.

use beekumi_i18n::{t, tn};

use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use beekumi_tasks::{branch, chats_of, checklist, ChatState, Comment, Row, Task as Issue};

use super::super::ui::{self, z, Btn, Pal};
use super::super::{now_ms, ChangesPanel};
use super::list::{kinds, nothing, ring_mark};
use super::{state_ink, Item, Slot};
use crate::a11y::A11y as _;
use crate::page::Btn as Kind;
use crate::tokens::r2;

impl ChangesPanel {
    pub(super) fn task_page(&mut self, item: &Item, p: &Pal, cx: &mut Context<Self>) -> Div {
        let (row, repo) = (&item.row, item.repo.as_deref());
        let issue = self.tasks.issue.value.clone();
        // The list's row until the issue is read, and its time after that: GitHub's page of an
        // issue doesn't ask for it.
        let mut now = match &issue {
            Some(Ok(t)) => t.row.clone(),
            _ => row.clone(),
        };
        now.updated = now.updated.or(row.updated);
        now.asked = row.asked.clone();
        if now.url.is_empty() {
            now.url = row.url.clone();
        }
        let head = self.page_bar(&now, repo, p, cx);
        let body = match &issue {
            None => bones(p),
            Some(Err(e)) => nothing(t!("Can’t read {key}", key = now.key.clone()), e.clone(), p)
                .id("tk-issue-err")
                .role(Role::Alert)
                .child(
                    div().mt(z(14.)).child(
                        ui::btn("tk-issue-again", t!("Try again"), Btn::Plain, true, p)
                            .tab_ring(p.acct)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose(cx, |t| t.issue = Slot::default())
                            })),
                    ),
                )
                .into_any_element(),
            Some(Ok(t)) => self.issue_text(t, p, cx),
        };
        let read = issue.and_then(Result::ok);
        let author = (read.as_ref().map(|t| &t.author))
            .filter(|a| !a.is_empty())
            .unwrap_or(&now.who)
            .clone();
        let done = read.as_ref().and_then(|t| {
            checklist(
                std::iter::once(&t.body)
                    .chain(t.comments.iter().map(|c| &c.body))
                    .map(|s| s.as_str()),
            )
        });
        let content = div()
            .px(z(20.))
            .pt(z(6.))
            .pb(z(28.))
            .child(
                div()
                    .mb(z(8.))
                    .text_size(z(16.))
                    .line_height(z(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(now.title.clone()),
            )
            .child(facts(&now, author, p, cx))
            .children(done.map(|(done, all)| progress(done, all, p)))
            .child(div().mt(z(16.)).child(body));
        let bar = self.start_bar(&now, repo, read, p, cx);
        div()
            .track_focus(&self.tasks.page_focus)
            .flex()
            .flex_col()
            .child(head)
            .child(
                div()
                    .id("tk-issue")
                    .role(Role::Group)
                    .aria_label(format!("{} {}", now.key, now.title))
                    .track_scroll(&self.tasks.page_scroll)
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(content),
            )
            .children(bar)
    }

    /// Back, the issue before, the next one, and its page on the web.
    fn page_bar(&mut self, row: &Row, repo: Option<&str>, p: &Pal, cx: &mut Context<Self>) -> Div {
        let all = self.listed(cx);
        let at = (all.iter()).position(|i| {
            (i.row.source, i.repo.as_deref()) == (row.source, repo) && i.row.key == row.key
        });
        let before = at.and_then(|i| i.checked_sub(1)).map(|i| all[i].clone());
        let next = at.and_then(|i| all.get(i + 1)).cloned();
        let go = |id: &'static str, icon: &str, label: &'static str, to: Option<Item>| {
            // Also at the end of the list, where it is dim: it may have the keyboard.
            let d = ui::icon_btn(id, icon, label, to.is_some(), p).tab_ring(p.acct);
            d.when_some(to, |d, to| {
                d.on_click(
                    cx.listener(move |this, _, window, cx| this.open_issue(to.clone(), window, cx)),
                )
            })
        };
        let up = go("tk-before", "ArrowUp", t!("Issue before"), before);
        let down = go("tk-next", "ArrowDown", t!("Next issue"), next);
        let url = row.url.clone();
        let (tx, mu) = (p.tx, p.mu);
        div()
            .flex_none()
            .h(z(36.))
            .px(z(8.))
            .flex()
            .items_center()
            .gap(z(2.))
            .child(
                div()
                    .id("tk-back")
                    .child(crate::motion::press(r2()))
                    .a11y_button(t!("Back to the list"))
                    .tab_ring(p.acct)
                    .h(z(crate::tokens::CTL))
                    .pl(z(6.))
                    .pr(z(10.))
                    .flex()
                    .items_center()
                    .gap(z(6.))
                    .rounded(r2())
                    .text_size(z(13.))
                    .text_color(mu)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(tx))
                    .child(ui::icon("Back", false, mu))
                    .child(t!("Tasks"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_issue(window, cx))),
            )
            .child(div().flex_1())
            .child(up)
            .child(down)
            .when(!url.is_empty(), |d| {
                let label = t!("Open on {label}", label = row.source.label());
                d.child(
                    ui::icon_btn("tk-open", "External", label, true, p)
                        .tab_ring(p.acct)
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
            })
    }

    /// Someone's Markdown, its headings no larger than its text: the title is the issue's.
    fn words(&mut self, text: &str, cx: &mut Context<Self>) -> TextView {
        let style = TextViewStyle {
            highlight_theme: cx.theme().highlight_theme.clone(),
            ..Default::default()
        };
        self.md(text, cx)
            .style(style.heading_font_size(|_, _| crate::tokens::cpx(13.)))
    }

    /// The description and the comments.
    fn issue_text(&mut self, t: &Issue, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let text = |d: Div| d.text_size(z(13.)).line_height(z(20.));
        let desc = if t.body.trim().is_empty() {
            ui::hint(t!("No description."), false, p).into_any_element()
        } else {
            text(div())
                .child(self.words(&t.body, cx))
                .into_any_element()
        };
        let n = t.comments.len();
        let comments: Vec<Div> = (t.comments.iter().enumerate())
            .map(|(i, c)| {
                let body = (!c.body.trim().is_empty()).then(|| self.words(&c.body, cx));
                div()
                    .child(comment_head(i, c, p))
                    .child(text(div()).children(body))
            })
            .collect();
        div()
            .child(desc)
            .child(
                div()
                    .mt(z(28.))
                    .pt(z(16.))
                    .border_t_1()
                    .border_color(p.hair)
                    .child(
                        div()
                            .text_size(z(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if n == 0 {
                                t!("No comments yet").to_string()
                            } else {
                                tn!(n, "{n} comment", "{n} comments")
                            }),
                    )
                    .children(comments),
            )
            .into_any_element()
    }

    /// The bar that stays: Start a chat, and On a new branch in a git folder; for an issue with
    /// a chat what that does, and Open chat.
    fn start_bar(
        &mut self,
        row: &Row,
        repo: Option<&str>,
        read: Option<Issue>,
        p: &Pal,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let its = chats_of(row, &self.tasks.chats);
        let (here, git) = self.can_start(repo);
        let bar = div()
            .flex_none()
            .px(z(12.))
            .py(z(10.))
            .border_t_1()
            .border_color(p.hair)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(z(8.));
        if let Some(first) = its.first() {
            let ink = state_ink(first.state, p, cx);
            let said = match (its.len(), first.state) {
                (1, ChatState::NeedsYou) => t!("Its chat needs you").to_string(),
                (1, ChatState::Working) => t!("A chat is working on this").to_string(),
                (1, ChatState::Idle) => t!("It has a chat").to_string(),
                (n, ChatState::NeedsYou) => {
                    tn!(n, "{n} chat, one needs you", "{n} chats, one needs you")
                }
                (n, ChatState::Working) => {
                    tn!(n, "{n} chat, one is working", "{n} chats, one is working")
                }
                (n, ChatState::Idle) => tn!(n, "{n} chat", "{n} chats"),
            };
            let row = row.clone();
            return Some(
                bar.flex_nowrap()
                    .child(dot(first.state, ink))
                    .child(div().flex_1().min_w(px(0.)).text_size(z(13.)).child(said))
                    .child(
                        ui::bar_btn("tk-chat", t!("Open chat"), None, Kind::Primary, true, p)
                            .tab_ring(p.acct)
                            .on_click(cx.listener(move |this, e, window, cx| {
                                this.open_chat(&row, e, window, cx)
                            })),
                    ),
            );
        }
        if !here {
            return None;
        }
        let pane = self.pane.as_ref()?.id.clone();
        let repo = repo.map(String::from);
        let at = self.tasks.starting.clone();
        // Until its words are read there is nothing to put in the box.
        let read = read.filter(|_| at.is_none());
        let start = |id: &'static str, label: &'static str, icon: &str, kind: Kind, on: bool| {
            ui::bar_btn(id, label, Some(icon), kind, read.is_some(), p)
                .flex_auto()
                .when_some(read.clone(), |d, t| {
                    let (pane, repo) = (pane.clone(), repo.clone());
                    d.tab_ring(p.acct)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_chat(pane.clone(), &t, repo.clone(), on, window, cx)
                        }))
                })
        };
        let making = at.is_some_and(|s| s.branch);
        let chat = start("tk-start", t!("Start a chat"), "Chat", Kind::Primary, false).tooltip(
            |window, cx| {
                crate::tooltip::tip(t!(
                    "A new chat in this project with the issue in its box, not sent"
                ))
                .build(window, cx)
            },
        );
        let (name, shell) = (branch(row), self.shell.clone());
        let on_branch = git.then(|| {
            let label = if making {
                t!("Making a worktree\u{2026}")
            } else {
                t!("On a new branch")
            };
            start("tk-branch", label, "Branch", Kind::Plain, true).tooltip(move |window, cx| {
                let shell = shell.as_ref().and_then(WeakEntity::upgrade);
                let name = shell.map_or(name.clone(), |s| s.read(cx).task_branch(&name));
                crate::tooltip::tip(t!("In a git worktree, on {branch}", branch = name))
                    .build(window, cx)
            })
        });
        let error = self.tasks.start_error.clone();
        Some(
            bar.children(error.map(|e| {
                div()
                    .id("tk-start-err")
                    .role(Role::Alert)
                    .w_full()
                    .child(ui::hint(e, true, p))
            }))
            .child(chat)
            .children(on_branch),
        )
    }
}

/// The status in its tracker's words, the key, the labels, who wrote it and when.
fn facts(r: &Row, author: String, p: &Pal, cx: &App) -> Div {
    let when = r.updated.map(|t| super::super::history::ago(t, now_ms()));
    let last: Vec<String> = [Some(author), when]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(z(12.))
        .gap_y(z(4.))
        .text_size(z(12.))
        .text_color(p.mu)
        .child(
            div()
                .flex()
                .items_center()
                .gap(z(6.))
                .child(ring_mark(r.status.stage, p, cx))
                .child(r.status.name.clone()),
        )
        .child(r.key.clone())
        .children(kinds(&r.labels, p))
        .when(!last.is_empty(), |d| d.child(last.join(" \u{b7} ")))
}

/// How much of the issue's checklist is done.
fn progress(done: usize, all: usize, p: &Pal) -> Div {
    let track = div()
        .flex_1()
        .h(z(4.))
        .rounded(z(4.))
        .overflow_hidden()
        .bg(p.fill2)
        .child(
            div()
                .h_full()
                .w(relative(done as f32 / all as f32))
                .rounded(z(4.))
                .bg(p.ok),
        );
    div()
        .mt(z(16.))
        .flex()
        .items_center()
        .gap(z(10.))
        .text_size(z(12.))
        .text_color(p.mu)
        .child(track)
        .child(t!("{done} of {all} done", done = done, all = all))
}

/// Who wrote a comment and when.
fn comment_head(i: usize, c: &Comment, p: &Pal) -> Div {
    let who = if c.author.is_empty() {
        t!("someone").to_string()
    } else {
        c.author.clone()
    };
    let letter: String = who.chars().take(1).flat_map(char::to_uppercase).collect();
    div()
        .mt(z(14.))
        .mb(z(8.))
        .flex()
        .items_center()
        .gap(z(8.))
        .text_size(z(12.))
        .text_color(p.fa)
        .child(
            div()
                .flex_none()
                .size(z(20.))
                .rounded_full()
                .bg(p.fill2)
                .flex()
                .items_center()
                .justify_center()
                .text_size(z(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.tx)
                .child(letter),
        )
        .child(
            div()
                .min_w(px(0.))
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.tx)
                .child(who),
        )
        .children(c.at.map(|at| {
            let tip = SharedString::from(super::super::review::full_time(at));
            div()
                .id(SharedString::from(format!("tk-com-{i}")))
                .flex_none()
                .tooltip(move |window, cx| crate::tooltip::tip(tip.clone()).build(window, cx))
                .child(super::super::history::ago(at, now_ms()))
        }))
}

/// A chat's state as a dot; the one of a chat at work beats.
fn dot(state: ChatState, ink: Hsla) -> AnyElement {
    let d = div().flex_none().size(z(8.)).rounded_full().bg(ink);
    if state != ChatState::Working {
        return d.into_any_element();
    }
    crate::motion::looping(
        d,
        "tk-dot",
        1800,
        0.,
        |t| (t * std::f32::consts::PI).sin(),
        move |d, t| {
            d.shadow(vec![BoxShadow {
                color: ink.opacity(0.22),
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: crate::tokens::cpx(4. * t),
                inset: false,
            }])
        },
    )
}

/// Grey lines where the text will be.
fn bones(p: &Pal) -> AnyElement {
    let lines = [0.94, 1., 0.72, 0.88, 0.46].map(|w| {
        div()
            .mb(z(10.))
            .h(z(12.))
            .w(relative(w))
            .rounded(z(6.))
            .bg(p.fill2)
    });
    let all = div()
        .id("tk-loading")
        .role(Role::Status)
        .aria_label(t!("Loading\u{2026}"))
        .children(lines);
    crate::motion::looping(
        all,
        "tk-bones",
        1400,
        0.,
        |t| (t * std::f32::consts::PI).sin(),
        |d, t| d.opacity(1. - 0.55 * t),
    )
}
