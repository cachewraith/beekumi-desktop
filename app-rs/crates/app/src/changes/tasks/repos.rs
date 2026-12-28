//! The issues of every repository in a folder (#308): the list under one heading for each, a
//! tracker that belongs to no repository (Linear, Jira) last under its own name. Which lines
//! that comes to is worked out here, apart from the drawing (`list.rs`).

use beekumi_i18n::{t, tn};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::StreamExt as _;
use gpui_kit::*;

use beekumi_core::task_link::TaskSource;
use beekumi_git::{few_at_once, GhState};
use beekumi_tasks::{gh_note, grouped, matching, ChatState, Fail, Filter, IssueChat, Query, Row};

use super::super::groups::key_of;
use super::super::repos::{Reader, Repo, Repos};
use super::super::{ChangesPanel, Tab};
use super::{of_folder, Tasks};

/// What the issues of the folder's repositories are kept and chosen under together. Each is where
/// its own remote says, GitHub or a server: its rows tell which.
pub(super) const EACH: TaskSource = TaskSource::Github;

/// So many issues of a repository show at first.
const FIRST: usize = 5;
/// As many as one is asked for: there may be more.
const MOST: usize = beekumi_tasks::ROWS;

/// An issue of the list, and the repository of the folder it is in (None: there is only the
/// one the panel is on, or its tracker knows of none).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Item {
    pub row: Row,
    pub repo: Option<String>,
}

/// What a group's tracker last said.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Said {
    Nothing,
    Failed(String),
    Rows(Vec<Row>),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Group {
    /// Its place in what is folded.
    pub key: String,
    pub name: String,
    pub branch: Option<String>,
    /// The repository, by its place in the list; None: a tracker with no repository.
    pub repo: Option<usize>,
    pub said: Said,
    pub open: bool,
    /// Every issue of it shows, not only the first.
    pub whole: bool,
}

impl Group {
    /// How many issues it has, for its heading.
    pub fn count(&self) -> Option<String> {
        match &self.said {
            Said::Rows(rows) if rows.len() >= MOST => Some(format!("{MOST}+")),
            Said::Rows(rows) => Some(rows.len().to_string()),
            _ => None,
        }
    }
}

/// A line of the list, with the group it is of.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // nearly every line is an issue
pub(super) enum Line {
    Head(usize),
    Issue(usize, Item),
    More(usize, usize),
    Failed(usize, String),
    Loading(usize),
}

/// The lines of all groups, and which repositories have nothing to show. While something is
/// searched for, a group without a match isn't there and the others are open.
pub(super) fn lines(groups: &[Group], searching: bool) -> (Vec<Line>, Vec<usize>) {
    let (mut out, mut quiet) = (vec![], vec![]);
    for (g, group) in groups.iter().enumerate() {
        match &group.said {
            Said::Rows(rows) if rows.is_empty() => {
                quiet.extend(group.repo.filter(|_| !searching));
            }
            Said::Rows(rows) => {
                out.push(Line::Head(g));
                if !(group.open || searching) {
                    continue;
                }
                let first = if group.whole { rows.len() } else { FIRST };
                let repo = group.repo.map(|_| group.name.clone());
                out.extend(rows.iter().take(first).map(|row| {
                    let (row, repo) = (row.clone(), repo.clone());
                    Line::Issue(g, Item { row, repo })
                }));
                if let Some(more) = rows.len().checked_sub(first).filter(|n| *n > 0) {
                    out.push(Line::More(g, more));
                }
            }
            _ if searching => {}
            Said::Failed(why) => out.extend([Line::Head(g), Line::Failed(g, why.clone())]),
            Said::Nothing => out.extend([Line::Head(g), Line::Loading(g)]),
        }
    }
    (out, quiet)
}

