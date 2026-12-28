//! Checkpoints of a chat whose folder is no repository but has some directly inside (#308): one
//! in each of them, all made in one round before a message goes. A rewind reads and checks
//! every one before it writes to the first, and says of each whether it went back: some are
//! never left behind in silence. A folder that is a repository has its own, as ever.
//!
//! Nobody opened these repositories, so git is [`careful`] with them here too, also while it
//! writes: a filter only the repository names doesn't run, and one that needs it has no
//! checkpoints rather than wrong ones.

use beekumi_i18n::t;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::*;
use crate::folder::{all_repos_in, few_at_once, repos_in, Found, FOLDER_REPOS_MAX};
use crate::found::{careful, unfiltered};

/// A message waits for its checkpoints, and every chat's go through one thread: a round of them
/// takes no longer than this in all, the turn's end neither. Repositories not done by then get
/// none.
const BUDGET: Duration = Duration::from_secs(10);
/// The same for a plan, which the user looks at.
const PLAN_BUDGET: Duration = Duration::from_secs(30);

/// `git` for a piece of work that ends within `budget`.
fn within(git: &GitCli, budget: Duration) -> GitCli {
    GitCli {
        deadline: Some(Instant::now() + budget),
        ..git.clone()
    }
}

/// What the checkpoints of one round say of it: a name used again by a later conversation, or
/// a repository gone since, is told by it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Round {
    id: String,
    names: Vec<String>,
}

const ROUND: &str = "inside: ";

/// A repository a rewind leaves as it is, or could not finish in, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stays {
    pub name: String,
    pub why: String,
}

impl Stays {
    fn new(name: &str, why: impl Into<String>) -> Stays {
        Stays {
            name: name.into(),
            why: why.into(),
        }
    }
}

/// `api, web: why`, a line for each reason.
pub fn stays_text(stays: &[Stays]) -> String {
    let mut lines: Vec<(&str, Vec<&str>)> = vec![];
    for s in stays {
        match lines.iter_mut().find(|(why, _)| *why == s.why) {
            Some((_, names)) => names.push(&s.name),
            None => lines.push((&s.why, vec![&s.name])),
        }
    }
    let line = |(why, names): (&str, Vec<&str>)| format!("{}: {why}", names.join(", "));
    lines.into_iter().map(line).collect::<Vec<_>>().join("\n")
}

/// A repository inside the folder that a rewind is about, and its checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    commit: String,
}

/// What a rewind of a folder would change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderPlan {
    /// Of all repositories together, paths from the folder.
    pub plan: RewindPlan,
    /// The repositories with a checkpoint; none for a folder that is a repository itself.
    pub parts: Vec<Part>,
    /// Those whose branch has moved since.
    pub moved: Vec<String>,
    /// Those that have no part in it.
    pub stays: Vec<Stays>,
}

impl FolderPlan {
    /// The repositories it changes something in.
    pub fn changes(&self) -> Vec<&str> {
        let on = |s: &&Part| {
            let start = format!("{}/", s.name);
            self.plan.files.iter().any(|f| f.path.starts_with(&start))
        };
        (self.parts.iter().filter(on))
            .map(|s| s.name.as_str())
            .collect()
    }
}

/// What a rewind of a folder did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderRewound {
    pub files: Vec<RewindFile>,
    /// The repositories it changed something in, by name.
    pub done: Vec<String>,
    /// Those it began and could not finish; a second rewind goes on there.
    pub failed: Vec<Stays>,
}

/// The pane's name in a repository inside the folder. Refs are one set for all work trees of a
/// repository, and two of them can be in the folder: each has names of its own.
fn key(pane: &str, name: &str) -> String {
    // FNV-1a: the same in every version.
    let hash = (name.bytes()).fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{pane}-{hash:016x}")
}

/// The repositories the checkpoints of a chat in `cwd` are in; None: the one `cwd` is in.
fn homes(git: &GitCli, cwd: &Path) -> Result<Option<Vec<Found>>, String> {
    Ok(open(git, cwd)?.is_none().then(|| repos_in(cwd)))
}

fn git_for(git: &GitCli, at: &Found) -> Result<GitCli, String> {
    let git = careful(git, &at.dir)?;
    if unfiltered(&git) {
        return Err(t!("Its git settings change files with a program of its own.").into());
    }
    Ok(git)
}

