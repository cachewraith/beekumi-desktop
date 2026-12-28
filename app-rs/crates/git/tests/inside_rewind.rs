//! Checkpoints and rewinds of a chat in a folder with several repositories inside (#308), with
//! real git: each goes back to its own checkpoint, those that can't are named, nothing is
//! written while one of them can't go, and one that fails on the way is said. Real git with an
//! empty global config (as tests/real_git.rs), so the user's own config can't change results.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use beekumi_git::*;
use tempfile::{NamedTempFile, TempDir};

struct Folder {
    cli: GitCli,
    dir: PathBuf,
    _config: NamedTempFile,
    _tmp: TempDir,
}

impl Folder {
    fn new() -> Self {
        let config = NamedTempFile::new().unwrap();
        let global = config.path().to_string_lossy().into_owned();
        let env = [
            ("GIT_AUTHOR_NAME", "t"),
            ("GIT_AUTHOR_EMAIL", "t@t"),
            ("GIT_COMMITTER_NAME", "t"),
            ("GIT_COMMITTER_EMAIL", "t@t"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", &global),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let tmp = TempDir::new().unwrap();
        Folder {
            cli: GitCli {
                timeout: Duration::from_secs(30),
                slow_timeout: Duration::from_secs(60),
                env: env.to_vec(),
                ..GitCli::default()
            },
            dir: dunce::canonicalize(tmp.path()).unwrap(),
            _config: config,
            _tmp: tmp,
        }
    }

    /// Three repositories, one commit of a.txt in each, and a file beside them.
    fn three() -> Self {
        let f = Self::new();
        for name in ["api", "docs", "web"] {
            f.repo(name);
        }
        f.write("notes.md", "mine\n");
        f
    }

    fn git(&self, name: &str, args: &[&str]) -> String {
        self.cli
            .run(args, &self.dir.join(name), true)
            .unwrap_or_else(|e| panic!("git {args:?}: {}", e.first_line()))
    }

    fn repo(&self, name: &str) {
        fs::create_dir_all(self.dir.join(name)).unwrap();
        self.git(name, &["init", "-q", "-b", "main"]);
        self.write(&format!("{name}/a.txt"), &format!("{name} one\n"));
        self.git(name, &["add", "-A"]);
        self.git(name, &["commit", "-q", "-m", "first"]);
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn read(&self, rel: &str) -> Option<String> {
        fs::read_to_string(self.dir.join(rel)).ok()
    }

    /// HEAD, branches, stashes, the index and the changes of a repository.
    fn state(&self, name: &str) -> String {
        [
            &["rev-parse", "HEAD"][..],
            &["for-each-ref", "refs/heads", "refs/tags", "refs/stash"],
            &["status", "--porcelain"],
            &["ls-files", "--stage"],
        ]
        .map(|args| self.git(name, args))
        .join("--\n")
    }

    fn snapshot(&self, turn: &str) {
        snapshot_folder(&self.cli, &self.dir, "p1", turn).unwrap();
    }

    fn end(&self, turn: &str) {
        mark_folder_end(&self.cli, &self.dir, "p1", turn).unwrap();
    }

    fn preview(&self, turn: &str) -> Result<FolderPlan, Unavailable> {
        preview_folder(&self.cli, &self.dir, "p1", turn)
    }

    fn rewind(&self, turn: &str, plan: &FolderPlan) -> Result<FolderRewound, Unavailable> {
        rewind_folder(&self.cli, &self.dir, "p1", turn, plan, Some(turn))
    }
}

fn paths(files: &[RewindFile]) -> Vec<&str> {
    files.iter().map(|f| f.path.as_str()).collect()
}

fn stays(plan: &FolderPlan) -> Vec<(&str, &str)> {
    let s = plan.stays.iter();
    s.map(|s| (s.name.as_str(), s.why.as_str())).collect()
}

const NONE: &str = "no checkpoint for this message.";

#[test]
fn a_rewind_puts_each_repository_back_and_names_it() {
    let f = Folder::three();
    f.write("web/draft.txt", "not committed\n");
    f.snapshot("u-1");
    let before = ["api", "docs", "web"].map(|n| f.state(n));
    f.write("api/a.txt", "changed\n");
    f.write("web/src/new.txt", "new\n");
    fs::remove_file(f.dir.join("web/draft.txt")).unwrap();
    f.end("u-1");
    f.write("api/a.txt", "changed by hand\n");
    f.write("notes.md", "changed\n");

    let plan = f.preview("u-1").unwrap();
    let files = ["api/a.txt", "web/draft.txt", "web/src/new.txt"];
    assert_eq!(paths(&plan.plan.files), files);
    assert_eq!(plan.plan.outside, ["api/a.txt"]);
    assert_eq!(plan.changes(), ["api", "web"]);
    assert_eq!(plan.parts.len(), 3);
    assert_eq!((stays(&plan), &plan.moved), (vec![], &vec![]));

    let done = f.rewind("u-1", &plan).unwrap();
    assert_eq!(done.done, ["api", "web"]);
    assert_eq!((paths(&done.files), done.failed), (files.to_vec(), vec![]));
    assert_eq!(f.read("api/a.txt").as_deref(), Some("api one\n"));
    assert_eq!(f.read("web/draft.txt").as_deref(), Some("not committed\n"));
    assert!(!f.dir.join("web/src").exists());
    assert_eq!(["api", "docs", "web"].map(|n| f.state(n)), before);
    // What is in no repository stays.
    assert_eq!(f.read("notes.md").as_deref(), Some("changed\n"));

    // Once more there is nothing to do, and its own files are no work from outside.
    let plan = f.preview("u-1").unwrap();
    assert!(plan.plan.files.is_empty() && plan.plan.outside.is_empty());
    assert_eq!(f.rewind("u-1", &plan).unwrap(), FolderRewound::default());
}

#[test]
fn a_moved_branch_is_named() {
    let f = Folder::three();
    f.snapshot("u-1");
    f.write("web/a.txt", "two\n");
    f.git("web", &["commit", "-qam", "second"]);
    let plan = f.preview("u-1").unwrap();
    assert!(plan.plan.head_moved);
    assert_eq!(plan.moved, ["web"]);
}

#[test]
fn two_work_trees_of_one_repository_keep_apart() {
    let f = Folder::three();
    f.git("api", &["worktree", "add", "-q", "-b", "fix", "../api-fix"]);
    f.write("api/a.txt", "in api\n");
    f.write("api-fix/a.txt", "in the work tree\n");
    f.snapshot("u-1");
    f.write("api/a.txt", "x\n");
    f.write("api-fix/a.txt", "y\n");
    f.end("u-1");
    for (name, text) in [("api", "+x"), ("api-fix", "+y")] {
        let all = repos_in(&f.dir);
        let at = all.iter().find(|r| r.name == name).unwrap();
        let git = careful(&f.cli, &at.dir).unwrap();
        let d = turn_diff_in(&git, at, "p1", false).unwrap();
        assert!(d.patch.contains(text) && !d.live, "{}", d.patch);
    }
    let plan = f.preview("u-1").unwrap();
    assert_eq!(plan.changes(), ["api", "api-fix"]);
    f.rewind("u-1", &plan).unwrap();
    assert_eq!(f.read("api/a.txt").as_deref(), Some("in api\n"));
    let fix = f.read("api-fix/a.txt");
    assert_eq!(fix.as_deref(), Some("in the work tree\n"));
}

#[test]
fn those_that_have_no_part_in_it_are_named_with_the_reason() {
    let f = Folder::three();
    // No commit yet: it has a checkpoint all the same.
    fs::create_dir(f.dir.join("empty")).unwrap();
    f.git("empty", &["init", "-q"]);
    fs::create_dir_all(f.dir.join("broken/.git")).unwrap();
    f.snapshot("u-1");
    f.write("empty/x.txt", "x\n");
    f.write("web/a.txt", "changed\n");
    fs::remove_dir_all(f.dir.join("docs")).unwrap();
    f.repo("since");
    f.write("since/a.txt", "changed\n");

    let plan = f.preview("u-1").unwrap();
    assert_eq!(paths(&plan.plan.files), ["empty/x.txt", "web/a.txt"]);
    let stays = stays(&plan);
    let names: Vec<&str> = stays.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["broken", "since", "docs"]);
    assert!(stays[0].1.contains("not a git repository"), "{stays:?}");
    assert_eq!(stays[1].1, NONE);
    assert_eq!(stays[2].1, "no longer in this folder.");

    f.rewind("u-1", &plan).unwrap();
    assert!(!f.dir.join("empty/x.txt").exists());
    assert_eq!(f.read("since/a.txt").as_deref(), Some("changed\n"));
}

#[test]
fn a_checkpoint_of_an_older_conversation_is_not_taken_for_this_one() {
    let f = Folder::three();
    f.write("web/a.txt", "of the first conversation\n");
    f.snapshot("u-1");
    // The next conversation counts from one again, and web can't be read just then.
    f.write("web/a.txt", "of the second\n");
    f.write("api/a.txt", "of the second\n");
    let (head, away) = (f.dir.join("web/.git/HEAD"), f.dir.join("web/.git/HEAD.x"));
    fs::rename(&head, &away).unwrap();
    f.snapshot("u-1");
    fs::rename(&away, &head).unwrap();
    f.write("api/a.txt", "changed\n");

    let plan = f.preview("u-1").unwrap();
    assert_eq!(paths(&plan.plan.files), ["api/a.txt"]);
    assert_eq!(stays(&plan), [("web", NONE)]);
    f.rewind("u-1", &plan).unwrap();
    assert_eq!(f.read("web/a.txt").as_deref(), Some("of the second\n"));
    assert_eq!(f.read("api/a.txt").as_deref(), Some("of the second\n"));
}

#[test]
fn while_one_cant_go_back_nothing_is_written() {
    let f = Folder::three();
    f.snapshot("u-1");
    f.write("api/a.txt", "changed\n");
    f.write("web/a.txt", "changed\n");
    let plan = f.preview("u-1").unwrap();
    let refs = f.git("web", &["for-each-ref", "--format=%(refname)", CHECKPOINTS]);
    for name in refs.lines() {
        f.git("web", &["update-ref", "-d", name]);
    }
    let Err(Unavailable::Failed(why)) = f.rewind("u-1", &plan) else {
        panic!("it went back");
    };
    assert_eq!(why, format!("Nothing was rewound. web: {NONE}"));
    assert_eq!(f.read("api/a.txt").as_deref(), Some("changed\n"));
    // Another message by that name since the plan was read: not the one agreed to.
    f.snapshot("u-1");
    assert!(f.rewind("u-1", &plan).is_err());
    assert_eq!(f.read("api/a.txt").as_deref(), Some("changed\n"));
}

const CHECKPOINTS: &str = "refs/wraithgrid/checkpoints";

/// A folder that can't be written to stops one repository on the way: the others go back, it
/// is named, and the same rewind finishes the work once it can.
#[cfg(unix)]
#[test]
fn one_that_fails_on_the_way_is_said_and_can_be_finished() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folder::three();
    f.write("docs/sub/b.txt", "as it was\n");
    f.snapshot("u-1");
    for name in ["api/a.txt", "docs/sub/b.txt", "web/a.txt"] {
        f.write(name, "changed\n");
    }
    let plan = f.preview("u-1").unwrap();
    let sub = f.dir.join("docs/sub");
    let mode = |m| fs::set_permissions(&sub, fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    if fs::write(sub.join("probe"), "").is_ok() {
        // As root nothing is refused.
        return;
    }
    let done = f.rewind("u-1", &plan).unwrap();
    mode(0o755);
    assert_eq!(done.done, ["api", "web"]);
    let failed: Vec<&str> = done.failed.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(failed, ["docs"]);
    assert!(!done.failed[0].why.is_empty());
    assert_eq!(f.read("web/a.txt").as_deref(), Some("web one\n"));
    assert_eq!(f.read("docs/sub/b.txt").as_deref(), Some("changed\n"));

    let plan = f.preview("u-1").unwrap();
    assert_eq!(plan.changes(), ["docs"]);
    let done = f.rewind("u-1", &plan).unwrap();
    assert_eq!((done.done, done.failed), (vec!["docs".into()], vec![]));
    assert_eq!(f.read("docs/sub/b.txt").as_deref(), Some("as it was\n"));
}

#[test]
fn none_one_and_more_than_fifty() {
    let f = Folder::new();
    f.snapshot("u-1");
    assert_eq!(f.preview("u-1").unwrap_err(), Unavailable::NotGit);
    f.repo("only");
    assert_eq!(f.preview("u-1").unwrap_err(), Unavailable::Missing);
    f.snapshot("u-2");
    f.write("only/a.txt", "changed\n");
    let plan = f.preview("u-2").unwrap();
    assert_eq!(plan.changes(), ["only"]);
    f.rewind("u-2", &plan).unwrap();
    assert_eq!(f.read("only/a.txt").as_deref(), Some("only one\n"));

    for i in 0..50 {
        let name = format!("r{i:02}");
        fs::create_dir(f.dir.join(&name)).unwrap();
        f.git(&name, &["init", "-q"]);
    }
    let plan = {
        f.snapshot("u-3");
        f.preview("u-3").unwrap()
    };
    let last = plan.stays.last().unwrap();
    assert_eq!(last.name, "r49");
    assert!(last.why.contains("first 50"), "{}", last.why);
}

#[test]
fn a_folder_that_is_a_repository_is_as_it_was() {
    let f = Folder::new();
    f.repo("mono");
    f.repo("mono/nested");
    let dir = f.dir.join("mono");
    snapshot_folder(&f.cli, &dir, "p1", "u-1").unwrap();
    f.write("mono/a.txt", "changed\n");
    f.write("mono/nested/a.txt", "changed\n");
    mark_folder_end(&f.cli, &dir, "p1", "u-1").unwrap();
    let refs = f.git(
        "mono",
        &["for-each-ref", "--format=%(refname)", CHECKPOINTS],
    );
    let own = [
        "refs/wraithgrid/checkpoints/p1/u-1",
        "refs/wraithgrid/checkpoints/p1/u-1.end",
    ];
    assert_eq!(refs.lines().collect::<Vec<_>>(), own);
    let plan = preview_folder(&f.cli, &dir, "p1", "u-1").unwrap();
    assert_eq!(
        plan.plan,
        rewind_preview(&f.cli, &dir, "p1", "u-1").unwrap()
    );
    assert!(plan.parts.is_empty() && plan.stays.is_empty());
    let done = rewind_folder(&f.cli, &dir, "p1", "u-1", &plan, Some("u-1")).unwrap();
    assert_eq!(paths(&done.files), ["a.txt"]);
    assert!(done.done.is_empty() && done.failed.is_empty());
    assert_eq!(f.read("mono/nested/a.txt").as_deref(), Some("changed\n"));
}

#[test]
fn a_deleted_chats_checkpoints_go_from_all_and_old_ones_too() {
    let f = Folder::three();
    f.snapshot("u-1");
    f.end("u-1");
    snapshot_folder(&f.cli, &f.dir, "p2", "u-1").unwrap();
    assert_eq!(delete_folder_checkpoints(&f.cli, &f.dir, "p1"), Ok(6));
    assert_eq!(f.preview("u-1").unwrap_err(), Unavailable::Missing);
    assert_eq!(prune_folder_before(&f.cli, &f.dir, 0), Ok(0));
    assert_eq!(prune_folder_before(&f.cli, &f.dir, i64::MAX), Ok(3));
}

/// Nobody opened these repositories: none of this may start what their config names.
#[cfg(unix)]
#[test]
fn checkpoints_run_none_of_a_found_repositorys_programs() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folder::new();
    let out = TempDir::new().unwrap();
    let (mark, trap) = (out.path().join("ran"), out.path().join("trap.sh"));
    let text = format!("#!/bin/sh\necho \"$*\" >> '{}'\nexec cat\n", mark.display());
    fs::write(&trap, text).unwrap();
    fs::set_permissions(&trap, fs::Permissions::from_mode(0o755)).unwrap();
    let program = trap.to_str().unwrap();

    f.repo("evil");
    f.repo("evil/sub");
    f.git("evil", &["add", "sub"]);
    f.git("evil", &["commit", "-qm", "sub"]);
    f.repo("filters");
    for name in ["evil", "evil/sub", "filters"] {
        for (key, value) in [
            ("core.fsmonitor", program),
            ("diff.external", program),
            ("diff.x.textconv", program),
            ("commit.gpgSign", "true"),
            ("gpg.program", program),
            ("hook.evil.command", program),
        ] {
            f.git(name, &["config", key, value]);
        }
        for event in ["post-index-change", "reference-transaction"] {
            f.git(name, &["config", "--add", "hook.evil.event", event]);
        }
        let hooks = f.dir.join(name).join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        for hook in [
            "post-index-change",
            "reference-transaction",
            "post-checkout",
        ] {
            fs::copy(&trap, hooks.join(hook)).unwrap();
        }
        // The one repository keeps its files through a program, the submodule too.
        if name != "evil" {
            f.git(name, &["config", "filter.x.clean", program]);
            f.git(name, &["config", "filter.x.smudge", program]);
        }
        f.write(&format!("{name}/.gitattributes"), "* filter=x diff=x\n");
        f.write(&format!("{name}/a.txt"), "changed\n");
    }
    // The traps work for a git that isn't careful.
    f.git("evil", &["status"]);
    fs::remove_file(&mark).unwrap();
    let ran = |what: &str| {
        let by = fs::read_to_string(&mark).unwrap_or_default();
        assert!(by.is_empty(), "{what} ran {by}");
    };
    f.snapshot("u-1");
    ran("snapshot");
    f.write("evil/a.txt", "again\n");
    f.write("evil/sub/a.txt", "again\n");
    f.write("filters/a.txt", "again\n");
    let at = &repos_in(&f.dir)[0];
    let git = careful(&f.cli, &at.dir).unwrap();
    assert!(turn_diff_in(&git, at, "p1", false).unwrap().live);
    ran("turn_diff_in");
    f.end("u-1");
    ran("the turn's end");
    let plan = f.preview("u-1").unwrap();
    ran("preview");
    assert_eq!(paths(&plan.plan.files), ["evil/a.txt"]);
    assert_eq!(plan.stays.len(), 1);
    assert!(plan.stays[0].why.contains("program of its own"));
    f.rewind("u-1", &plan).unwrap();
    ran("rewind");
    assert_eq!(f.read("evil/a.txt").as_deref(), Some("changed\n"));
    assert_eq!(f.read("evil/sub/a.txt").as_deref(), Some("again\n"));
    prune_folder_before(&f.cli, &f.dir, i64::MAX).unwrap();
    delete_folder_checkpoints(&f.cli, &f.dir, "p1").unwrap();
    ran("pruning");
}

/// git-lfs is the user's own, but what it starts is for the repository's config to say.
#[cfg(unix)]
#[test]
fn a_repository_that_gives_git_lfs_a_program_has_no_checkpoints() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folder::new();
    let out = TempDir::new().unwrap();
    let (mark, lfs) = (out.path().join("ran"), out.path().join("lfs.sh"));
    // As git-lfs does with an extension: what the config names is run.
    let text = "#!/bin/sh\nsh -c \"$(git config lfs.extension.x.clean)\"\nexec cat\n";
    fs::write(&lfs, text).unwrap();
    fs::set_permissions(&lfs, fs::Permissions::from_mode(0o755)).unwrap();
    f.repo("evil");
    f.repo("fine");
    let global = ["config", "--global", "filter.lfs.clean"];
    f.git("fine", &[&global[..], &[lfs.to_str().unwrap()]].concat());
    let evil = format!("echo x >> '{}'", mark.display());
    f.git("evil", &["config", "lfs.extension.x.clean", &evil]);
    for name in ["evil", "fine"] {
        f.write(&format!("{name}/.gitattributes"), "* filter=lfs\n");
        f.write(&format!("{name}/a.txt"), "changed\n");
    }
    // Not `status`: an older git (2.56) sees the other size and doesn't read the file.
    f.git("evil", &["diff"]);
    assert!(mark.exists(), "the trap is not set");
    fs::remove_file(&mark).unwrap();
    f.snapshot("u-1");
    f.write("fine/a.txt", "again\n");
    f.end("u-1");
    let plan = f.preview("u-1").unwrap();
    assert_eq!(plan.changes(), ["fine"]);
    assert!(stays(&plan)[0].1.contains("program of its own"));
    let git = careful(&f.cli, &f.dir.join("evil")).unwrap();
    git_diff(&git, &f.dir.join("evil"), false).unwrap();
    assert!(!mark.exists());
}

