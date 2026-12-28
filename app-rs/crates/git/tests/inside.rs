//! A folder with several repositories inside (#308), with real git: which are found, that each
//! action touches only the one it names, and that a repository nobody opened can't start a
//! program with its own config only because its parent was opened. Real git with an empty
//! global config (as tests/real_git.rs), so the user's own config can't change results.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use beekumi_git::*;
use tempfile::{NamedTempFile, TempDir};

struct Git {
    cli: GitCli,
    _config: NamedTempFile,
}

impl Git {
    fn new() -> Self {
        let config = NamedTempFile::new().unwrap();
        let env = [
            ("GIT_AUTHOR_NAME", "t"),
            ("GIT_AUTHOR_EMAIL", "t@t"),
            ("GIT_COMMITTER_NAME", "t"),
            ("GIT_COMMITTER_EMAIL", "t@t"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .chain([(
            "GIT_CONFIG_GLOBAL".to_string(),
            config.path().to_string_lossy().into_owned(),
        )])
        .collect();
        let cli = GitCli {
            timeout: Duration::from_secs(30),
            slow_timeout: Duration::from_secs(60),
            env,
            ..GitCli::default()
        };
        Self {
            cli,
            _config: config,
        }
    }

    fn run(&self, args: &[&str], cwd: &Path) -> String {
        self.cli
            .run(args, cwd, true)
            .unwrap_or_else(|e| panic!("git {args:?}: {}", e.first_line()))
    }

    /// `<folder>/<name>` on `main` with one commit of a.txt.
    fn repo(&self, folder: &Path, name: &str) -> PathBuf {
        let dir = folder.join(name);
        fs::create_dir_all(&dir).unwrap();
        self.run(&["init", "-q", "-b", "main"], &dir);
        fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        self.run(&["add", "-A"], &dir);
        self.run(&["commit", "-q", "-m", "first"], &dir);
        dir
    }

    /// Everything about a repository that an action on another one must leave as it is.
    fn state(&self, dir: &Path) -> String {
        [
            self.run(&["for-each-ref"], dir),
            self.run(&["symbolic-ref", "HEAD"], dir),
            self.run(&["status", "--porcelain"], dir),
            self.run(&["diff", "HEAD"], dir),
            self.run(&["stash", "list"], dir),
        ]
        .join("\n--\n")
    }
}

fn temp() -> (TempDir, PathBuf) {
    let t = TempDir::new().unwrap();
    let p = dunce::canonicalize(t.path()).unwrap();
    (t, p)
}

fn names(found: &[Found]) -> Vec<&str> {
    found.iter().map(|f| f.name.as_str()).collect()
}

#[test]
fn repositories_are_found_one_level_down_by_name() {
    let git = Git::new();
    let (_t, a) = temp();
    assert_eq!(repos_in(&a), []);
    git.repo(&a, "web");
    assert_eq!(names(&repos_in(&a)), ["web"]);
    git.repo(&a, "Api");
    git.repo(&a, "docs");
    // Not a repository, one level too deep, and a file.
    git.repo(&a.join("group"), "deep");
    fs::write(a.join("notes.md"), "x").unwrap();
    // A worktree has a `.git` file.
    git.run(
        &["worktree", "add", "-q", "-b", "side", "../web-side"],
        &a.join("web"),
    );
    let found = repos_in(&a);
    assert_eq!(names(&found), ["Api", "docs", "web", "web-side"]);
    let side = careful(&git.cli, &found[3].dir).unwrap();
    let now = repo_now(&side, &found[3].dir).unwrap();
    assert_eq!(now.status.branch.as_deref(), Some("side"));
    assert!(repos_in(&a.join("gone")).is_empty());
}

#[cfg(unix)]
#[test]
fn a_link_to_a_repository_elsewhere_is_not_inside() {
    let git = Git::new();
    let ((_t, a), (_u, b)) = (temp(), temp());
    let out = git.repo(&b, "out");
    std::os::unix::fs::symlink(out, a.join("link")).unwrap();
    assert!(repos_in(&a).is_empty());
}

#[test]
fn at_most_fifty_are_listed() {
    let (_t, a) = temp();
    for i in 0..60 {
        fs::create_dir_all(a.join(format!("r{i:02}/.git"))).unwrap();
    }
    let found = repos_in(&a);
    assert_eq!(found.len(), FOLDER_REPOS_MAX);
    assert_eq!(found[49].name, "r49");
}

#[test]
fn broken_ones_say_why_and_the_rest_still_show() {
    let git = Git::new();
    let (_t, a) = temp();
    let good = git.repo(&a, "good");
    fs::write(good.join("a.txt"), "one\nTWO\nthree\n").unwrap();
    fs::write(good.join("new.txt"), "x\n").unwrap();
    // No commit yet.
    let unborn = a.join("unborn");
    fs::create_dir(&unborn).unwrap();
    git.run(&["init", "-q", "-b", "trunk"], &unborn);
    fs::write(unborn.join("x.txt"), "x\n").unwrap();
    // An empty `.git`, and a worktree whose repository is gone.
    fs::create_dir_all(a.join("empty/.git")).unwrap();
    fs::create_dir_all(a.join("lost")).unwrap();
    fs::write(a.join("lost/.git"), "gitdir: /nowhere/at/all\n").unwrap();
    // Its files are somewhere else: they are not this folder's.
    let away = git.repo(&a, "away");
    let (_u, other) = temp();
    fs::write(other.join("private.txt"), "x").unwrap();
    git.run(&["config", "core.worktree", other.to_str().unwrap()], &away);

    let all: Mutex<Vec<(String, Result<RepoNow, String>)>> = Mutex::default();
    few_at_once(repos_in(&a), |r| {
        let now = careful(&git.cli, &r.dir).and_then(|g| repo_now(&g, &r.dir));
        all.lock().unwrap().push((r.name, now));
    });
    let all = all.into_inner().unwrap();
    let of = |name: &str| all.iter().find(|(n, _)| n == name).unwrap().1.clone();
    assert_eq!(all.len(), 5);
    let now = of("good").unwrap();
    assert_eq!(now.status.branch.as_deref(), Some("main"));
    assert_eq!((now.status.changed, now.added, now.removed), (2, 2, 1));
    let now = of("unborn").unwrap();
    assert_eq!(now.status.branch.as_deref(), Some("trunk"));
    assert_eq!((now.status.changed, now.added), (1, 0));
    assert!(of("empty").unwrap_err().contains("not a git repository"));
    assert!(!of("lost").unwrap_err().is_empty());
    assert!(of("away").unwrap_err().contains("another folder"));
}

/// A program that would leave `mark` behind if git ran it, as git config takes it. It hands on
/// its input, so a filter that ran would not fail.
#[cfg(unix)]
fn trap(dir: &Path, mark: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let file = dir.join("trap.sh");
    let text = format!(
        "#!/bin/sh\necho \"$0 $*\" >> '{}'\nexec cat \"$@\"\n",
        mark.display()
    );
    fs::write(&file, text).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    file.to_string_lossy().into_owned()
}

/// Every way a repository's own files can name a program for git to run while it only shows
/// something.
#[cfg(unix)]
fn booby_trap(git: &Git, dir: &Path, trap: &str) {
    for (key, value) in [
        ("core.fsmonitor", trap),
        ("core.pager", trap),
        ("core.sshCommand", trap),
        ("core.askPass", trap),
        ("diff.external", trap),
        ("diff.evil.command", trap),
        ("diff.evil.textconv", trap),
        ("filter.evil.clean", trap),
        ("filter.evil.smudge", trap),
        ("filter.evil2.process", trap),
        ("filter.evil.required", "true"),
        ("log.showSignature", "true"),
        ("gpg.program", trap),
        ("gpg.ssh.program", trap),
        ("core.hooksPath", "hooks"),
        ("hook.evil.command", trap),
    ] {
        git.run(&["config", key, value], dir);
    }
    // Hooks the config itself defines (git 2.54 and later).
    for event in ["post-index-change", "reference-transaction"] {
        git.run(&["config", "--add", "hook.evil.event", event], dir);
    }
    fs::create_dir(dir.join("hooks")).unwrap();
    for hook in [
        "post-index-change",
        "reference-transaction",
        "post-checkout",
        "pre-commit",
        "fsmonitor-watchman",
    ] {
        fs::copy(trap, dir.join("hooks").join(hook)).unwrap();
        fs::copy(trap, dir.join(".git/hooks").join(hook)).unwrap();
    }
    fs::write(
        dir.join(".gitattributes"),
        "*.txt diff=evil filter=evil\n*.md diff=evil filter=evil2\n",
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn looking_at_a_found_repository_runs_none_of_its_programs() {
    let git = Git::new();
    let ((_t, a), (_u, out)) = (temp(), temp());
    let dir = git.repo(&a, "evil");
    fs::write(dir.join("b.md"), "one\n").unwrap();
    git.run(&["add", "-A"], &dir);
    // A signed commit, as far as `log --show-signature` can tell.
    git.run(&["commit", "-q", "-m", "second"], &dir);
    let raw = git.run(&["cat-file", "commit", "HEAD"], &dir);
    let sig = "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n xx\n -----END PGP SIGNATURE-----\n\n";
    fs::write(out.join("commit"), raw.replacen("\n\n", sig, 1)).unwrap();
    let file = out.join("commit");
    let args = ["hash-object", "-t", "commit", "-w", file.to_str().unwrap()];
    let signed = git.run(&args, &dir);
    git.run(&["reset", "-q", "--hard", signed.trim()], &dir);
    // A submodule of its own, with the same traps.
    let sub = git.repo(&dir, "sub");
    git.run(&["add", "sub"], &dir);
    git.run(&["commit", "-q", "-m", "sub"], &dir);

    let mark = out.join("ran");
    let trap = trap(&out, &mark);
    booby_trap(&git, &dir, &trap);
    booby_trap(&git, &sub, &trap);
    fs::write(sub.join("a.txt"), "changed\n").unwrap();
    fs::write(dir.join("a.txt"), "one\nTWO\n").unwrap();
    fs::write(dir.join("b.md"), "two\n").unwrap();
    fs::write(dir.join("new.txt"), "x\n").unwrap();

    // The traps work: the user's git, for a repository they opened, is not held back.
    let _ = git.cli.run(&["status"], &dir, false);
    assert!(mark.exists(), "the traps are not set");
    fs::remove_file(&mark).unwrap();

    let ran = |what: &str| {
        let by = fs::read_to_string(&mark).unwrap_or_default();
        assert!(by.is_empty(), "{what} ran {by}");
    };
    let g = careful(&git.cli, &dir).unwrap();
    ran("careful");
    let now = repo_now(&g, &dir).unwrap();
    assert!(now.status.changed >= 3);
    ran("repo_now");
    let d = git_diff(&g, &dir, false).unwrap();
    assert!(d.patch.contains("+TWO"), "{}", d.patch);
    ran("git_diff");
    git_diff(&g, &dir, true).unwrap();
    ran("git_diff -w");
    let log = git_log(&g, &dir, 0).unwrap();
    assert_eq!(log.commits.len(), 3);
    ran("git_log");
    for c in &log.commits {
        git_show(&g, &dir, &c.sha).unwrap();
        ran("git_show");
    }
    let _ = branch_diff(&g, &dir, false);
    ran("branch_diff");
    list_branches(&g, &dir).unwrap();
    ran("list_branches");
    let c = comments::Comment {
        id: "c".into(),
        at: comments::At::Head,
        path: "a.txt".into(),
        start: 2,
        end: 2,
        text: "why".into(),
        state: Default::default(),
        anchor: Default::default(),
        head: None,
    };
    comments::widen(&g, &dir, &mut c.clone());
    comments::track(&g, &dir, &[c]);
    ran("comments");
    draft::commit_input(&g, &dir, None).unwrap();
    ran("commit_input");
    let quick = GitCli {
        timeout: Duration::from_secs(20),
        ..git.cli.clone()
    };
    let facts = folder_facts(&git.cli, &quick, &a);
    assert_eq!(facts.repos.len(), 1);
    ran("folder_facts");
}

#[cfg(unix)]
#[test]
fn a_look_never_fetches_what_a_partial_clone_left_out() {
    let git = Git::new();
    let ((_t, a), (_u, out)) = (temp(), temp());
    let origin = git.repo(&out, "origin");
    git.run(&["config", "uploadpack.allowFilter", "true"], &origin);
    let url = format!("file://{}", origin.display());
    git.run(
        &[
            "clone",
            "-q",
            "--no-checkout",
            "--filter=blob:none",
            &url,
            "part",
        ],
        &a,
    );
    let dir = a.join("part");
    let mark = out.join("ran");
    let trap = trap(&out, &mark);
    git.run(&["config", "remote.origin.uploadpack", &trap], &dir);
    fs::write(dir.join("a.txt"), "changed\n").unwrap();
    let g = careful(&git.cli, &dir).unwrap();
    let _ = repo_now(&g, &dir);
    let _ = git_diff(&g, &dir, false);
    let _ = git_log(&g, &dir, 0);
    assert!(!mark.exists());
    // The user's git would have.
    let _ = git.cli.run(&["diff", "HEAD"], &dir, false);
    assert!(mark.exists());
}

#[test]
fn an_action_touches_only_the_repository_it_names() {
    let git = Git::new();
    let ((_t, a), (_u, out)) = (temp(), temp());
    let dirs: Vec<PathBuf> = ["one", "two", "three"]
        .iter()
        .map(|n| {
            let dir = git.repo(&a, n);
            let bare = out.join(format!("{n}.git"));
            git.run(
                &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
                &a,
            );
            git.run(&["remote", "add", "origin", bare.to_str().unwrap()], &dir);
            git.run(&["push", "-q", "-u", "origin", "main"], &dir);
            fs::write(dir.join("a.txt"), format!("{n}\n")).unwrap();
            fs::write(dir.join("new.txt"), "x\n").unwrap();
            dir
        })
        .collect();
    let two = &dirs[1];
    let others = || (git.state(&dirs[0]), git.state(&dirs[2]));
    let before = others();
    let same = |what: &str| assert_eq!(others(), before, "{what}");

    commit_files(&git.cli, two, "only new", &["new.txt".into()]).unwrap();
    same("commit of one file");
    commit_all(&git.cli, two, "the rest").unwrap();
    same("commit");
    push_branch(&git.cli, two).unwrap();
    same("push");
    // Someone else's commit to pull.
    let theirs = out.join("theirs");
    git.run(&["clone", "-q", "two.git", "theirs"], &out);
    fs::write(theirs.join("b.txt"), "b\n").unwrap();
    git.run(&["add", "-A"], &theirs);
    git.run(&["commit", "-q", "-m", "theirs"], &theirs);
    git.run(&["push", "-q"], &theirs);
    pull_branch(&git.cli, two).unwrap();
    assert!(two.join("b.txt").exists());
    same("pull");
    switch_branch(&git.cli, two, &SwitchTarget::Create("side".into())).unwrap();
    same("switch branch");
    fs::write(two.join("a.txt"), "again\n").unwrap();
    let d = git_diff(&git.cli, two, false).unwrap();
    discard_file(&git.cli, two, "a.txt", &d.changes[0].stamp).unwrap();
    assert_eq!(git.run(&["status", "--porcelain"], two), "");
    same("discard");
    assert_eq!(git.run(&["log", "--format=%s"], &dirs[0]).trim(), "first");
}
