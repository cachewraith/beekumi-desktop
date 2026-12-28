//! A repository the app found inside the folder the user opened (#308), not one they opened
//! themselves: looking at it must run nothing its own config or attributes name. [`careful`]
//! is a git for that. It turns off what git would start only to show something: a file system
//! monitor, hooks (also those the config itself defines), external diffs, text converters,
//! clean and smudge filters, signature checks, and a partial clone's fetch of what is missing.
//! The user's own filters stay, git-lfs above all, unless the repository tells git-lfs to start
//! something. Commit, push, pull and the like, on the user's click, run the user's git as
//! anywhere else.

use beekumi_i18n::t;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::runner::{GitCli, GitError, GitRunner};

/// Before every command. Hooks: also the ones git runs for a temporary index or a ref of ours.
/// The last three are what git-lfs would start to fetch a file.
const QUIET: [&str; 13] = [
    "--no-pager",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "log.showSignature=false",
    "-c",
    "credential.helper=",
    "-c",
    "core.sshCommand=ssh",
    "-c",
    "core.askPass=",
];

/// What of the config is looked at: [`undo_programs`].
const LISTED: &str = "^(filter|hook|lfs)\\.";

/// A setting that has git-lfs start a program: an extension, or a transfer agent.
fn starts_from_lfs(key: &str) -> bool {
    key.starts_with("lfs.extension.")
        || key.starts_with("lfs.customtransfer.")
        || (key.starts_with("lfs.") && key.ends_with("standalonetransferagent"))
}

/// The hook a `hook.<name>.<setting>` is about.
fn hook_of(key: &str) -> Option<&str> {
    Some(key.strip_prefix("hook.")?.rsplit_once('.')?.0)
}

/// What a repository's own config says about filters, undone as options: each value is the user's
/// own again (git-lfs), or nothing. The user's own are nothing too where git-lfs would start a
/// program of the repository's. Every hook is off, the user's as well: a look is no occasion for
/// one. `listed`: `git config --null --show-scope --get-regexp` of [`LISTED`]: scope, key and
/// value of each. Err for a name no option can carry.
fn undo_programs(listed: &str) -> Result<Vec<String>, String> {
    let mut own: BTreeMap<&str, &str> = BTreeMap::new();
    let mut theirs: BTreeSet<&str> = BTreeSet::new();
    let mut parts = listed.split('\0');
    while let (Some(scope), Some(entry)) = (parts.next(), parts.next()) {
        // A key alone has no line of its own for a value.
        let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        if matches!(scope, "system" | "global") {
            own.insert(key, value);
        } else {
            theirs.insert(key);
        }
    }
    let lfs = theirs.iter().any(|k| starts_from_lfs(k));
    let filters = |k: &&str| k.starts_with("filter.");
    let mut undo: BTreeSet<&str> = theirs.iter().copied().filter(filters).collect();
    if lfs {
        undo.extend(own.keys().copied().filter(filters));
    }
    let hooks: BTreeSet<&str> = theirs.iter().filter_map(|k| hook_of(k)).collect();
    // `-c` ends the key at the first `=`: it would undo another one.
    if undo.iter().chain(&hooks).any(|k| k.contains(['=', '\n'])) {
        return Err(t!("Its git settings can\u{2019}t be read safely.").into());
    }
    let mut out = vec![];
    for key in undo {
        let none = if key.ends_with(".required") {
            "false"
        } else {
            ""
        };
        let value = own.get(key).filter(|_| !lfs).unwrap_or(&none);
        out.extend(["-c".to_string(), format!("{key}={value}")]);
    }
    let own_hooks = own.keys().filter_map(|k| hook_of(k));
    let own_hooks = own_hooks.filter(|n| !n.contains('='));
    for name in own_hooks.chain(hooks).collect::<BTreeSet<_>>() {
        out.extend(["-c".to_string(), format!("hook.{name}.enabled=false")]);
    }
    Ok(out)
}

/// The command with what it may not do: `lead` before it, its own options after its name.
pub(crate) fn with_care(lead: &[String], args: &[&str]) -> Vec<String> {
    // A caller's own `-c name=value` stand before the command.
    let mut at = 0;
    while args.get(at) == Some(&"-c") {
        at += 2;
    }
    let (before, rest) = args.split_at(at.min(args.len()));
    let mut out: Vec<String> = lead.to_vec();
    out.extend(before.iter().map(|s| s.to_string()));
    let Some((command, rest)) = rest.split_first() else {
        return out;
    };
    out.push(command.to_string());
    let more: &[&str] = match *command {
        // A submodule's work tree is looked at by a git of its own, with that one's config.
        "diff" => &[
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
        ],
        "log" | "show" => &["--no-ext-diff", "--no-textconv"],
        "status" => &["--ignore-submodules=dirty"],
        _ => &[],
    };
    out.extend(more.iter().chain(rest).map(|s| s.to_string()));
    out
}

