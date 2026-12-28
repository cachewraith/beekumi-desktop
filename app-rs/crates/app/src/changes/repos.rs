//! A folder that is no repository but has some directly inside (#308): which there are, which
//! one the panel shows, and what each says about itself. "The pane's folder" (`folder`) and
//! "where git runs" (`cwd`) are two things here: with one repository chosen, `cwd` is that
//! one's folder and every tab works as it does for any repository; on All it is the folder
//! around them, where no git runs.
//!
//! Everything the panel holds names a file from the pane's folder (`api/src/main.rs`): it is
//! what an agent in that folder can open, and what tells two repositories' files apart. git is
//! told the rest of it. These repositories were found, not opened: they are read with
//! [`beekumi_git::careful`], so their own config starts nothing.

use beekumi_i18n::t;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use beekumi_git::comments::{track, widen, Comment, Track};
use beekumi_git::{
    careful, few_at_once, git_diff, parse_patch, repo_now, repos_in, Found, GitChange, GitCli,
    GitDiff, GitStatus, RepoNow,
};
use futures::StreamExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::diff::{file_views, FileView, ListKind};
use super::groups::key_of;
use super::ui::{self, z, Pal};
use super::{ChangesPanel, Prefs, Source, Tab};
use crate::a11y::A11y as _;
use crate::tokens::{r2, ROW, TEXT_META, TEXT_UI};

/// Longer than this and a repository is left for what it is: the others don't wait for it.
const LIMIT: Duration = Duration::from_secs(8);

/// One of the repositories inside the folder.
pub(super) struct Repo {
    pub at: Found,
    /// None until it is read the first time.
    pub now: Option<Result<RepoNow, String>>,
    /// Its whole diff, on All while its group is open.
    pub diff: Option<Result<GitDiff, String>>,
    /// A read of it is on its way: a slow one is not asked twice. Again: once it is back.
    reading: bool,
    again: bool,
}

impl Repo {
    pub fn branch(&self) -> Option<&str> {
        self.read()?.status.branch.as_deref()
    }

    pub fn changed(&self) -> usize {
        self.read().map_or(0, |n| n.status.changed)
    }

    /// It was read and nothing is changed there.
    pub fn is_quiet(&self) -> bool {
        self.read().is_some_and(|n| n.status.changed == 0)
    }

    fn read(&self) -> Option<&RepoNow> {
        self.now.as_ref()?.as_ref().ok()
    }
}

/// The repositories inside the pane's folder; none while it is a repository itself.
#[derive(Default)]
pub struct Repos {
    pub(super) list: Vec<Repo>,
    /// The one chosen, by name, as the project remembers it; None: all of them. One that is
    /// gone counts as none, and is chosen again once it is back.
    pub(super) pick: Option<String>,
    /// Polls since the list was read.
    round: usize,
    /// Which groups the user opened or folded, by `groups::key_of`; the project keeps it.
    pub(super) fold: BTreeMap<String, bool>,
    /// The groups that started open where not all do.
    started: HashSet<String>,
    /// The first one of a tab that has something to show, once that is known.
    first: HashSet<Tab>,
    /// Those with a chat at work in them, by name.
    working: Vec<String>,
    /// The quiet line lists its repositories.
    pub(super) quiet_open: bool,
    focus: HashMap<String, FocusHandle>,
}

/// Up to this many repositories and every group starts open.
const FEW: usize = 3;

/// Whether poll number `round` reads the repositories again: fifty of them less often than
/// three, so a large folder costs no more than a small one.
fn due(round: usize, repos: usize) -> bool {
    round.is_multiple_of(1 + repos / 8)
}

/// What there is to say of a repository in one line: its branch and how much is changed.
fn facts(r: &Repo) -> String {
    match &r.now {
        None => t!("Loading\u{2026}").into(),
        Some(Err(_)) => t!("can\u{2019}t be read").into(),
        Some(Ok(n)) => {
            let branch = n.status.branch.as_deref().unwrap_or(t!("detached"));
            match n.status.changed {
                0 => branch.to_string(),
                // The branch gives way where there is no room for both.
                c => format!("{} \u{b7} {branch}", t!("{n} changed", n = c)),
            }
        }
    }
}

