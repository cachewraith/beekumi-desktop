//! What a new chat's first screen says about the pane's folder (#176): its changes and last
//! commits, or the repositories directly inside it. Read only (port of `src/main/git-folder.ts`).
//! Anything that fails or takes too long is left out, the screen never waits.
//!
//! Also those repositories for the right panel (#308): [`repos_in`] names them from the disk
//! alone, [`repo_now`] asks one how it is, and [`few_at_once`] keeps a folder of fifty from
//! starting fifty gits.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use beekumi_i18n::t;
use serde::{Deserialize, Serialize};

use crate::files::parse_name_status;
use crate::found::careful;
use crate::git::{git_status, parse_status, GitStatus};
use crate::race::parse_numstat;
use crate::runner::{GitCli, GitRunner};

pub const FOLDER_REPOS_MAX: usize = 50;
const FILES_MAX: usize = 50;
const AT_ONCE: usize = 4;

/// A changed file, by its path from the pane's folder; -1 lines: binary or new.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderFile {
    pub path: String,
    pub status: String,
    pub added: i64,
    pub removed: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderCommit {
    pub sha: String,
    pub subject: String,
    pub time: i64,
}

/// A repository directly inside the folder; its last commit is '' and 0 when it has none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderRepo {
    pub name: String,
    pub branch: Option<String>,
    pub changed: usize,
    pub added: i64,
    pub removed: i64,
    pub subject: String,
    pub time: i64,
}

/// `kind`: `repo` (the folder is in one), `folder` (it isn't), `empty`, or `none` (unreadable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderFacts {
    pub kind: String,
    /// The folder that was read: a pane that just moved is read again.
    pub path: String,
    pub branch: Option<String>,
    pub changed: usize,
    pub added: i64,
    pub removed: i64,
    pub files: Vec<FolderFile>,
    pub commits: Vec<FolderCommit>,
    pub repos: Vec<FolderRepo>,
}

impl FolderFacts {
    fn of(kind: &str, cwd: &Path) -> Self {
        Self {
            kind: kind.into(),
            path: cwd.to_string_lossy().into_owned(),
            branch: None,
            changed: 0,
            added: 0,
            removed: 0,
            files: Vec::new(),
            commits: Vec::new(),
            repos: Vec::new(),
        }
    }

    pub fn none() -> Self {
        Self::of("none", Path::new(""))
    }
}

const STATUS: [&str; 4] = [
    "status",
    "--porcelain=1",
    "--branch",
    "--untracked-files=normal",
];
const NUMSTAT: [&str; 7] = [
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--numstat",
    "-z",
    "HEAD",
];
const NAMES: [&str; 6] = [
    "diff",
    "--no-ext-diff",
    "--no-renames",
    "--name-status",
    "-z",
    "HEAD",
];
const OTHERS: [&str; 7] = [
    "ls-files",
    "--others",
    "--exclude-standard",
    "--full-name",
    "-z",
    "--",
    ":/",
];
const LOG: [&str; 5] = [
    "log",
    "--max-count=3",
    "--format=%h%x1f%ct%x1f%s%x1e",
    "--no-color",
    "HEAD",
];

fn commits(out: &str) -> Vec<FolderCommit> {
    out.split('\x1e')
        .filter_map(|r| {
            let mut f = r.trim_start_matches('\n').split('\x1f');
            let sha = f.next().filter(|s| {
                (4..=40).contains(&s.len())
                    && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })?;
            let time = f.next()?.trim().parse::<i64>().map_or(0, |t| t * 1000);
            Some(FolderCommit {
                sha: sha.into(),
                time,
                subject: f.next().unwrap_or_default().chars().take(300).collect(),
            })
        })
        .collect()
}

fn sums(files: impl Iterator<Item = (i64, i64)>) -> (i64, i64) {
    files.fold((0, 0), |(a, r), (x, y)| (a + x.max(0), r + y.max(0)))
}