/// `f` of each, a few at a time, the answers in the order asked.
fn of_each<T: Send, U: Send>(items: Vec<T>, f: impl Fn(T) -> U + Sync) -> Vec<U> {
    let out = Mutex::new(vec![]);
    few_at_once(items.into_iter().enumerate().collect(), |(i, item)| {
        let answer = f(item);
        out.lock().unwrap().push((i, answer));
    });
    let mut out = out.into_inner().unwrap();
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, answer)| answer).collect()
}

/// [`snapshot`] of the folder, or of each repository inside it. One that can't be saved, or not
/// in time, has no checkpoint; the plan of a rewind says so.
pub fn snapshot_folder(git: &GitCli, cwd: &Path, pane: &str, turn: &str) -> Result<(), String> {
    snapshot_all(git, cwd, pane, turn, BUDGET)
}

fn snapshot_all(
    git: &GitCli,
    cwd: &Path,
    pane: &str,
    turn: &str,
    budget: Duration,
) -> Result<(), String> {
    let quick = within(git, budget);
    let Some(repos) = homes(git, cwd)? else {
        return snapshot(git, cwd, pane, turn).map(drop);
    };
    let nanos = (SystemTime::now().duration_since(UNIX_EPOCH)).map_or(0, |d| d.as_nanos());
    let round = Round {
        id: format!("{nanos:032}"),
        names: repos.iter().map(|r| r.name.clone()).collect(),
    };
    let said = serde_json::to_string(&round).map_err(|e| e.to_string())?;
    let more = format!("{ROUND}{said}\n");
    few_at_once(repos, |at| {
        let _ = git_for(&quick, &at)
            .and_then(|git| snapshot_with(&git, &at.dir, &key(pane, &at.name), turn, &more));
    });
    Ok(())
}

/// [`mark_turn_end`] of the folder, or of each repository inside it.
pub fn mark_folder_end(git: &GitCli, cwd: &Path, pane: &str, turn: &str) -> Result<(), String> {
    mark_all(git, cwd, pane, turn, BUDGET)
}

fn mark_all(
    git: &GitCli,
    cwd: &Path,
    pane: &str,
    turn: &str,
    budget: Duration,
) -> Result<(), String> {
    let quick = within(git, budget);
    let Some(repos) = homes(git, cwd)? else {
        return mark_turn_end(git, cwd, pane, turn);
    };
    few_at_once(repos, |at| {
        let _ = git_for(&quick, &at)
            .and_then(|git| mark_turn_end(&git, &at.dir, &key(pane, &at.name), turn));
    });
    Ok(())
}

fn round_of(git: &GitCli, top: &Path, commit: &str) -> Option<Round> {
    let raw = git.run(&["cat-file", "commit", commit], top, false).ok()?;
    let line = raw.lines().find_map(|l| l.strip_prefix(ROUND))?;
    serde_json::from_str(line).ok()
}