impl Repos {
    /// The one shown on its own: the chosen one, or the only one.
    pub(super) fn shown(&self) -> Option<&Repo> {
        if let [only] = &self.list[..] {
            return Some(only);
        }
        self.named(self.pick.as_ref()?)
    }

    /// All of them are shown, two at least.
    pub(super) fn all(&self) -> bool {
        self.list.len() > 1 && self.shown().is_none()
    }

    pub(super) fn named(&self, name: &str) -> Option<&Repo> {
        self.list.iter().find(|r| r.at.name == name)
    }

    /// The repository a file is in, and the file's path there.
    pub(super) fn home_of<'a>(&self, path: &'a str) -> Option<(&Found, &'a str)> {
        (self.list.iter()).find_map(|r| Some((&r.at, r.at.inner(path)?)))
    }

    pub(super) fn open(&self, key: &str) -> bool {
        (self.fold.get(key).copied())
            .unwrap_or_else(|| self.list.len() <= FEW || self.started.contains(key))
    }

    /// Of many, only the first with something to show starts open, and those with a chat at
    /// work. `shows` says of one whether it has something, None while it isn't known: then it
    /// may be the first, and the ones after it wait. A group that started open stays so.
    pub(super) fn start(&mut self, tab: Tab, shows: impl Fn(&Repo) -> Option<bool>) {
        for name in &self.working {
            self.started.insert(key_of(tab, name));
        }
        if self.first.contains(&tab) {
            return;
        }
        for r in &self.list {
            match shows(r) {
                Some(false) => {}
                Some(true) => {
                    self.started.insert(key_of(tab, &r.at.name));
                    self.first.insert(tab);
                    return;
                }
                None => return,
            }
        }
    }

    /// These groups start open too.
    pub(super) fn start_open(&mut self, keys: Vec<String>) {
        self.started.extend(keys);
    }

    /// What takes the keyboard to a group's heading.
    pub(super) fn focus(&mut self, key: &str, cx: &App) -> FocusHandle {
        let new = || cx.focus_handle().tab_index(0).tab_stop(true);
        self.focus
            .entry(key.to_string())
            .or_insert_with(new)
            .clone()
    }

    /// What is on disk now; what is known of one that stays is kept. True if that changed any.
    fn set(&mut self, found: Vec<Found>) -> bool {
        if self.list.iter().map(|r| &r.at).eq(&found) {
            return false;
        }
        let mut old = std::mem::take(&mut self.list);
        self.list = found
            .into_iter()
            .map(|at| match old.iter().position(|r| r.at == at) {
                Some(i) => old.swap_remove(i),
                None => Repo {
                    at,
                    now: None,
                    diff: None,
                    reading: false,
                    again: false,
                },
            })
            .collect();
        true
    }

    /// For another panel: the reads on their way were for this one.
    pub(super) fn at_rest(mut self) -> Repos {
        for r in &mut self.list {
            (r.reading, r.again) = (false, false);
        }
        self.focus.clear();
        self
    }

    /// Lines added and removed in all of them.
    pub(super) fn lines(&self) -> (usize, usize) {
        let read = self.list.iter().filter_map(Repo::read);
        read.fold((0, 0), |(a, r), n| (a + n.added, r + n.removed))
    }

    /// Those with changes first, else by name.
    fn changed_first(&self) -> Vec<&Repo> {
        let mut list: Vec<&Repo> = self.list.iter().collect();
        list.sort_by_key(|r| r.changed() == 0);
        list
    }
}

/// The git a read is made with: the user's in a repository they opened, a careful one in one
/// that was found.
#[derive(Clone)]
pub(super) struct Reader(Option<PathBuf>);

impl Reader {
    pub fn of(at: Option<&Found>) -> Reader {
        Reader(at.map(|f| f.dir.clone()))
    }

    /// It may run git: off the UI thread.
    pub fn git(&self) -> Result<GitCli, String> {
        match &self.0 {
            None => Ok(GitCli::default()),
            Some(dir) => careful(&GitCli::default(), dir),
        }
    }
}

