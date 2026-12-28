//! The Changes panel's Tasks tab (#276, #303): the issues of the folder's repository (GitHub's
//! through the user's `gh`, or its Gitea server's: `crate::forge`), Linear and Jira in one list
//! (`tasks/list.rs`), the ones a chat has first; and one issue with its comments as a page over
//! the list (`tasks/page.rs`). A chat is started from either, here or on a branch of its own,
//! the issue in its box and never sent. A tracker is asked only while the tab is open, when the
//! choice changes, and on Refresh; never because a chat's state changed.
//! The clients and the common model are `beekumi-tasks`; Settings → Integrations
//! (`integrations_row.rs`) connects them.
//!
//! Titles, descriptions and comments are other people's words: shown, never acted on. Links
//! open in the browser.

use beekumi_i18n::t;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use beekumi_core::task_link::{TaskScope, TaskSource};
use beekumi_tasks::{
    branch, chats_of, prompt, ChatState, Connection, Fail, Filter, Integrations, IssueChat, Query,
    Row, Task as Issue,
};

use super::repos::Reader;
use super::ui::{z, Pal};
use super::ChangesPanel;
use crate::shell::tasks::TaskChat;

mod list;
mod page;
mod repos;

use repos::{Item, EACH};

/// Typing in the search asks Linear and Jira once it has rested this long.
const REST: Duration = Duration::from_millis(400);

/// How often Settings → Integrations changed the connections: the list reads them again.
#[derive(Default)]
pub struct Connected(pub u64);
impl Global for Connected {}

/// An answer that stays on screen while a newer one loads.
struct Slot<T> {
    key: String,
    busy: bool,
    value: Option<T>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Slot {
            key: String::new(),
            busy: false,
            value: None,
        }
    }
}

pub struct Tasks {
    /// Where the folder's own issues are, once that is known: GitHub or Gitea. On All `EACH`.
    repo: Option<TaskSource>,
    /// Linear and Jira.
    connections: Slot<Vec<Connection>>,
    /// By source, and on All by repository.
    lists: HashMap<ListOf, Slot<Result<Vec<Row>, String>>>,
    /// Stops asking the repositories one after another (`repos.rs`).
    round: Option<Arc<AtomicBool>>,
    /// The groups that show all their issues.
    whole: HashSet<String>,
    /// The groups drawn, and where their headings are among the list's children; the quiet
    /// line has no group.
    groups: Vec<repos::Group>,
    heads: Vec<(usize, usize)>,
    scopes: HashMap<TaskSource, Slot<Result<Vec<TaskScope>, String>>>,
    issue: Slot<Result<Issue, String>>,
    /// None: every source.
    source: Option<TaskSource>,
    filter: Filter,
    mine: bool,
    query: Entity<InputState>,
    /// The search as the trackers were asked it.
    asked: String,
    rest: Option<Task<()>>,
    /// The chats with an issue, as the window last said.
    chats: Vec<IssueChat>,
    /// The issue's page is open; what it shows, also while it slides out.
    open: bool,
    page: Option<Item>,
    slid: Option<Instant>,
    /// A chat is on its way: its issue is being read, or its worktree made.
    starting: Option<Starting>,
    start_error: Option<String>,
    /// Kept while the page is open, for Back.
    list_scroll: ScrollHandle,
    row_focus: HashMap<String, FocusHandle>,
    page_scroll: ScrollHandle,
    page_focus: FocusHandle,
}

#[derive(Clone, PartialEq)]
struct Starting {
    source: TaskSource,
    key: String,
    repo: Option<String>,
    branch: bool,
}

/// A list a tracker gave: its own, or that of one repository of several, by name.
type ListOf = (TaskSource, Option<String>);

/// An issue's row in the list, by its tracker, repository and key.
fn row_id(i: &Item) -> String {
    let repo = i.repo.as_deref().unwrap_or_default();
    format!("tk-{}-{repo}-{}", i.row.source.as_str(), i.row.key)
}

