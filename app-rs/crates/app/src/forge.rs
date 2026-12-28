//! Where a folder's pull requests, checks and events are asked (#307): the window's way to the
//! `beekumi_git::Forge` of a repository. Every function here blocks: call it off the UI thread.

use std::path::Path;

use beekumi_git::{gh_cli, Forge, GhForge, GitCli, LOG_BUFFER};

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
pub fn of(_cwd: &Path) -> Result<Box<dyn Forge>, String> {
    Ok(Box::new(github(None)))
}