/// The repositories in `folder` as they are on disk; None when it is one itself by now.
pub(super) fn look_inside(folder: &Path) -> Option<Vec<Found>> {
    (!folder.join(".git").exists()).then(|| repos_in(folder))
}

/// The files of a repository's patch, named from the folder around it. What a row shows of the
/// path stays: the repository is said once, over them.
pub(super) fn from_outside(at: Option<&Found>, mut files: Vec<FileView>) -> Vec<FileView> {
    if let Some(at) = at {
        for f in &mut files {
            f.file.path = at.outer(&f.file.path);
            f.file.old_path = f.file.old_path.as_deref().map(|p| at.outer(p));
        }
    }
    files
}

pub(super) fn changes_from_outside(at: &Found, changes: &mut [GitChange]) {
    for c in changes {
        c.path = at.outer(&c.path);
        c.from = c.from.as_deref().map(|p| at.outer(p));
    }
}

/// Where a repository's comments are now, both ways by their paths from the folder.
pub(super) fn track_in(git: &GitCli, at: &Found, comments: &[Comment]) -> HashMap<String, Track> {
    let its: Vec<Comment> = comments
        .iter()
        .filter_map(|c| {
            let path = at.inner(&c.path)?.to_string();
            Some(Comment { path, ..c.clone() })
        })
        .collect();
    let mut tracks = track(git, &at.dir, &its);
    for t in tracks.values_mut() {
        if let Track::Here { path, .. } = t {
            *path = at.outer(path);
        }
    }
    tracks
}

/// Where the comments' files are: one repository, or each its own of those in the folder.
pub(super) struct Homes {
    cwd: PathBuf,
    inside: Vec<Found>,
}

impl Homes {
    /// Each repository a comment is on is asked with a git careful for it. Blocking.
    pub fn track(&self, list: &[Comment]) -> HashMap<String, Track> {
        let git = GitCli::default();
        if self.inside.is_empty() {
            return track(&git, &self.cwd, list);
        }
        let on = |at: &&Found| list.iter().any(|c| at.inner(&c.path).is_some());
        (self.inside.iter().filter(on))
            .filter_map(|at| Some(track_in(&careful(&git, &at.dir).ok()?, at, list)))
            .flatten()
            .collect()
    }

    /// The lines around a comment just made (`beekumi_git::comments::widen`).
    pub fn widen(&self, c: &mut Comment) {
        let git = GitCli::default();
        if self.inside.is_empty() {
            return widen(&git, &self.cwd, c);
        }
        for at in &self.inside {
            if let Some(inner) = at.inner(&c.path).map(String::from) {
                if let Ok(git) = careful(&git, &at.dir) {
                    let outer = std::mem::replace(&mut c.path, inner);
                    widen(&git, &at.dir, c);
                    c.path = outer;
                }
                return;
            }
        }
    }
}

/// What one repository said.
struct Answer {
    at: Found,
    now: Result<RepoNow, String>,
    /// Its whole diff, when that was asked for too.
    diff: Option<Result<GitDiff, String>>,
    files: Vec<FileView>,
    tracks: HashMap<String, Track>,
}

impl Answer {
    /// Blocking, within `git`'s time limit for each call.
    fn read(git: &GitCli, at: Found, full: bool, prefs: Prefs, comments: &[Comment]) -> Answer {
        let mut a = Answer {
            now: Err(String::new()),
            diff: None,
            files: vec![],
            tracks: HashMap::new(),
            at,
        };
        let git = match careful(git, &a.at.dir) {
            Ok(git) => git,
            Err(why) => {
                a.now = Err(why);
                return a;
            }
        };
        a.now = repo_now(&git, &a.at.dir);
        let changed = a.now.as_ref().is_ok_and(|n| n.status.changed > 0);
        if full && changed {
            let mut diff = git_diff(&git, &a.at.dir, prefs.ignore_ws);
            if let Ok(d) = &mut diff {
                let files = parse_patch(&d.patch);
                let files = file_views(files, ListKind::Uncommitted, prefs.collapsed);
                a.files = from_outside(Some(&a.at), files);
                changes_from_outside(&a.at, &mut d.changes);
            }
            a.diff = Some(diff);
        }
        if comments.iter().any(|c| a.at.inner(&c.path).is_some()) {
            a.tracks = track_in(&git, &a.at, comments);
        }
        a
    }
}