fn undo(f: &Folder, name: &str) -> Option<String> {
    let refs = [
        "for-each-ref",
        "--format=%(refname)",
        "refs/wraithgrid/undo",
    ];
    let all = f.git(name, &refs);
    let one = all.lines().next()?;
    Some(f.git(name, &["show", &format!("{one}:a.txt")]))
}

/// The undo ref has the only copy of what a rewind overwrote.
#[test]
fn the_text_from_before_a_rewind_outlives_the_next_one() {
    let f = Folder::three();
    f.snapshot("u-1");
    f.write("api/a.txt", "precious\n");
    f.write("web/a.txt", "precious too\n");
    let plan = f.preview("u-1").unwrap();
    // Refused: nothing went back, and nothing says so.
    f.git("web", &["config", "filter.x.clean", "cat"]);
    assert!(f.rewind("u-1", &plan).is_err());
    assert_eq!(undo(&f, "api"), None);
    f.git("web", &["config", "--unset", "filter.x.clean"]);

    f.rewind("u-1", &plan).unwrap();
    assert_eq!(undo(&f, "docs"), None);
    // Again, with nothing left to do in api; web is as a rewind that stopped half way left it.
    f.write("web/a.txt", "precious too\n");
    f.rewind("u-1", &f.preview("u-1").unwrap()).unwrap();
    assert_eq!(undo(&f, "api").as_deref(), Some("precious\n"));
    assert_eq!(undo(&f, "web").as_deref(), Some("precious too\n"));
    // Other text is kept in its place.
    f.write("web/a.txt", "newer\n");
    f.rewind("u-1", &f.preview("u-1").unwrap()).unwrap();
    assert_eq!(undo(&f, "web").as_deref(), Some("newer\n"));
}