/// A problem that isn't one repository's: `gh` is missing or signed out, or every one of them
/// says the same. It is said once, over the list. A connected server's trouble is each of its
/// repositories': another one may be somewhere else.
pub(super) fn same_for_all(groups: &[Group]) -> Option<String> {
    let ours = || groups.iter().filter(|g| g.repo.is_some());
    let failed = |g: &Group| match &g.said {
        Said::Failed(why) => Some(why.clone()),
        _ => None,
    };
    let everywhere = [GhState::Missing, GhState::SignedOut]
        .into_iter()
        .filter_map(gh_note)
        .map(|n| Fail::Said(n.into()).say(TaskSource::Github));
    let everywhere: Vec<String> = everywhere.collect();
    if let Some(why) = ours().filter_map(failed).find(|w| everywhere.contains(w)) {
        return Some(why);
    }
    let first = failed(ours().next()?)?;
    if !first.starts_with("GitHub: ") && gh_note(GhState::OtherHost) != Some(&first) {
        return None;
    }
    (ours().count() > 1 && ours().all(|g| failed(g).as_ref() == Some(&first))).then_some(first)
}

/// The quiet line under the list: those with nothing to show under this choice.
pub(super) fn quiet_text(n: usize, filter: Filter, mine: bool) -> String {
    match filter {
        _ if mine => tn!(
            n,
            "{n} repository with nothing assigned to you",
            "{n} repositories with nothing assigned to you"
        ),
        Filter::Open => tn!(
            n,
            "{n} repository with no open issues",
            "{n} repositories with no open issues"
        ),
        Filter::Doing => tn!(
            n,
            "{n} repository with nothing in progress",
            "{n} repositories with nothing in progress"
        ),
        Filter::Done => tn!(
            n,
            "{n} repository with nothing done",
            "{n} repositories with nothing done"
        ),
    }
}

/// `Fail::say` starts with the tracker's name, which is clear under a repository's heading.
pub(super) fn plain(why: &str) -> &str {
    why.strip_prefix("GitHub: ").unwrap_or(why)
}

/// The issues with a chat first.
fn chats_first(rows: Vec<Row>, chats: &[IssueChat]) -> Vec<Row> {
    let (with, rest) = grouped(rows, chats);
    with.into_iter().chain(rest).collect()
}

impl Tasks {
    /// The groups as the trackers last answered: the repositories by name, then the trackers.
    pub(super) fn groups(&self, repos: &Repos, typed: &str) -> Vec<Group> {
        let said = |source, repo: Option<&str>| {
            let slot = self.lists.get(&(source, repo.map(String::from)));
            match slot.and_then(|s| s.value.as_ref()) {
                None => Said::Nothing,
                Some(Err(why)) => Said::Failed(why.clone()),
                Some(Ok(rows)) => {
                    let rows = match repo {
                        Some(_) => matching(rows.clone(), typed),
                        None => rows.clone(),
                    };
                    Said::Rows(chats_first(rows, &self.chats))
                }
            }
        };
        let group = |key: String, name: String, branch, repo, said| Group {
            open: repos.open(&key),
            whole: self.whole.contains(&key),
            key,
            name,
            branch,
            repo,
            said,
        };
        let mut out = vec![];
        for source in self.shown_sources() {
            if !of_folder(source) {
                // No folder has a name with a `/` in it: a repository may be called Linear.
                let mut g = group(
                    key_of(Tab::Tasks, &format!("/{}", source.as_str())),
                    source.label().into(),
                    None,
                    None,
                    said(source, None),
                );
                g.open = repos.fold.get(&g.key).copied().unwrap_or(true);
                out.push(g);
                continue;
            }
            for (i, r) in repos.list.iter().enumerate() {
                let name = r.at.name.clone();
                let branch = r.branch().map(String::from);
                let its = said(source, Some(&name));
                out.push(group(key_of(Tab::Tasks, &name), name, branch, Some(i), its));
            }
        }
        out
    }

    /// Anything is still being asked.
    pub(super) fn asking(&self) -> bool {
        self.connections.value.is_none() || self.lists.values().any(|s| s.busy)
    }
}

impl ChangesPanel {
    /// Where the issue's repository is, and the git to ask it with: its own on All, else the one
    /// the panel is on.
    pub(super) fn home_of(&self, repo: Option<&str>) -> (Reader, PathBuf) {
        match repo.and_then(|name| self.repos.named(name)) {
            Some(r) => (Reader::of(Some(&r.at)), r.at.dir.clone()),
            None => (self.reader(), self.cwd.clone()),
        }
    }