impl ChangesPanel {
    pub(super) fn homes(&self) -> Homes {
        Homes {
            cwd: self.cwd.clone(),
            inside: self.repos.list.iter().map(|r| r.at.clone()).collect(),
        }
    }

    /// The repository shown on its own out of several.
    pub(super) fn found(&self) -> Option<&Found> {
        self.repos.shown().map(|r| &r.at)
    }

    pub(super) fn reader(&self) -> Reader {
        Reader::of(self.found())
    }

    /// The repository the footer commits, pulls and pushes, of those in the folder.
    pub(super) fn act_at(&self) -> Option<&Found> {
        self.foot.aimed().or(self.found())
    }

    pub(super) fn act_dir(&self) -> &Path {
        self.act_at().map_or(&self.cwd, |at| &at.dir)
    }

    pub(super) fn act_status(&self) -> &GitStatus {
        let aimed = self.foot.aimed().and_then(|at| self.repos.named(&at.name));
        (aimed.and_then(Repo::read)).map_or(&self.status, |n| &n.status)
    }

    /// The name a button or question has to say: there are others it could be about.
    pub(super) fn act_name(&self) -> Option<&str> {
        let several = self.repos.list.len() > 1;
        self.act_at().filter(|_| several).map(|f| f.name.as_str())
    }

    /// Where git runs, after another choice or another list; true if that is somewhere else.
    pub(super) fn settle(&mut self) -> bool {
        let to = self.found().map_or(&self.folder, |f| &f.dir);
        let moved = *to != self.cwd;
        if moved {
            self.cwd = to.clone();
            self.tasks.elsewhere();
        }
        moved
    }

    /// The folder was looked into: `found` is what is inside it, None that it is a repository
    /// (or nothing). True when git runs somewhere else for it: what was read is not to show.
    pub(super) fn take_found(&mut self, found: Option<Vec<Found>>, cx: &mut Context<Self>) -> bool {
        let was_all = self.repos.all();
        if !self.repos.set(found.unwrap_or_default()) {
            return false;
        }
        let moved = self.settle() || was_all != self.repos.all();
        if moved {
            // A chat's View diff may have asked for its last turn before the list was read.
            let source = self.source;
            self.reset(cx);
            if source == Source::Turn {
                self.source = source;
            }
            self.refresh(cx);
        } else {
            self.read_repos(cx);
        }
        self.touch();
        cx.notify();
        moved
    }

    /// On every poll: whether it is time to ask them again.
    pub(super) fn repos_due(&mut self) -> bool {
        let r = &mut self.repos;
        r.round += 1;
        // One alone on screen says more than its line in the choice does.
        let round = if r.all() { r.round } else { r.round / 6 };
        let on_time = r.all() || r.round.is_multiple_of(6);
        r.list.len() > 1 && on_time && due(round, r.list.len())
    }

    /// Asks each how it is now; one still being asked is asked again after that.
    pub fn read_repos(&mut self, cx: &mut Context<Self>) {
        for r in self.repos.list.iter_mut().filter(|r| r.reading) {
            r.again = true;
        }
        self.poll_repos(cx);
    }

    /// Asks those that are not being asked already.
    pub(super) fn poll_repos(&mut self, cx: &mut Context<Self>) {
        let all = 0..self.repos.list.len();
        self.ask_repos(all.collect(), cx);
    }

    /// The diffs of the open groups that have none yet.
    pub(super) fn read_missing(&mut self, cx: &mut Context<Self>) {
        let need = |(i, r): (usize, &Repo)| (self.wants_diff(r) && r.diff.is_none()).then_some(i);
        let need = self
            .repos
            .list
            .iter()
            .enumerate()
            .filter_map(need)
            .collect();
        self.ask_repos(need, cx);
    }

    /// Whole diffs are read for what is on screen only.
    fn wants_diff(&self, r: &Repo) -> bool {
        self.repos.all()
            && self.tab == Tab::Changes
            && r.changed() > 0
            && self.repos.open(&key_of(Tab::Changes, &r.at.name))
    }