/// What rewinding the folder to before `turn` would change, and which repositories inside it
/// have no part in that.
pub fn preview_folder(
    git: &GitCli,
    cwd: &Path,
    pane: &str,
    turn: &str,
) -> Result<FolderPlan, Unavailable> {
    let Some(repos) = homes(git, cwd)? else {
        let plan = rewind_preview(git, cwd, pane, turn)?;
        return Ok(FolderPlan {
            plan,
            parts: vec![],
            moved: vec![],
            stays: vec![],
        });
    };
    if repos.is_empty() {
        return Err(Unavailable::NotGit);
    }
    let none = || t!("no checkpoint for this message.").to_string();
    let quick = within(git, PLAN_BUDGET);
    let read = of_each(repos.clone(), |at| {
        let git = git_for(&quick, &at)?;
        let t = match find(&git, &at.dir, &key(pane, &at.name), turn) {
            Ok(t) => t,
            Err(Unavailable::Failed(e)) => return Err(e),
            Err(_) => return Err(none()),
        };
        let commit = t.entries[t.at].commit.clone();
        let round = round_of(&git, &t.repo.top, &commit).ok_or_else(none)?;
        let plan = plan_of(&git, &t).map_err(|e| match e {
            Unavailable::Failed(e) => e,
            _ => none(),
        });
        Ok((round, commit, plan))
    });
    // The name of a turn is used again once a conversation starts anew: only the last round
    // made by it is this message's.
    let last = (read.iter().flatten()).map(|(round, ..)| round).max();
    let last = last.cloned();
    let mut out = FolderPlan {
        plan: RewindPlan {
            files: vec![],
            outside: vec![],
            head_moved: false,
            at: i64::MAX,
        },
        parts: vec![],
        moved: vec![],
        stays: vec![],
    };
    for (at, read) in repos.iter().zip(read) {
        let (commit, plan) = match read {
            Ok((round, commit, Ok(plan))) if Some(&round) == last.as_ref() => (commit, plan),
            Ok((round, _, Err(why))) if Some(&round) == last.as_ref() => {
                out.stays.push(Stays::new(&at.name, why));
                continue;
            }
            Ok(_) => {
                out.stays.push(Stays::new(&at.name, none()));
                continue;
            }
            Err(why) => {
                out.stays.push(Stays::new(&at.name, why));
                continue;
            }
        };
        out.plan.files.extend(from_outside(at, plan.files));
        (out.plan.outside).extend(plan.outside.iter().map(|p| at.outer(p)));
        out.plan.at = out.plan.at.min(plan.at);
        if plan.head_moved {
            out.plan.head_moved = true;
            out.moved.push(at.name.clone());
        }
        out.parts.push(Part {
            name: at.name.clone(),
            commit,
        });
    }
    let gone = (last.iter().flat_map(|r| &r.names)).filter(|n| repos.iter().all(|r| r.name != **n));
    (out.stays).extend(gone.map(|n| Stays::new(n, t!("no longer in this folder."))));
    let more = all_repos_in(cwd).into_iter().skip(FOLDER_REPOS_MAX);
    let why = t!(
        "only the first {n} repositories have checkpoints.",
        n = FOLDER_REPOS_MAX
    );
    (out.stays).extend(more.map(|at| Stays::new(&at.name, why.clone())));
    if !out.parts.is_empty() {
        return Ok(out);
    }
    Err(if out.stays.iter().all(|s| s.why == none()) {
        Unavailable::Missing
    } else {
        Unavailable::Failed(stays_text(&out.stays))
    })
}

fn from_outside(at: &Found, files: Vec<RewindFile>) -> impl Iterator<Item = RewindFile> + '_ {
    files.into_iter().map(|f| RewindFile {
        path: at.outer(&f.path),
        ..f
    })
}

/// Puts the folder back as it was before `turn`: its own repository, or those of `plan`, which
/// the user has seen. While one of them can't go back nothing is written in any. One that
/// fails later doesn't stop the others, and is named in the answer. `last`: the chat's latest
/// turn, which ends here again: the rewound files are not work from outside the agent.
pub fn rewind_folder(
    git: &GitCli,
    cwd: &Path,
    pane: &str,
    turn: &str,
    plan: &FolderPlan,
    last: Option<&str>,
) -> Result<FolderRewound, Unavailable> {
    let homes = homes(git, cwd)?;
    if homes.is_some() == plan.parts.is_empty() {
        let why = t!("The folder has changed since: open this again.");
        return Err(Unavailable::Failed(why.into()));
    }
    let Some(repos) = homes else {
        let files = rewind_files(git, cwd, pane, turn)?;
        if let Some(last) = last {
            let _ = mark_turn_end(git, cwd, pane, last);
        }
        return Ok(FolderRewound {
            files,
            ..FolderRewound::default()
        });
    };
    let ready = of_each(plan.parts.iter().collect(), |part| {
        let ready = || -> Result<_, String> {
            let gone = || t!("no longer in this folder.").to_string();
            let at = repos.iter().find(|r| r.name == part.name);
            let at = at.ok_or_else(gone)?;
            let (git, pane) = (git_for(git, at)?, key(pane, &at.name));
            let missing = || t!("no checkpoint for this message.").to_string();
            let why = |e| match e {
                Unavailable::Failed(e) => e,
                _ => missing(),
            };
            let t = find(&git, &at.dir, &pane, turn).map_err(why)?;
            if t.entries[t.at].commit != part.commit {
                return Err(missing());
            }
            let ready = prepare(&git, t, &pane).map_err(why)?;
            Ok((at, git, ready))
        };
        ready().map_err(|why| Stays::new(&part.name, why))
    });
    let mut all = vec![];
    let mut not = vec![];
    for r in ready {
        match r {
            Ok(r) => all.push(r),
            Err(s) => not.push(s),
        }
    }
    if !not.is_empty() {
        let why = stays_text(&not);
        return Err(Unavailable::Failed(t!(
            "Nothing was rewound. {why}",
            why = why
        )));
    }
    let mut out = FolderRewound::default();
    for (at, git, ready) in all {
        if let Err(why) = ready.write(&git) {
            out.failed.push(Stays::new(&at.name, why));
            continue;
        }
        if let Some(last) = last {
            let _ = mark_turn_end(&git, &at.dir, &key(pane, &at.name), last);
        }
        if !ready.changes.is_empty() {
            out.done.push(at.name.clone());
        }
        out.files
            .extend(from_outside(at, file_changes(&ready.changes)));
    }
    Ok(out)
}