/// Whether `source` is asked about the folder's repository.
pub(super) fn of_folder(source: TaskSource) -> bool {
    matches!(source, TaskSource::Github | TaskSource::Gitea)
}

/// One issue with its comments, or why it can't be read.
fn read_issue(
    source: TaskSource,
    key: &str,
    (reader, cwd): &(Reader, PathBuf),
) -> Result<Issue, String> {
    if of_folder(source) {
        return crate::forge::issues(&reader.git()?, cwd, |t| t.task(key));
    }
    let open = Integrations::open().service(source);
    open.and_then(|s| s.task(key))
        .map_err(|f: Fail| f.say(source))
}

impl Tasks {
    pub fn new(window: &mut Window, cx: &mut Context<ChangesPanel>) -> (Tasks, Vec<Subscription>) {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search issues")));
        let sub = cx.subscribe(&query, |this: &mut ChangesPanel, _, e: &InputEvent, cx| {
            if let InputEvent::Change = e {
                this.search_changed(cx);
            }
        });
        let tasks = Tasks {
            repo: None,
            connections: Slot::default(),
            lists: HashMap::new(),
            round: None,
            whole: HashSet::new(),
            groups: vec![],
            heads: vec![],
            scopes: HashMap::new(),
            issue: Slot::default(),
            source: None,
            filter: Filter::Open,
            mine: false,
            query,
            asked: String::new(),
            rest: None,
            chats: vec![],
            open: false,
            page: None,
            slid: None,
            starting: None,
            start_error: None,
            list_scroll: ScrollHandle::new(),
            row_focus: HashMap::new(),
            page_scroll: ScrollHandle::new(),
            page_focus: cx.focus_handle(),
        };
        (tasks, vec![sub])
    }

    /// Another folder: its issues, and its project's team. The choices stay.
    pub fn reset(&mut self) {
        self.repo = None;
        self.lists.clear();
        self.whole.clear();
        self.issue = Slot::default();
        self.open = false;
        self.page = None;
        self.slid = None;
        self.start_error = None;
        self.list_scroll.set_offset(Point::default());
    }

    /// Another repository of the same folder: what the last one's place said is not of this one.
    pub(super) fn elsewhere(&mut self) {
        self.repo = None;
        self.lists
            .retain(|(s, repo), _| repo.is_some() || !of_folder(*s));
        let its = |i: &Item| i.repo.is_none() && of_folder(i.row.source);
        if self.page.as_ref().is_some_and(its) {
            self.open = false;
            self.page = None;
            self.slid = None;
        }
    }

    /// Refresh or another choice: why a chat didn't start is over with.
    pub(super) fn forget_error(&mut self) {
        self.start_error = None;
    }

    /// How far the page is in (0–1), and whether it is still moving.
    fn slide(&self) -> (f32, bool) {
        let base = if self.open { 200 } else { crate::tokens::MID };
        let ran = (self.slid.zip(crate::motion::ms(base)))
            .map_or(1., |(at, d)| at.elapsed().as_secs_f32() / d.as_secs_f32())
            .min(1.);
        let t = crate::motion::ui_ease()(ran);
        (if self.open { t } else { 1. - t }, ran < 1.)
    }

    fn connected(&self) -> &[Connection] {
        self.connections.value.as_deref().unwrap_or(&[])
    }

    /// A choice of a source that isn't there any more is let go; that of the folder's own
    /// repository is of the next one's too.
    fn check_source(&mut self) {
        if self.source.is_some_and(of_folder) {
            self.source = self.repo.or(self.source);
        }
        if self.repo.is_some() && self.source.is_some_and(|s| !self.sources().contains(&s)) {
            self.source = None;
        }
    }

    /// The folder's repository first, then what is connected.
    fn sources(&self) -> Vec<TaskSource> {
        let own = self.repo.or(self.source.filter(|s| of_folder(*s)));
        std::iter::once(own.unwrap_or(TaskSource::Github))
            .chain(self.connected().iter().map(|c| c.source))
            .collect()
    }