    /// Asks these, a few at a time; each answer shows as it comes.
    fn ask_repos(&mut self, which: Vec<usize>, cx: &mut Context<Self>) {
        let mut ask = vec![];
        for i in which {
            let full = self.wants_diff(&self.repos.list[i]);
            let r = &mut self.repos.list[i];
            if !std::mem::replace(&mut r.reading, true) {
                ask.push((r.at.clone(), full));
            }
        }
        if ask.is_empty() {
            return;
        }
        let (prefs, comments) = (self.prefs, self.comments.to_track());
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        cx.background_spawn(async move {
            let git = GitCli {
                timeout: LIMIT,
                ..GitCli::default()
            };
            few_at_once(ask, |(at, full)| {
                let _ = tx.unbounded_send(Answer::read(&git, at, full, prefs, &comments));
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some(answer) = rx.next().await {
                if this
                    .update(cx, |this, cx| this.answered(answer, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn answered(&mut self, a: Answer, cx: &mut Context<Self>) {
        let all = self.repos.all();
        let Some(r) = self.repos.list.iter_mut().find(|r| r.at == a.at) else {
            return;
        };
        r.reading = false;
        let again = std::mem::take(&mut r.again);
        let mut changed = r.now.as_ref() != Some(&a.now);
        r.now = Some(a.now);
        let gone = r.changed() == 0 && r.diff.is_some();
        let diff = a.diff.map(Some).or(gone.then_some(None));
        if let Some(diff) = diff.filter(|d| all && *d != r.diff) {
            r.diff = diff;
            let at = r.at.clone();
            self.take_files(&at, a.files);
            changed = true;
        }
        if all {
            changed |= self.comments.take_tracks(a.tracks);
        }
        if again {
            self.poll_repos(cx);
        }
        self.repos.start(Tab::Changes, |r| {
            let now = r.now.as_ref()?;
            Some(now.as_ref().is_ok_and(|n| n.status.changed > 0))
        });
        self.read_missing(cx);
        if changed {
            self.ensure_loads(cx);
            self.touch();
            cx.notify();
        }
    }

    /// One repository's files, in its place among the others' and as open as they were.
    fn take_files(&mut self, at: &Found, mut files: Vec<FileView>) {
        let its = |f: &FileView| at.inner(&f.file.path).is_some();
        let old: Vec<FileView> = self.work.extract_if(.., |f| its(f)).collect();
        for f in &mut files {
            if let Some(o) = old.iter().find(|o| o.file.path == f.file.path) {
                f.open = o.open;
            }
        }
        self.work.extend(files);
        let place = |path: &str| {
            let on = |r: &Repo| r.at.inner(path).is_some();
            self.repos.list.iter().position(on)
        };
        self.work.sort_by_cached_key(|f| place(&f.file.path));
        let read = || {
            self.repos
                .list
                .iter()
                .filter_map(|r| r.diff.as_ref()?.as_ref().ok())
        };
        self.diff = Some(Ok(GitDiff {
            patch: String::new(),
            truncated: read().any(|d| d.truncated),
            changes: read().flat_map(|d| d.changes.clone()).collect(),
        }));
        self.sort_out();
    }

    /// The chats at work now, by their folders: their repositories' groups start open.
    pub fn set_working(&mut self, dirs: &[PathBuf], cx: &mut Context<Self>) {
        let on = |r: &&Repo| dirs.iter().any(|d| d.starts_with(&r.at.dir));
        let working: Vec<String> = (self.repos.list.iter().filter(on))
            .map(|r| r.at.name.clone())
            .collect();
        if working != self.repos.working {
            self.repos.working = working;
            self.repos.start(Tab::Changes, |_| None);
            self.repos.start(Tab::Tasks, |_| None);
            self.read_missing(cx);
            self.touch();
            cx.notify();
        }
    }

    /// Another one, or all of them (None): the project remembers it.
    pub(super) fn pick_repo(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if self.repos.pick == name {
            return;
        }
        self.repos.pick = name.clone();
        if let Some(p) = &mut self.pane {
            p.repo = name.clone();
            let id = p.id.clone();
            self.with_shell(cx, move |s, cx| s.keep_repo(&id, name, cx));
        }
        self.settle();
        self.reset(cx);
        self.refresh(cx);
        self.ensure_loads(cx);
        self.touch();
        cx.notify();
    }

    /// The line over a tab: which repository, and the choice of another. With only one inside
    /// its name; for a folder that is a repository nothing.
    pub(super) fn repo_line(&mut self, p: &Pal, cx: &mut Context<Self>) -> Option<Div> {
        if self.repos.list.is_empty() || self.tab == Tab::Files {
            return None;
        }
        let line = || div().flex_none().h(z(ROW)).flex().items_center();
        if let [only] = &self.repos.list[..] {
            return Some(
                line()
                    .px(z(15.))
                    .text_size(z(TEXT_UI))
                    .text_color(p.mu)
                    .child(div().min_w(px(0.)).truncate().child(only.at.name.clone())),
            );
        }
        let label = match self.found() {
            Some(f) => f.name.clone(),
            None => t!("All repositories").to_string(),
        };
        let this = cx.entity().downgrade();
        let chip = ui::chip(
            "dp-repo",
            label,
            t!("Repository"),
            p,
            move |at, keys, _, cx| {
                let _ = this.update(cx, |this, cx| this.offer_repos(at, keys, cx));
            },
        );
        Some(line().px(z(8.)).child(chip))
    }

    fn offer_repos(&mut self, at: Point<Pixels>, keys: bool, cx: &mut Context<Self>) {
        let now = self.found().map(|f| f.name.clone());
        let mut names = vec![None];
        let mut items = vec![(t!("All repositories").to_string(), None, now.is_none())];
        for r in self.repos.changed_first() {
            let on = now.as_ref() == Some(&r.at.name);
            items.push((r.at.name.clone(), Some(facts(r)), on));
            names.push(Some(r.at.name.clone()));
        }
        // The next time it opens it is up to date.
        self.read_repos(cx);
        let this = cx.entity().downgrade();
        let choice = crate::shell::Choice {
            label: t!("Repository"),
            items,
            run: Box::new(move |i, _, cx| {
                let _ = this.update(cx, |this, cx| this.pick_repo(names[i].clone(), cx));
            }),
        };
        self.offer(choice, at, keys, cx);
    }

    /// A tab that shows one repository, on All: which one?
    pub(super) fn ask_repo(&mut self, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<AnyElement> = (self.repos.list.iter())
            .map(|r| {
                let name = r.at.name.clone();
                let tx = p.tx;
                div()
                    .id(SharedString::from(format!("dp-ask-{name}")))
                    .a11y_button(format!("{name}, {}", facts(r)))
                    .tab_ring(p.acct)
                    .flex_none()
                    .h(z(ROW))
                    .px(z(8.))
                    .flex()
                    .items_center()
                    .gap(z(8.))
                    .rounded(r2())
                    .text_size(z(TEXT_UI))
                    .cursor_pointer()
                    .hover(move |s| s.text_color(tx))
                    .child(crate::motion::glow(None, p.fill, r2()))
                    .child(name_and_branch(&name, r.branch(), p))
                    .when(r.changed() > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(z(TEXT_META))
                                .text_color(p.fa)
                                .child(r.changed().to_string()),
                        )
                    })
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.pick_repo(Some(name.clone()), cx)),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .id("dp-which")
            .role(Role::Group)
            .aria_label(t!("Which repository?"))
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .px(z(8.))
            .pb(z(8.))
            .flex()
            .flex_col()
            .child(
                ui::empty(t!("Which repository?"), p)
                    .flex_none()
                    .pt(z(8.))
                    .pb(z(4.)),
            )
            .children(rows)
            .into_any_element()
    }
}

/// A repository's name and, fainter, its branch: where there is no room for both the branch is
/// shortened, then gone, and the name stays.
pub(super) fn name_and_branch(name: &str, branch: Option<&str>, p: &Pal) -> Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .overflow_hidden()
        .flex()
        .items_baseline()
        .gap(z(8.))
        .whitespace_nowrap()
        .child(
            div()
                .flex_none()
                .max_w_full()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(name.to_string()),
        )
        .children(branch.map(|b| {
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(z(TEXT_META))
                .text_color(p.fa)
                .child(b.to_string())
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use beekumi_git::GitStatus;
    use core::prelude::v1::test;

    fn found(names: &[&str]) -> Vec<Found> {
        (names.iter())
            .map(|n| Found {
                name: n.to_string(),
                dir: Path::new("/a").join(n),
            })
            .collect()
    }

    fn now(changed: usize) -> Option<Result<RepoNow, String>> {
        Some(Ok(RepoNow {
            status: GitStatus {
                repo: true,
                branch: Some("main".into()),
                changed,
                ..GitStatus::default()
            },
            ..RepoNow::default()
        }))
    }

    #[test]
    fn a_choice_that_is_gone_shows_all_and_holds_when_it_is_back() {
        let mut r = Repos {
            pick: Some("b".into()),
            ..Repos::default()
        };
        assert!(!r.all() && r.shown().is_none());
        assert!(r.set(found(&["a", "b", "c"])));
        assert_eq!(r.shown().unwrap().at.name, "b");
        assert!(!r.set(found(&["a", "b", "c"])));
        r.set(found(&["a", "c"]));
        assert!(r.all());
        r.set(found(&["a", "b", "c"]));
        assert!(!r.all());
        // One alone is used, whatever was chosen; none is no choice at all.
        r.set(found(&["a"]));
        assert_eq!(r.shown().unwrap().at.name, "a");
        r.set(vec![]);
        assert!(!r.all() && r.shown().is_none());
    }

    #[test]
    fn what_is_known_stays_when_another_one_comes() {
        let mut r = Repos::default();
        r.set(found(&["a", "b"]));
        r.list[1].now = now(3);
        r.set(found(&["a", "aa", "b"]));
        assert_eq!(r.named("b").unwrap().changed(), 3);
        assert!(r.named("aa").unwrap().now.is_none());
        let order: Vec<&str> = (r.changed_first().iter())
            .map(|r| r.at.name.as_str())
            .collect();
        assert_eq!(order, ["b", "a", "aa"]);
        assert_eq!(facts(r.named("b").unwrap()), "3 changed \u{b7} main");
    }

    #[test]
    fn a_file_belongs_to_the_repository_its_path_starts_with() {
        let mut r = Repos::default();
        r.set(found(&["api", "api2"]));
        let of = |p| r.home_of(p).map(|(f, rest)| (f.name.clone(), rest));
        assert_eq!(of("api/src/a.rs"), Some(("api".into(), "src/a.rs")));
        assert_eq!(of("api2/src/a.rs"), Some(("api2".into(), "src/a.rs")));
        assert_eq!(of("web/a.rs"), None);
        assert_eq!(of("notes.md"), None);
    }

    #[test]
    fn of_many_the_first_with_changes_starts_open_and_those_at_work() {
        let shows = |r: &Repo| r.now.is_some().then(|| r.changed() > 0);
        let open = |r: &Repos, n: &str| r.open(&key_of(Tab::Changes, n));
        let mut r = Repos::default();
        r.set(found(&["a", "b", "c"]));
        assert!(open(&r, "a") && open(&r, "c"));
        r.set(found(&["a", "b", "c", "d"]));
        r.list[0].now = now(0);
        r.list[2].now = now(1);
        // The second may still turn out to be the first.
        r.start(Tab::Changes, shows);
        assert!(!open(&r, "c"));
        r.list[1].now = now(2);
        r.start(Tab::Changes, shows);
        assert!(open(&r, "b") && !open(&r, "c"));
        // It stays the one when another gets changes; a chat at work opens its own.
        r.list[0].now = now(5);
        r.working = vec!["d".into()];
        r.start(Tab::Changes, shows);
        assert!(!open(&r, "a") && open(&r, "b") && open(&r, "d"));
        r.fold.insert(key_of(Tab::Changes, "b"), false);
        assert!(!open(&r, "b"));
        assert!(!r.open(&key_of(Tab::Tasks, "b")));
    }

    #[test]
    fn many_are_asked_less_often() {
        let asked = |n| (0..60).filter(|i| due(*i, n)).count();
        assert_eq!(asked(3), 60);
        assert_eq!(asked(12), 30);
        assert_eq!(asked(50), 9);
    }
}