/// [`turn_diff`] of one repository inside the folder; `git` as [`careful`] gives it.
pub fn turn_diff_in(
    git: &GitCli,
    at: &Found,
    pane: &str,
    ignore_whitespace: bool,
) -> Result<SourceDiff, Unavailable> {
    turn_diff(git, &at.dir, &key(pane, &at.name), ignore_whitespace)
}

/// [`prune_checkpoints_before`] in the folder, or in each repository inside it.
pub fn prune_folder_before(git: &GitCli, cwd: &Path, before: i64) -> Result<usize, String> {
    let Some(repos) = homes(git, cwd)? else {
        return prune_checkpoints_before(git, cwd, before);
    };
    let gone = of_each(repos, |at| {
        let git = careful(git, &at.dir).ok()?;
        prune_checkpoints_before(&git, &at.dir, before).ok()
    });
    Ok(gone.into_iter().flatten().sum())
}

/// [`delete_checkpoints`] in the folder, or in each repository inside it.
pub fn delete_folder_checkpoints(git: &GitCli, cwd: &Path, pane: &str) -> Result<usize, String> {
    let Some(repos) = homes(git, cwd)? else {
        return delete_checkpoints(git, cwd, pane);
    };
    let gone = of_each(repos, |at| {
        let git = careful(git, &at.dir).ok()?;
        delete_checkpoints(&git, &at.dir, &key(pane, &at.name)).ok()
    });
    Ok(gone.into_iter().flatten().sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panes_name_in_a_repository_is_its_own_and_a_plain_id() {
        let pane = "0123456789abcdef-0123-0123-0123-0123";
        let (a, b) = (key(pane, "api"), key(pane, "api-wt"));
        assert_ne!(a, b);
        assert_eq!(a, key(pane, "api"));
        assert!(is_checkpoint_key(&a) && is_checkpoint_key(&key(pane, "名前 / x")));
    }

    /// Every git takes a while: the round ends in time all the same, before the message and at
    /// the turn's end, and with it what holds up the other chats.
    #[cfg(unix)]
    #[test]
    fn a_round_ends_in_time_however_slow_git_is() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::TempDir::new().unwrap();
        let folder = tmp.path().join("folder");
        let plain = GitCli {
            env: vec![("GIT_CONFIG_GLOBAL".into(), "/dev/null".into())],
            ..GitCli::default()
        };
        for i in 0..6 {
            let dir = folder.join(format!("r{i}"));
            fs::create_dir_all(&dir).unwrap();
            plain.run(&["init", "-q"], &dir, false).unwrap();
        }
        let slow = tmp.path().join("slow-git");
        fs::write(&slow, "#!/bin/sh\nsleep 0.4\nexec git \"$@\"\n").unwrap();
        fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
        let git = GitCli {
            program: slow.to_string_lossy().into_owned(),
            ..plain
        };
        let budget = Duration::from_secs(1);
        for round in [snapshot_all, mark_all] {
            let start = Instant::now();
            round(&git, &folder, "p", "u-1", budget).unwrap();
            // Asking whether the folder is a repository comes on top.
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "{:?}",
                start.elapsed()
            );
        }
    }

    #[test]
    fn those_with_one_reason_share_a_line() {
        let s = [
            Stays::new("api", "a."),
            Stays::new("web", "b."),
            Stays::new("docs", "a."),
        ];
        assert_eq!(stays_text(&s), "api, docs: a.\nweb: b.");
        assert_eq!(stays_text(&[]), "");
    }
}
