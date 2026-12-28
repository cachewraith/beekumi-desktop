//! Last turn on All (#308): what the chat's last turn changed in each repository of the folder.
//! Each has a checkpoint of its own and is asked for itself, so a slow one holds up nothing;
//! until it answers, what it said before stays. One without a checkpoint of that turn says so
//! under its heading while others have one: it may have been changed all the same.

use beekumi_i18n::t;
use std::time::Duration;

use beekumi_git::{few_at_once, parse_patch, turn_diff_in, Found, GitCli, SourceDiff, Unavailable};
use futures::StreamExt as _;
use gpui_kit::*;

use super::diff::{file_card, file_views, FileView, ListKind, Row, RowKind, Src};
use super::groups::{key_of, GAP};
use super::repos::{from_outside, Reader};
use super::{turn_of, ChangesPanel, Load, Source, SourceData, Tab};
use super::{NOTE_LOADING, NOTE_NO_CHECKPOINT, NOTE_NO_TURN, NOTE_SRC_TRUNCATED};

/// Checkpoints of one turn are made together: further apart they are of two by one name.
const TOGETHER: i64 = 60;
const LIMIT: Duration = Duration::from_secs(20);

/// What one repository says of the last turn.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Turned {
    name: String,
    /// Err: why it can't say; None: it has no checkpoint.
    of: Result<Of, Option<String>>,
}

/// Which turn a checkpoint is of.
#[derive(Clone, Debug, PartialEq)]
struct Of {
    turn: String,
    at: i64,
    live: bool,
    truncated: bool,
}

/// The turn they are all asked about: the newest any has a checkpoint of.
fn newest(turns: &[Turned]) -> Option<&Of> {
    let all = turns.iter().filter_map(|t| t.of.as_ref().ok());
    all.max_by_key(|o| o.at)
}

/// What a repository says of that turn; an older one is none.
#[derive(Debug, PartialEq)]
enum Says<'a> {
    Changed,
    Failed(&'a str),
    NoCheckpoint,
    Waiting,
}

fn says<'a>(turns: &'a [Turned], name: &str) -> Says<'a> {
    let last = newest(turns);
    match turns.iter().find(|t| t.name == name).map(|t| &t.of) {
        None => Says::Waiting,
        Some(Err(Some(why))) => Says::Failed(why),
        Some(Err(None)) => Says::NoCheckpoint,
        Some(Ok(of)) => {
            let same = |l: &Of| l.turn == of.turn && l.at - of.at <= TOGETHER;
            if last.is_some_and(same) {
                Says::Changed
            } else {
                Says::NoCheckpoint
            }
        }
    }
}

fn answer(at: &Found, pane: &str, plain: bool) -> Result<SourceDiff, Unavailable> {
    let mut git = Reader::of(Some(at)).git()?;
    git = GitCli {
        slow_timeout: LIMIT,
        ..git
    };
    turn_diff_in(&git, at, pane, plain)
}

impl ChangesPanel {
    fn turn_data(&self) -> Option<&SourceData> {
        self.src.as_ref()?.value.as_ref()?.as_ref().ok()
    }