fn repo_facts(run: &dyn GitRunner, cwd: &Path) -> Option<FolderFacts> {
    let prefix = run.run(&["rev-parse", "--show-prefix"], cwd, false).ok()?;
    let prefix = prefix.trim_end_matches(['\n', '\r']);
    let status = parse_status(&run.run(&STATUS, cwd, false).ok()?);
    let or = |args: &[&str]| run.run(args, cwd, false).unwrap_or_default();
    let lines: HashMap<String, (i64, i64)> = parse_numstat(&or(&NUMSTAT).replace('\0', "\n"))
        .into_iter()
        .map(|f| (f.path, (f.added, f.removed)))
        .collect();
    let mut all: Vec<FolderFile> = parse_name_status(&or(&NAMES))
        .into_iter()
        .map(|c| {
            let (added, removed) = lines.get(&c.path).copied().unwrap_or((-1, -1));
            FolderFile {
                path: c.path,
                status: c.status,
                added,
                removed,
            }
        })
        .collect();
    all.extend(
        or(&OTHERS)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(|p| FolderFile {
                path: p.into(),
                status: "?".into(),
                added: -1,
                removed: -1,
            }),
    );
    let (added, removed) = sums(all.iter().map(|f| (f.added, f.removed)));
    Some(FolderFacts {
        branch: status.branch,
        changed: status.changed,
        added,
        removed,
        // Paths as the `@` menu writes them, from the pane's folder; what is outside is counted.
        files: all
            .into_iter()
            .filter_map(|f| {
                let path = f.path.strip_prefix(prefix)?.to_string();
                Some(FolderFile { path, ..f })
            })
            .take(FILES_MAX)
            .collect(),
        commits: commits(&or(&LOG)),
        ..FolderFacts::of("repo", cwd)
    })
}

/// A repository directly inside a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Its folder's name: how it is named, and what its paths start with seen from the folder.
    pub name: String,
    pub dir: PathBuf,
}

impl Found {
    /// A path of this repository, seen from the folder around it.
    pub fn outer(&self, path: &str) -> String {
        format!("{}/{path}", self.name)
    }

    /// The same back; None for a path of another repository.
    pub fn inner<'a>(&self, path: &'a str) -> Option<&'a str> {
        path.strip_prefix(self.name.as_str())?.strip_prefix('/')
    }
}

/// The repositories directly inside `folder`, by name, [`FOLDER_REPOS_MAX`] at most: a `.git`
/// folder, or the file a worktree has. Links to elsewhere are not inside it. No git is run.
pub fn repos_in(folder: &Path) -> Vec<Found> {
    let mut found = all_repos_in(folder);
    found.truncate(FOLDER_REPOS_MAX);
    found
}

pub(crate) fn all_repos_in(folder: &Path) -> Vec<Found> {
    let Ok(read) = std::fs::read_dir(folder) else {
        return vec![];
    };
    let mut found: Vec<Found> = read
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.path().join(".git").exists())
        // A name that isn't text can't be written in a path.
        .filter_map(|e| {
            Some(Found {
                name: e.file_name().into_string().ok()?,
                dir: e.path(),
            })
        })
        .collect();
    found.sort_by_cached_key(|f| (f.name.to_lowercase(), f.name.clone()));
    found
}

/// Runs `f` on each, [`AT_ONCE`] at a time: a slow one holds up a quarter of the others at most.
pub fn few_at_once<T: Send>(items: Vec<T>, f: impl Fn(T) + Sync) {
    let queue = Mutex::new(VecDeque::from(items));
    std::thread::scope(|s| {
        for _ in 0..AT_ONCE {
            s.spawn(|| loop {
                // Not in the `let`: the lock would be held while `f` runs.
                let next = queue.lock().unwrap().pop_front();
                let Some(item) = next else { break };
                f(item);
            });
        }
    });
}

/// How a repository found is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoNow {
    pub status: GitStatus,
    /// Lines, of the files git knows.
    pub added: usize,
    pub removed: usize,
}

/// Err: why it can't be read, for its own line. `git` as [`careful`] gives it.
pub fn repo_now(git: &GitCli, dir: &Path) -> Result<RepoNow, String> {
    let status = git_status(git, dir);
    if !status.repo {
        let e = git.run(&["rev-parse", "--show-toplevel"], dir, false).err();
        return Err(e.map_or_else(|| slow(git), |e| e.first_line()));
    }
    let (added, removed) = lines_changed(git, dir, status.changed);
    Ok(RepoNow {
        status,
        added: added as usize,
        removed: removed as usize,
    })
}

fn slow(git: &GitCli) -> String {
    let secs = git.timeout.as_secs();
    t!("git took longer than {secs} seconds.", secs = secs)
}

fn lines_changed(run: &dyn GitRunner, dir: &Path, changed: usize) -> (i64, i64) {
    if changed == 0 {
        return (0, 0);
    }
    let out = run.run(&NUMSTAT, dir, false).unwrap_or_default();
    let files = parse_numstat(&out.replace('\0', "\n"));
    sums(files.iter().map(|f| (f.added, f.removed)))
}