    fn shown_sources(&self) -> Vec<TaskSource> {
        self.sources()
            .into_iter()
            .filter(|s| self.source.is_none_or(|only| only == *s))
            .collect()
    }
}

/// Starts `job` for `key` unless `slot` has or awaits it; what it showed stays till then.
fn fetch<T: Send + 'static>(
    this: &mut ChangesPanel,
    key: String,
    slot: impl Fn(&mut Tasks) -> &mut Slot<T> + 'static,
    job: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(&mut ChangesPanel, &mut Context<ChangesPanel>) + 'static,
    cx: &mut Context<ChangesPanel>,
) {
    let s = slot(&mut this.tasks);
    if s.key == key {
        return;
    }
    s.key = key.clone();
    s.busy = true;
    cx.spawn(async move |this, cx| {
        let v = cx.background_spawn(async move { job() }).await;
        let _ = this.update(cx, |this, cx| {
            let s = slot(&mut this.tasks);
            if s.key == key {
                s.busy = false;
                s.value = Some(v);
                then(this, cx);
                cx.notify();
            }
        });
    })
    .detach();
}

impl ChangesPanel {
    pub(super) fn ensure_tasks(&mut self, cx: &mut Context<Self>) {
        self.ensure_place(cx);
        // Another chat of the same folder: what is known of it stays till it is asked again.
        let repo = if self.repos.all() {
            Some(EACH)
        } else {
            self.place().map(|p| p.source)
        };
        if repo.is_some() && self.tasks.repo != repo {
            self.tasks.repo = repo;
            self.tasks.check_source();
        }
        let made = cx.try_global::<Connected>().map_or(0, |c| c.0);
        let key = format!("{made}:{}", self.nonce);
        fetch(
            self,
            key,
            |t| &mut t.connections,
            || {
                let mut all = Integrations::open().connections();
                all.retain(|c| !of_folder(c.source));
                all
            },
            |this, cx| {
                this.tasks.check_source();
                this.ensure_tasks(cx)
            },
            cx,
        );
        if let Some(item) = self.tasks.page.clone().filter(|_| self.tasks.open) {
            return self.ensure_issue(item, made, cx);
        }
        if self.tasks.connections.value.is_none() || self.tasks.repo.is_none() {
            return;
        }
        for source in self.tasks.shown_sources() {
            let (github, own) = (source == TaskSource::Github, of_folder(source));
            let q = Query {
                // GitHub's rows are searched here, as they were typed.
                text: if github {
                    String::new()
                } else {
                    self.tasks.asked.clone()
                },
                filter: self.tasks.filter,
                mine: self.tasks.mine,
                scope: self.scope_of(source).map(|s| s.id),
            };
            if own && self.repos.all() {
                self.ask_every_repo(&q, made, cx);
                continue;
            }
            let place = if own {
                self.cwd.display().to_string()
            } else {
                String::new()
            };
            let key = format!("{place}:{made}:{}:{q:?}", self.nonce);
            let (reader, cwd) = (self.reader(), self.cwd.clone());
            fetch(
                self,
                key,
                move |t| t.lists.entry((source, None)).or_default(),
                move || {
                    if own {
                        return crate::forge::issues(&reader.git()?, &cwd, |t| t.list(&q));
                    }
                    let open = Integrations::open().service(source);
                    open.and_then(|s| s.list(&q)).map_err(|f| f.say(source))
                },
                |_, _| {},
                cx,
            );
        }
        if let Some(source) = self.tasks.source.filter(|s| !of_folder(*s)) {
            fetch(
                self,
                format!("{made}:{}", self.nonce),
                move |t| t.scopes.entry(source).or_default(),
                move || {
                    Integrations::open()
                        .service(source)
                        .and_then(|s| s.scopes())
                        .map_err(|f| f.say(source))
                },
                |_, _| {},
                cx,
            );
        }
    }

