//! git's state of each file in the tree: `git status` in one call, by path from the project's
//! folder, and carried up so a closed folder says something in it changed. A folder with
//! repositories in it (#308) has the marks of each, and their branches.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use beekumi_git::{careful, few_at_once, repos_in, GitCli, GitRunner};

use crate::place;

/// What the tree marks a file with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    /// Not tracked yet.
    New,
    Changed,
    Conflict,
}

impl Mark {
    pub fn letter(self) -> &'static str {
        match self {
            Mark::New => "U",
            Mark::Changed => "M",
            Mark::Conflict => "!",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Mark::New => "new",
            Mark::Changed => "changed",
            Mark::Conflict => "in conflict",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct States {
    files: HashMap<String, Mark>,
    folders: HashMap<String, Mark>,
    /// Untracked folders, listed by git as one: everything in them is new.
    whole: Vec<String>,
    /// The branch of each repository in the folder, by its folder's name.
    branches: HashMap<String, String>,
}

impl States {
    /// The branch the folder `rel` is on, when it is a repository of its own.
    pub fn branch(&self, rel: &str) -> Option<&str> {
        self.branches.get(rel).map(String::as_str)
    }

    /// Adds what a repository in the folder `name` says of its own files.
    fn take(&mut self, name: &str, its: States, branch: Option<String>) {
        let out = |rel: String| match rel.as_str() {
            "" => name.to_string(),
            rel => format!("{name}/{rel}"),
        };
        for (rel, mark) in its.files {
            self.add(&out(rel), mark);
        }
        self.whole.extend(its.whole.into_iter().map(out));
        self.branches.extend(branch.map(|b| (name.to_string(), b)));
    }

    /// The mark of the file or folder `rel`.
    pub fn of(&self, rel: &str) -> Option<Mark> {
        self.files
            .get(rel)
            .or_else(|| self.folders.get(rel))
            .copied()
            .or_else(|| {
                self.whole
                    .iter()
                    .any(|d| place::within(rel, d))
                    .then_some(Mark::New)
            })
    }

    fn add(&mut self, rel: &str, mark: Mark) {
        for dir in place::above(rel) {
            let at = self.folders.entry(dir.to_string()).or_insert(mark);
            *at = (*at).max(mark);
        }
        self.files.insert(rel.to_string(), mark);
    }
}

/// `git status --porcelain -z`: paths from the repository's top, of which `prefix` (`app/`, or
/// empty) is the project's folder.
pub fn parse(out: &str, prefix: &str) -> States {
    let mut s = States::default();
    let mut parts = out.split('\0');
    while let Some(line) = parts.next().filter(|l| l.len() > 3) {
        let (Some(xy), Some(path)) = (line.get(..2), line.get(3..)) else {
            continue;
        };
        if xy.contains(['R', 'C']) {
            // Where a renamed file was: it isn't there any more.
            parts.next();
        }
        let mark = match xy {
            "??" => Mark::New,
            "!!" => continue,
            "DD" | "AA" => Mark::Conflict,
            _ if xy.contains('U') => Mark::Conflict,
            _ => Mark::Changed,
        };
        match path.strip_prefix(prefix) {
            Some("") => s.whole.push(String::new()),
            Some(rel) => match rel.strip_suffix('/') {
                Some(dir) => {
                    s.add(dir, mark);
                    s.whole.push(dir.to_string());
                }
                None => s.add(rel, mark),
            },
            // The project is inside a folder that is new as a whole.
            None if path.ends_with('/') && prefix.starts_with(path) => s.whole.push(String::new()),
            None => {}
        }
    }
    s
}

/// Longer than this and a repository in the folder has no marks: the others show theirs.
const LIMIT: Duration = Duration::from_secs(8);

/// The state of every changed file under `root`; of the repositories in it when it is none.
pub fn read(git: &GitCli, root: &Path) -> States {
    if let Some(states) = read_one(git, root) {
        return states;
    }
    if root.join(".git").exists() {
        return States::default();
    }
    let git = GitCli {
        timeout: LIMIT,
        ..git.clone()
    };
    let all = Mutex::new(States::default());
    few_at_once(repos_in(root), |at| {
        // These were found, not opened: their config must start nothing (`careful`).
        let Ok(git) = careful(&git, &at.dir) else {
            return;
        };
        let head = ["symbolic-ref", "--quiet", "--short", "HEAD"];
        let branch = git.run(&head, &at.dir, false).ok();
        let branch = branch.map(|b| b.trim().to_string());
        let its = read_one(&git, &at.dir).unwrap_or_default();
        if let Ok(mut all) = all.lock() {
            all.take(&at.name, its, branch.filter(|b| !b.is_empty()));
        }
    });
    let mut all = all.into_inner().unwrap_or_default();
    // They answer in any order: the same marks must compare the same.
    all.whole.sort();
    all
}

fn read_one(git: &dyn GitRunner, root: &Path) -> Option<States> {
    let prefix = git.run(&["rev-parse", "--show-prefix"], root, false).ok()?;
    let args = ["status", "--porcelain", "-z", "-unormal", "--", "."];
    let out = match git.run(&args, root, false) {
        Ok(out) => out,
        // Past the runner's buffer: the marks that came first are still right.
        Err(e) => match e.overflow_output() {
            Some(part) => part[..part.rfind('\0').map_or(0, |i| i + 1)].to_string(),
            None => return Some(States::default()),
        },
    };
    Some(parse(&out, prefix.trim_end_matches(['\n', '\r'])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_files_and_the_folders_above_them() {
        let s = parse(
            " M src/a.rs\0?? src/new/\0R  b.rs\0old/b.rs\0UU src/deep/c.rs\0D  gone.rs\0",
            "",
        );
        assert_eq!(s.of("src/a.rs"), Some(Mark::Changed));
        assert_eq!(s.of("src/new"), Some(Mark::New));
        assert_eq!(s.of("src/new/x/y.rs"), Some(Mark::New));
        assert_eq!(s.of("b.rs"), Some(Mark::Changed));
        assert_eq!(s.of("old"), None);
        assert_eq!(s.of("src/deep/c.rs"), Some(Mark::Conflict));
        assert_eq!(s.of("src"), Some(Mark::Conflict));
        assert_eq!(s.of("README.md"), None);
        // Something new under a name that starts the same is not in the new folder.
        assert_eq!(s.of("src/newer.rs"), None);
    }

    #[test]
    fn a_repository_in_the_folder_marks_its_files_under_its_name() {
        let mut s = States::default();
        s.take(
            "api",
            parse(" M src/a.rs\0?? new/\0", ""),
            Some("main".into()),
        );
        s.take("web", parse("", ""), None);
        assert_eq!(s.of("api/src/a.rs"), Some(Mark::Changed));
        assert_eq!(s.of("api"), Some(Mark::Changed));
        assert_eq!(s.of("api/new/x"), Some(Mark::New));
        assert_eq!(s.of("web"), None);
        assert_eq!(s.of("src/a.rs"), None);
        assert_eq!((s.branch("api"), s.branch("web")), (Some("main"), None));
    }

    #[test]
    fn a_project_inside_the_repository_reads_its_own_paths() {
        let s = parse(" M app/a.rs\0 M lib/b.rs\0?? app/c/\0", "app/");
        assert_eq!(s.of("a.rs"), Some(Mark::Changed));
        assert_eq!(s.of("c/d.rs"), Some(Mark::New));
        assert_eq!(s.of("b.rs"), None);
        assert_eq!(parse("?? app/\0", "app/").of("x"), Some(Mark::New));
        assert_eq!(parse("?? app/\0", "app/web/").of("x"), Some(Mark::New));
    }
}