fn nested_repo(git: &GitCli, repo: &Found) -> Option<FolderRepo> {
    let git = careful(git, &repo.dir).ok()?;
    let status = parse_status(&git.run(&STATUS, &repo.dir, false).ok()?);
    let (added, removed) = lines_changed(&git, &repo.dir, status.changed);
    let log = git.run(&LOG, &repo.dir, false).unwrap_or_default();
    let last = commits(&log).into_iter().next();
    let (subject, time) = last.map_or((String::new(), 0), |c| (c.subject, c.time));
    Some(FolderRepo {
        name: repo.name.clone(),
        branch: status.branch,
        changed: status.changed,
        added,
        removed,
        subject,
        time,
    })
}

/// `quick` runs the nested repositories' git: the same one with a short timeout.
pub fn folder_facts(run: &dyn GitRunner, quick: &GitCli, cwd: &Path) -> FolderFacts {
    if let Some(facts) = repo_facts(run, cwd) {
        return facts;
    }
    let Ok(mut read) = std::fs::read_dir(cwd) else {
        return FolderFacts::of("none", cwd);
    };
    if !read.any(|e| e.is_ok_and(|e| e.file_name() != ".DS_Store")) {
        return FolderFacts::of("empty", cwd);
    }
    let found: Mutex<Vec<FolderRepo>> = Mutex::default();
    few_at_once(repos_in(cwd), |repo| {
        if let Some(r) = nested_repo(quick, &repo) {
            found.lock().unwrap().push(r);
        }
    });
    let mut repos = found.into_inner().unwrap();
    // Changed ones first, then the newest commit.
    repos.sort_by(|a, b| {
        (b.changed > 0)
            .cmp(&(a.changed > 0))
            .then(b.time.cmp(&a.time))
            .then(a.name.cmp(&b.name))
    });
    FolderFacts {
        repos,
        ..FolderFacts::of("folder", cwd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::GitCli;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) {
        let cli = GitCli {
            env: vec![
                ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                ("GIT_AUTHOR_NAME".into(), "t".into()),
                ("GIT_AUTHOR_EMAIL".into(), "t@t".into()),
                ("GIT_COMMITTER_NAME".into(), "t".into()),
                ("GIT_COMMITTER_EMAIL".into(), "t@t".into()),
            ],
            ..GitCli::default()
        };
        cli.run(args, dir, false).unwrap();
    }

    fn repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "first commit"]);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wg-folder-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn facts(dir: &Path) -> FolderFacts {
        let git = GitCli::default();
        folder_facts(&git, &git, dir)
    }

    #[test]
    fn a_repository_lists_its_changes_from_the_panes_folder() {
        let dir = scratch("repo");
        repo(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        fs::write(dir.join("sub/new.txt"), "x\n").unwrap();
        let f = facts(&dir);
        assert_eq!(f.kind, "repo");
        assert_eq!(f.branch.as_deref(), Some("main"));
        assert_eq!((f.added, f.removed), (2, 1));
        let paths: Vec<&str> = f.files.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "sub/new.txt"]);
        assert_eq!(f.commits[0].subject, "first commit");
        let sub = facts(&dir.join("sub"));
        assert_eq!(sub.files.len(), 1);
        assert_eq!(sub.files[0].path, "new.txt");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_of_repositories_puts_changed_ones_first() {
        let dir = scratch("folder");
        repo(&dir.join("aaa"));
        repo(&dir.join("zzz"));
        fs::write(dir.join("zzz/a.txt"), "one\n").unwrap();
        fs::create_dir_all(dir.join("plain")).unwrap();
        let f = facts(&dir);
        assert_eq!(f.kind, "folder");
        let names: Vec<&str> = f.repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["zzz", "aaa"]);
        assert_eq!((f.repos[0].changed, f.repos[0].removed), (1, 1));
        assert_eq!(f.repos[1].subject, "first commit");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_path_is_one_repositorys_seen_from_the_folder() {
        let r = Found {
            name: "api".into(),
            dir: "/a/api".into(),
        };
        assert_eq!(r.outer("src/a.rs"), "api/src/a.rs");
        assert_eq!(r.inner("api/src/a.rs"), Some("src/a.rs"));
        assert_eq!(r.inner("api2/src/a.rs"), None);
        assert_eq!(r.inner("api"), None);
    }

    #[test]
    fn a_slow_one_does_not_hold_up_the_others() {
        let done = Mutex::new(vec![]);
        few_at_once((0..20).collect(), |i: u32| {
            if i == 0 {
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            done.lock().unwrap().push(i);
        });
        let done = done.into_inner().unwrap();
        assert_eq!(done.len(), 20);
        assert_eq!(done.last(), Some(&0));
    }

    #[test]
    fn empty_and_missing_folders() {
        let dir = scratch("empty");
        assert_eq!(facts(&dir).kind, "empty");
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(facts(&dir).kind, "none");
    }
}