    fn ensure_issue(&mut self, item: Item, made: u64, cx: &mut Context<Self>) {
        let (source, key) = (item.row.source, item.row.key);
        let at = self.home_of(item.repo.as_deref());
        let stamp = format!("{made}:{}:{source:?}:{key}:{}", self.nonce, at.1.display());
        fetch(
            self,
            stamp,
            |t| &mut t.issue,
            move || read_issue(source, &key, &at),
            |_, _| {},
            cx,
        );
    }

    /// This project's team or project in `source`.
    fn scope_of(&self, source: TaskSource) -> Option<TaskScope> {
        let scopes = &self.pane.as_ref()?.scopes;
        scopes.iter().find(|s| s.source == source).cloned()
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.tasks.rest = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |this, cx| {
                this.tasks.asked = this.tasks.query.read(cx).value().trim().to_string();
                this.ensure_loads(cx);
                cx.notify();
            });
        }));
    }

    /// A choice in the bar changed.
    fn choose(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Tasks)) {
        self.tasks.forget_error();
        f(&mut self.tasks);
        self.ensure_loads(cx);
        cx.notify();
    }

    /// The chats that have an issue and what they do now. Only drawn from: no tracker is asked.
    pub fn set_issue_chats(&mut self, chats: Vec<IssueChat>, cx: &mut Context<Self>) {
        if self.tasks.chats != chats {
            self.tasks.chats = chats;
            cx.notify();
        }
    }

    pub(super) fn tasks_body(
        &mut self,
        p: &Pal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Connected or disconnected in Settings since: every part has its key, so this is
        // nothing when nothing changed.
        self.ensure_tasks(cx);
        let (t, moving) = self.tasks.slide();
        let page = (self.tasks.page.clone())
            .filter(|_| self.tasks.open || t > 0.)
            .map(|item| self.task_page(&item, p, cx));
        let list = (!self.tasks.open || t < 1.).then(|| self.task_list(p, window, cx));
        let layer = |child: Div, x: f32, t: f32| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(z(x))
                .w_full()
                .flex()
                .opacity(t)
                .child(child.size_full())
        };
        let open = self.tasks.open;
        div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .children(list.map(|l| layer(l, -12. * t, 1. - t)))
            .children(page.map(|l| layer(l, 24. * (1. - t), t).when(open, |d| d.occlude())))
            .child(crate::motion::keep_ticking_while(moving))
            .into_any_element()
    }

    /// An issue's page, from the list or from the one beside it.
    fn open_issue(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tasks.open {
            self.tasks.slid = Some(Instant::now());
            // From a neighbour the keyboard stays on Next or Before.
            window.focus(&self.tasks.page_focus, cx);
        }
        self.tasks.page_scroll.set_offset(Point::default());
        self.choose(cx, |t| {
            t.open = true;
            t.page = Some(item);
            t.issue = Slot::default();
        });
    }

    /// Back to the list, where it was, the keyboard on the issue's row.
    fn close_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.tasks.page.as_ref().map(row_id);
        if let Some(focus) = row.and_then(|id| self.tasks.row_focus.get(&id)) {
            window.focus(focus, cx);
        }
        self.choose(cx, |t| {
            t.open = false;
            t.slid = Some(Instant::now());
        });
    }

    /// Esc: Back, when an issue's page has the keyboard.
    pub fn leave_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let here = self.tab == super::Tab::Tasks
            && self.tasks.open
            && self.tasks.page_focus.contains_focused(window, cx);
        if here {
            self.close_issue(window, cx);
        }
        here
    }

    /// Whether a chat can be started from here, and whether also on a branch of its own: that
    /// needs a repository, the issue's own or the one the panel is on.
    fn can_start(&self, repo: Option<&str>) -> (bool, bool) {
        let here = self.pane.as_ref().is_some_and(|p| !p.remote);
        let git = repo.is_some() || self.loaded && self.status.repo;
        (here, here && git)
    }

    /// The folder a chat about the issue starts in; None: the pane's own.
    fn chat_dir(&self, repo: Option<&str>) -> Option<PathBuf> {
        (repo.is_some() || self.found().is_some()).then(|| self.home_of(repo).1)
    }

    /// Start chat on a row: the issue's words are read first, for the message box.
    fn start_from_row(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.pane.as_ref().map(|p| p.id.clone()) else {
            return;
        };
        if self.tasks.starting.is_some() {
            return;
        }
        let (source, key, repo) = (item.row.source, item.row.key.clone(), item.repo.clone());
        let at = self.home_of(repo.as_deref());
        self.tasks.starting = Some(Starting {
            source,
            key: key.clone(),
            repo: repo.clone(),
            branch: false,
        });
        self.tasks.start_error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let asked = key.clone();
            let got = cx
                .background_spawn(async move { read_issue(source, &asked, &at) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match got {
                Ok(t) => this.start_chat(pane, &t, repo, false, window, cx),
                Err(e) => {
                    this.tasks.starting = None;
                    this.tasks.start_error = Some(format!("{key}: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A chat in `pane`'s project with the issue in its box, not sent, in the issue's
    /// repository `repo`; with `on_branch` in a worktree named after the issue.
    fn start_chat(
        &mut self,
        pane: String,
        t: &Issue,
        repo: Option<String>,
        on_branch: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat = TaskChat {
            prompt: prompt(t),
            link: t.row.link(),
            branch: on_branch.then(|| branch(&t.row)),
            dir: self.chat_dir(repo.as_deref()),
        };
        let (source, key) = (t.row.source, t.row.key.clone());
        self.tasks.starting = Some(Starting {
            source,
            key: key.clone(),
            repo,
            branch: on_branch,
        });
        self.tasks.start_error = None;
        cx.notify();
        let me = cx.entity().downgrade();
        self.with_shell_window(window, cx, move |s, window, cx| {
            s.start_task_chat(&pane, chat, window, cx, move |err, cx| {
                let _ = me.update(cx, |this, cx| {
                    this.tasks.starting = None;
                    // The list, or another issue, may be on screen by now: say whose it is.
                    let here = (this.tasks.page.as_ref()).is_some_and(|i| {
                        this.tasks.open && i.row.source == source && i.row.key == key
                    });
                    this.tasks.start_error =
                        err.map(|e| if here { e } else { format!("{key}: {e}") });
                    cx.notify();
                });
            });
        });
    }

    /// Goes to the issue's chat, or offers them when it has several.
    fn open_chat(
        &mut self,
        row: &Row,
        e: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let its = chats_of(row, &self.tasks.chats);
        let panes: Vec<String> = its.iter().map(|c| c.pane.clone()).collect();
        if let [pane] = &panes[..] {
            let pane = pane.clone();
            return self.with_shell_window(window, cx, move |s, window, cx| {
                s.open_issue_chat(&pane, window, cx)
            });
        }
        let items = its
            .iter()
            .map(|c| {
                (
                    c.title.clone(),
                    state_word(c.state).map(String::from),
                    false,
                )
            })
            .collect();
        let shell = self.shell.clone();
        let choice = crate::shell::Choice {
            label: t!("Open chat"),
            items,
            run: Box::new(move |i, window, cx| {
                let Some(shell) = shell.as_ref().and_then(WeakEntity::upgrade) else {
                    return;
                };
                shell.update(cx, |s, cx| s.open_issue_chat(&panes[i], window, cx));
            }),
        };
        let (at, keys) = (e.position(), e.is_keyboard());
        self.with_shell(cx, move |s, cx| s.offer(choice, at, keys, cx));
    }
}

/// What a chat with an issue is doing, in a word; nothing for one at rest.
fn state_word(s: ChatState) -> Option<&'static str> {
    match s {
        ChatState::NeedsYou => Some(t!("Needs you")),
        ChatState::Working => Some(t!("Working")),
        ChatState::Idle => None,
    }
}

fn state_ink(s: ChatState, p: &Pal, cx: &App) -> Hsla {
    match s {
        ChatState::NeedsYou => p.warn,
        ChatState::Working => crate::theme::working(cx),
        ChatState::Idle => p.fa,
    }
}
