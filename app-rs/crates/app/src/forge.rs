//! Where a folder's pull requests, checks and events are asked (#307): the window's way to the
//! `beekumi_git::Forge` of a repository: GitHub through `gh`, or a Gitea server connected in
//! Settings → Integrations. Every function here blocks: call it off the UI thread.

use std::path::Path;

use beekumi_git::{gh_cli, Forge, GhForge, GitCli, LOG_BUFFER};
use beekumi_tasks::{forge_of, issues_of, new_place, Fail, Github, Integrations, Place, Tracker};

/// GitHub through `gh`, found on `path` (None: the PATH the app runs with, the login shell's).
fn github(path: Option<String>) -> GhForge<'static> {
    let gh = gh_cli(path.or_else(|| std::env::var("PATH").ok()));
    let logs = GitCli {
        // A failed check's log comes whole; only its end is kept.
        max_buffer: LOG_BUFFER,
        ..gh.clone()
    };
    GhForge::new(GitCli::default(), gh, logs)
}

/// The one the repository in `cwd` is on.
pub fn of(cwd: &Path) -> Result<Box<dyn Forge>, String> {
    forge_of(&Integrations::open(), GitCli::default(), github(None), cwd)
}

/// What it is called, for the screens' words.
pub fn place(cwd: &Path) -> Place {
    new_place(&Integrations::open(), &GitCli::default(), cwd)
}

/// Asks the issues of the repository in `cwd`; an error is in its place's name.
pub fn issues<T>(
    cwd: &Path,
    ask: impl FnOnce(&dyn Tracker) -> Result<T, Fail>,
) -> Result<T, String> {
    let git = GitCli::default();
    let gh = Github::here(git.clone(), crate::changes::gh(), cwd);
    let (place, issues) = issues_of(&Integrations::open(), &git, gh, cwd)?;
    ask(&*issues).map_err(|f| f.say_as(place.source, &place.name))
}