    /// Asks about every repository's issues where each has them, a few at a time. Another choice
    /// stops the last round: those not asked yet are only asked the new one. `made`: how often
    /// the connected servers changed.
    pub(super) fn ask_every_repo(&mut self, q: &Query, made: u64, cx: &mut Context<Self>) {
        let (mut ask, mut new) = (vec![], false);
        for r in &self.repos.list {
            let key = format!("{}:{made}:{}:{q:?}", r.at.dir.display(), self.nonce);
            let list = (EACH, Some(r.at.name.clone()));
            let slot = self.tasks.lists.entry(list).or_default();
            new |= slot.key != key;
            // One the last round is stopped before belongs to this one.
            if slot.busy || slot.key != key {
                slot.key = key.clone();
                slot.busy = true;
                ask.push((r.at.clone(), key));
            }
        }
        if !new {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(last) = self.tasks.round.replace(stop.clone()) {
            last.store(true, Ordering::Relaxed);
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let q = q.clone();
        cx.background_spawn(async move {
            few_at_once(ask, |(at, key)| {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let git = Reader::of(Some(&at)).git();
                let got = git.and_then(|git| crate::forge::issues(&git, &at.dir, |t| t.list(&q)));
                let _ = tx.unbounded_send((at.name, key, got));
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some((name, key, got)) = rx.next().await {
                let there = this.update(cx, |this, cx| {
                    let list = (EACH, Some(name));
                    let slot = this.tasks.lists.get_mut(&list);
                    if let Some(slot) = slot.filter(|s| s.key == key) {
                        slot.busy = false;
                        slot.value = Some(got);
                        this.start_groups();
                        cx.notify();
                    }
                });
                if there.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Which groups start open: the first with issues, and those a chat works on one of.
    fn start_groups(&mut self) {
        let lists = &self.tasks.lists;
        let chats = &self.tasks.chats;
        let of = |r: &Repo| {
            let slot = lists.get(&(EACH, Some(r.at.name.clone())))?;
            slot.value.as_ref()
        };
        let busy = |r: &&Repo| {
            let rows = of(r).and_then(|v| v.as_ref().ok());
            rows.into_iter().flatten().any(|row| {
                let its = beekumi_tasks::chats_of(row, chats);
                its.iter().any(|c| c.state != ChatState::Idle)
            })
        };
        let at_work: Vec<String> = (self.repos.list.iter().filter(busy))
            .map(|r| key_of(Tab::Tasks, &r.at.name))
            .collect();
        let shows: Vec<(String, Option<bool>)> = (self.repos.list.iter())
            .map(|r| {
                let has = of(r).map(|v| v.as_ref().is_ok_and(|rows| !rows.is_empty()));
                (r.at.name.clone(), has)
            })
            .collect();
        self.repos.start_open(at_work);
        self.repos.start(Tab::Tasks, |r| {
            (shows.iter().find(|(name, _)| *name == r.at.name)).and_then(|(_, has)| *has)
        });
    }
}

/// Words of a heading's line that shows the rest of a group.
pub(super) fn more_text(n: usize) -> String {
    t!("Show {n} more", n = n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use beekumi_tasks::{Stage, Status};
    use core::prelude::v1::test;

    fn row(n: usize) -> Row {
        Row {
            source: TaskSource::Github,
            key: format!("#{n}"),
            title: String::new(),
            status: Status {
                name: "Open".into(),
                stage: Stage::Todo,
            },
            who: String::new(),
            own: false,
            labels: vec![],
            comments: None,
            updated: None,
            url: String::new(),
            asked: None,
        }
    }

    fn group(name: &str, repo: Option<usize>, said: Said) -> Group {
        Group {
            key: name.into(),
            name: name.into(),
            branch: None,
            repo,
            said,
            open: true,
            whole: false,
        }
    }

    fn rows(n: usize) -> Said {
        Said::Rows((1..=n).map(row).collect())
    }

    fn shape(l: &[Line]) -> Vec<String> {
        l.iter()
            .map(|l| match l {
                Line::Head(g) => format!("head {g}"),
                Line::Issue(g, i) => format!("{g} {} {:?}", i.row.key, i.repo),
                Line::More(g, n) => format!("{g} more {n}"),
                Line::Failed(g, _) => format!("{g} failed"),
                Line::Loading(g) => format!("{g} loading"),
            })
            .collect()
    }

    #[test]
    fn each_group_has_its_first_issues_and_the_quiet_ones_none() {
        let mut groups = vec![
            group("api", Some(0), rows(7)),
            group("docs", Some(1), rows(0)),
            group("web", Some(2), Said::Nothing),
            group("old", Some(3), Said::Failed("no remote".into())),
            group("Linear", None, rows(1)),
        ];
        let (l, quiet) = lines(&groups, false);
        assert_eq!(quiet, [1]);
        let said = shape(&l);
        assert_eq!(said[0], "head 0");
        assert_eq!(said[1], "0 #1 Some(\"api\")");
        assert_eq!(
            said[6..],
            [
                "0 more 2",
                "head 2",
                "2 loading",
                "head 3",
                "3 failed",
                "head 4",
                "4 #1 None"
            ]
        );
        groups[0].whole = true;
        assert_eq!(shape(&lines(&groups, false).0)[8], "head 2");
        groups[0].open = false;
        assert_eq!(shape(&lines(&groups, false).0)[..2], ["head 0", "head 2"]);
        // A search opens what it found something in, and leaves the rest out.
        let (l, quiet) = lines(&groups, true);
        assert!(quiet.is_empty());
        assert_eq!(l.iter().filter(|l| matches!(l, Line::Head(_))).count(), 2);
        assert_eq!(shape(&l)[1], "0 #1 Some(\"api\")");
    }

    #[test]
    fn a_problem_of_all_is_said_once() {
        let failed = |s: &str| Said::Failed(Fail::Said(s.into()).say(TaskSource::Github));
        let out = gh_note(GhState::SignedOut).unwrap();
        // gh signed out: known from the first answer.
        let g = [
            group("a", Some(0), failed(out)),
            group("b", Some(1), Said::Nothing),
        ];
        assert_eq!(plain(&same_for_all(&g).unwrap()), out);
        let g = |b| {
            [
                group("a", Some(0), failed("offline")),
                group("b", Some(1), b),
            ]
        };
        assert!(same_for_all(&g(failed("offline"))).is_some());
        assert_eq!(same_for_all(&g(Said::Nothing)), None);
        assert_eq!(same_for_all(&g(rows(1))), None);
        assert_eq!(same_for_all(&g(failed("no remote"))), None);
        // A server's is under each heading, also when all are on it.
        let down = || Said::Failed("git.acme.test can\u{2019}t be reached.".into());
        let g = [group("a", Some(0), down()), group("b", Some(1), down())];
        assert_eq!(same_for_all(&g), None);
        // A tracker's own trouble is not the repositories'.
        assert_eq!(
            same_for_all(&[group("Linear", None, failed("offline"))]),
            None
        );
    }

    /// One folder with a repository on GitHub, one on a Gitea, and one without a remote.
    #[test]
    fn repositories_on_different_servers_are_listed_alike() {
        let gitea = Said::Rows(vec![Row {
            source: TaskSource::Gitea,
            ..row(7)
        }]);
        let none = "GitHub: This repository has no remote.".to_string();
        let mut g = vec![
            group("one", Some(0), rows(1)),
            group("three", Some(1), Said::Failed(none)),
            group("two", Some(2), gitea),
        ];
        assert_eq!(same_for_all(&g), None);
        let all = [
            "head 0",
            "0 #1 Some(\"one\")",
            "head 1",
            "1 failed",
            "head 2",
            "2 #7 Some(\"two\")",
        ];
        assert_eq!(shape(&lines(&g, false).0), all);
        // Signed out of gh: said once, and the server's repository keeps its issues.
        let out = gh_note(GhState::SignedOut).unwrap();
        let out = Fail::Said(out.into()).say(TaskSource::Github);
        g[0].said = Said::Failed(out.clone());
        assert_eq!(same_for_all(&g), Some(out));
        g[2].said = Said::Failed("git.acme.test can\u{2019}t be reached.".into());
        assert!(shape(&lines(&g, false).0).contains(&"2 failed".into()));
    }

    #[test]
    fn a_heading_counts_what_was_asked_for() {
        assert_eq!(group("a", None, rows(3)).count().as_deref(), Some("3"));
        assert_eq!(group("a", None, rows(MOST)).count().as_deref(), Some("50+"));
        assert_eq!(group("a", None, Said::Nothing).count(), None);
        assert_eq!(
            quiet_text(3, Filter::Open, false),
            "3 repositories with no open issues"
        );
        assert_eq!(
            quiet_text(1, Filter::Done, false),
            "1 repository with nothing done"
        );
    }
}