    /// Asks each repository, when anything moved since they were asked.
    pub(super) fn ensure_turns(&mut self, cx: &mut Context<Self>) {
        let (pane, state) = (self.pane.as_ref())
            .map(|p| (p.id.clone(), p.status.clone()))
            .unwrap_or_default();
        let now: Vec<String> = (self.repos.list.iter())
            .map(|r| format!("{}={}@{:?}", r.at.name, r.changed(), r.branch()))
            .collect();
        let key = format!("all:{}:{pane}:{state}:{}", self.nonce, now.join("/"));
        if self.src.as_ref().is_some_and(|l| l.key == key) {
            return;
        }
        // What they said stays until each says it anew.
        let old = self.src.take().and_then(|l| l.value);
        let mut old = old.unwrap_or_else(|| Ok(SourceData::default()));
        if let Ok(d) = &mut old {
            d.turns.retain(|t| self.repos.named(&t.name).is_some());
        }
        self.src = Some(Load {
            key: key.clone(),
            value: Some(old),
        });
        let ask: Vec<Found> = self.repos.list.iter().map(|r| r.at.clone()).collect();
        let (plain, collapsed) = (self.prefs.ignore_ws, self.prefs.collapsed);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        cx.background_spawn(async move {
            few_at_once(ask, |at| {
                if tx.is_closed() {
                    return;
                }
                let (of, patch) = match answer(&at, &pane, plain) {
                    Ok(d) => {
                        let of = Of {
                            turn: d.base,
                            at: d.at.unwrap_or(0),
                            live: d.live,
                            truncated: d.truncated,
                        };
                        (Ok(of), d.patch)
                    }
                    Err(Unavailable::Failed(why)) => (Err(Some(why)), String::new()),
                    Err(_) => (Err(None), String::new()),
                };
                let files = file_views(parse_patch(&patch), ListKind::Source, collapsed);
                let files = from_outside(Some(&at), files);
                let name = at.name;
                let _ = tx.unbounded_send((Turned { name, of }, files));
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some((said, files)) = rx.next().await {
                let go_on = this.update(cx, |this, cx| this.turned(&key, said, files, cx));
                if !go_on.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// One answered; false once something else is asked.
    fn turned(
        &mut self,
        key: &str,
        said: Turned,
        mut files: Vec<FileView>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(at) = self.repos.named(&said.name).map(|r| r.at.clone()) else {
            return true;
        };
        let src = self.src.as_mut().filter(|l| l.key == key);
        let Some(Ok(d)) = src.and_then(|l| l.value.as_mut()) else {
            return false;
        };
        let its = |f: &mut FileView| at.inner(&f.file.path).is_some();
        let old: Vec<FileView> = d.files.extract_if(.., its).collect();
        for f in &mut files {
            if let Some(o) = old.iter().find(|o| o.file.path == f.file.path) {
                f.open = o.open;
            }
        }
        d.files.extend(files);
        d.turns.retain(|t| t.name != said.name);
        d.turns.push(said);
        if let Some(of) = newest(&d.turns) {
            d.what = turn_of(Some(of.at), of.live);
        }
        self.touch();
        cx.notify();
        true
    }

    /// The groups of this view start open: a turn is seldom long.
    pub(super) fn turn_open(&self, key: &str) -> bool {
        self.repos.fold.get(key).copied().unwrap_or(true)
    }

    /// Lines and files the turn changed in a repository, for its heading.
    pub(super) fn turn_counts(&self, at: &Found) -> (usize, usize, usize) {
        let files = self.turn_data().map_or(&[][..], |d| &d.files);
        let its = files.iter().filter(|f| at.inner(&f.file.path).is_some());
        its.fold((0, 0, 0), |(a, r, n), f| {
            (a + f.file.added, r + f.file.removed, n + 1)
        })
    }

    /// The grey line under a repository that has no files to show.
    pub(super) fn turn_note(&self, name: &str) -> String {
        match self.turn_data().map(|d| says(&d.turns, name)) {
            Some(Says::Failed(why)) => why.to_string(),
            _ => t!("No checkpoint of this turn, so its changes can\u{2019}t be told.").into(),
        }
    }

    /// The rows of Last turn on All: a heading and its files for each that was changed.
    pub(super) fn turn_rows(&self) -> Vec<Row> {
        let Some(d) = self.turn_data() else {
            return vec![];
        };
        let split = self.prefs.split;
        let any = newest(&d.turns).is_some();
        let mut rows = vec![];
        let (mut waiting, mut heads) = (false, 0);
        for (i, r) in self.repos.list.iter().enumerate() {
            let its = |f: &FileView| r.at.inner(&f.file.path).is_some();
            let noted = match says(&d.turns, &r.at.name) {
                Says::Waiting => {
                    waiting = true;
                    continue;
                }
                Says::Changed if d.files.iter().any(its) => false,
                Says::Changed => continue,
                Says::NoCheckpoint if !any => continue,
                Says::NoCheckpoint | Says::Failed(_) => true,
            };
            if heads > 0 {
                rows.push(Row::plain(RowKind::Pad(GAP)));
            }
            heads += 1;
            rows.push(Row::plain(RowKind::Repo(i)));
            if noted {
                rows.push(Row::plain(RowKind::RepoNote(i)));
            } else if self.turn_open(&key_of(Tab::Changes, &r.at.name)) {
                for (n, f) in d.files.iter().enumerate().filter(|(_, f)| its(f)) {
                    file_card(&mut rows, Src::Source, n, f, split, false);
                }
            }
        }
        if any {
            rows.insert(0, Row::plain(RowKind::What));
        }
        let cut = |t: &Turned| t.of.as_ref().is_ok_and(|o| o.truncated);
        if d.turns.iter().any(cut) {
            rows.push(Row::plain(RowKind::Note(NOTE_SRC_TRUNCATED)));
        }
        if waiting {
            rows.push(Row::plain(RowKind::Note(NOTE_LOADING)));
        } else if heads == 0 {
            let none = if any {
                NOTE_NO_TURN
            } else {
                NOTE_NO_CHECKPOINT
            };
            rows.push(Row::plain(RowKind::Note(none)));
        }
        rows
    }

    /// Last turn is what All shows.
    pub(super) fn all_turn(&self) -> bool {
        self.repos.all() && self.source == Source::Turn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn of(name: &str, turn: &str, at: i64) -> Turned {
        Turned {
            name: name.into(),
            of: Ok(Of {
                turn: turn.into(),
                at,
                live: false,
                truncated: false,
            }),
        }
    }

    #[test]
    fn only_the_newest_turn_counts_as_the_last_one() {
        let turns = [
            of("api", "u-4", 1_000),
            of("web", "u-4", 1_003),
            // Its checkpoint of this turn failed.
            of("docs", "u-3", 900),
            // The same name, of an older conversation.
            of("infra", "u-4", 100),
            Turned {
                name: "broken".into(),
                of: Err(Some("no".into())),
            },
            Turned {
                name: "new".into(),
                of: Err(None),
            },
        ];
        assert_eq!(newest(&turns).unwrap().at, 1_003);
        let say = |name| says(&turns, name);
        assert_eq!([say("api"), say("web")], [Says::Changed, Says::Changed]);
        assert_eq!(say("docs"), Says::NoCheckpoint);
        assert_eq!(say("infra"), Says::NoCheckpoint);
        assert_eq!(say("broken"), Says::Failed("no"));
        assert_eq!(say("new"), Says::NoCheckpoint);
        assert_eq!(say("slow"), Says::Waiting);
        assert_eq!(newest(&[]), None);
    }
}