/// Whether two paths are one folder on disk.
fn same_folder(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// `git` for looking at the repository found at `dir`. Err: why it can't be looked at, also
/// when its config puts its files somewhere else than in `dir`.
pub fn careful(git: &GitCli, dir: &Path) -> Result<GitCli, String> {
    let mut git = GitCli {
        careful: QUIET.iter().map(|s| s.to_string()).collect(),
        ..git.clone()
    };
    git.env.extend(
        // No protocol by that name: nothing is fetched for a look.
        [("GIT_ALLOW_PROTOCOL", "none"), ("GIT_NO_LAZY_FETCH", "1")]
            .map(|(k, v)| (k.to_string(), v.to_string())),
    );
    let line = |e: GitError| e.first_line();
    let top = git
        .run(&["rev-parse", "--show-toplevel"], dir, false)
        .map_err(line)?;
    let top = top.trim_end_matches(['\n', '\r']);
    if !same_folder(Path::new(top), dir) {
        return Err(t!(
            "Its files are in another folder: {folder}",
            folder = top
        ));
    }
    let ask = |scope: &[&str]| {
        let args = [&["config", "--null"], scope, &["--get-regexp", LISTED]].concat();
        git.run(&args, dir, false)
    };
    let listed = match ask(&["--show-scope"]) {
        Ok(out) => out,
        // None at all: git says nothing and fails.
        Err(e) if e.stderr.trim().is_empty() && !e.overflowed && !e.timed_out => String::new(),
        // A git before 2.26 doesn't tell whose they are: all of them, then.
        Err(e) if e.stderr.contains("show-scope") => match ask(&[]) {
            Ok(out) => (out.split('\0').filter(|s| !s.is_empty()))
                .map(|s| format!("local\0{s}\0"))
                .collect(),
            Err(e) if e.stderr.trim().is_empty() && !e.timed_out => String::new(),
            Err(e) => return Err(line(e)),
        },
        Err(e) => return Err(line(e)),
    };
    git.careful.extend(undo_programs(&listed)?);
    Ok(git)
}

/// Whether `git`, as [`careful`] gave it, leaves out a filter the repository names itself: what
/// is saved with it is then not what the repository's own git would save, or write back.
pub(crate) fn unfiltered(git: &GitCli) -> bool {
    (git.careful.iter()).any(|a| {
        let (key, value) = a.split_once('=').unwrap_or_default();
        key.starts_with("filter.") && !key.ends_with(".required") && value.is_empty()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repositorys_own_filters_are_undone_and_the_users_stand() {
        let listed = "global\0filter.lfs.clean\ngit-lfs clean -- %f\0\
                      global\0filter.lfs.process\ngit-lfs filter-process\0\
                      local\0filter.lfs.clean\nevil\0\
                      local\0filter.lfs.process\nevil\0\
                      worktree\0filter.My.Name.smudge\nevil\0\
                      local\0filter.x.required\0";
        let undone = undo_programs(listed).unwrap();
        let undone: Vec<&str> = (undone.iter().map(String::as_str))
            .filter(|s| *s != "-c")
            .collect();
        assert_eq!(
            undone,
            [
                "filter.My.Name.smudge=",
                "filter.lfs.clean=git-lfs clean -- %f",
                "filter.lfs.process=git-lfs filter-process",
                "filter.x.required=false",
            ]
        );
        // The user's alone: nothing to undo.
        assert!(undo_programs("global\0filter.lfs.clean\nx\0")
            .unwrap()
            .is_empty());
        assert!(undo_programs("").unwrap().is_empty());
        // git-lfs starts what an extension or a transfer agent names: the user's is off too.
        for key in [
            "lfs.extension.x.clean",
            "lfs.customtransfer.x.path",
            "lfs.standalonetransferagent",
            "lfs.https://a.example/x.standalonetransferagent",
        ] {
            let listed = format!("global\0filter.lfs.clean\ngit-lfs clean\0local\0{key}\nevil\0");
            let undone = undo_programs(&listed).unwrap();
            assert_eq!(undone, ["-c", "filter.lfs.clean="], "{key}");
        }
        let plain =
            "global\0filter.lfs.clean\nx\0local\0lfs.url\ny\0global\0lfs.extension.x.clean\nz\0";
        assert!(undo_programs(plain).unwrap().is_empty());
        // `-c filter.a=b.clean=` would leave `a=b` on.
        assert!(undo_programs("local\0filter.a=b.clean\nevil\0").is_err());
    }

    #[test]
    fn hooks_the_config_defines_are_off() {
        let listed = "local\0hook.a b.command\nevil\0local\0hook.a b.event\npost-index-change\0\
                      worktree\0hook.X.y.command\nevil\0global\0hook.mine.command\nx\0\
                      global\0hook.my=own.command\nx\0local\0hook.jobs\n4\0";
        let off = undo_programs(listed).unwrap();
        let off: Vec<&str> = (off.iter().map(String::as_str))
            .filter(|s| *s != "-c")
            .collect();
        assert_eq!(
            off,
            [
                "hook.X.y.enabled=false",
                "hook.a b.enabled=false",
                "hook.mine.enabled=false"
            ]
        );
        assert!(undo_programs("local\0hook.a=b.command\nevil\0").is_err());
    }

    #[test]
    fn every_command_gets_its_options_after_its_name() {
        let lead = ["-c".to_string(), "k=v".to_string()];
        let of = |args: &[&str]| with_care(&lead, args).join(" ");
        assert_eq!(
            of(&["diff", "HEAD", "--", "x"]),
            "-c k=v diff --no-ext-diff --no-textconv --ignore-submodules=dirty HEAD -- x"
        );
        assert_eq!(
            of(&["-c", "a=b", "show", "HEAD:x"]),
            "-c k=v -c a=b show --no-ext-diff --no-textconv HEAD:x"
        );
        assert_eq!(of(&["status"]), "-c k=v status --ignore-submodules=dirty");
        assert_eq!(of(&["rev-parse", "HEAD"]), "-c k=v rev-parse HEAD");
        assert_eq!(of(&["-c"]), "-c k=v -c");
    }
}
