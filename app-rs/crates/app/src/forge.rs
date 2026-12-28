//! Where a folder's pull requests, checks and events are asked (#307): the window's way to the
//! `beekumi_git::Forge` of a repository: GitHub through `gh`, or a Gitea server connected in
//! Settings → Integrations. Every function here blocks: call it off the UI thread. `git` is the
//! one to ask that repository with: a careful one where it was found, not opened (#308).

use std::path::{Path, PathBuf};

use beekumi_core::paths::home_dir;
use beekumi_git::{gh_cli, Forge, GhForge, GitCli, LOG_BUFFER};
use beekumi_schedule::events::{github_name, Hub};
use beekumi_tasks::{
    forge_of, issues_of, job_forge, new_place, Fail, Github, Integrations, Place, Tracker,
};

/// GitHub through `gh`, found on the PATH the app runs with (the login shell's).
fn github(git: GitCli) -> GhForge<'static> {
    let gh = gh_cli(std::env::var("PATH").ok());
    let logs = GitCli {
        // A failed check's log comes whole; only its end is kept.
        max_buffer: LOG_BUFFER,
        ..gh.clone()
    };
    GhForge::new(git, gh, logs)
}

/// The one the repository in `cwd` is on.
pub fn of(git: GitCli, cwd: &Path) -> Result<Box<dyn Forge>, String> {
    forge_of(&Integrations::open(), git.clone(), github(git), cwd)
}

/// What it is called, for the screens' words.
pub fn place(git: &GitCli, cwd: &Path) -> Place {
    new_place(&Integrations::open(), git, cwd)
}

/// Asks the issues of the repository in `cwd`; an error is in its place's name.
pub fn issues<T>(
    git: &GitCli,
    cwd: &Path,
    ask: impl FnOnce(&dyn Tracker) -> Result<T, Fail>,
) -> Result<T, String> {
    let gh = Github::here(git.clone(), crate::changes::gh(), cwd);
    let (place, issues) = issues_of(&Integrations::open(), git, gh, cwd)?;
    ask(&*issues).map_err(|f| f.say_as(place.source, &place.name))
}

/// Where scheduled jobs look for events (#284): GitHub through `gh`, and the connected servers.
pub struct Jobs {
    git: GitCli,
    gh: GitCli,
    servers: Integrations,
    home: PathBuf,
}

impl Jobs {
    /// `path`: the PATH `gh` is looked for on.
    pub fn new(path: Option<String>) -> Jobs {
        Jobs {
            git: GitCli::default(),
            gh: GitCli {
                // A failed check's log comes whole; only its end is kept.
                max_buffer: LOG_BUFFER,
                ..gh_cli(path)
            },
            servers: Integrations::open(),
            home: home_dir(),
        }
    }
}

impl Hub for Jobs {
    fn open(
        &self,
        repo: &str,
        folder: Option<&Path>,
    ) -> Result<(String, Box<dyn Forge + '_>), String> {
        if let Some(found) = job_forge(&self.servers, self.git.clone(), repo, folder)? {
            return Ok(found);
        }
        let repo = github_name(&self.git, repo, folder)?;
        Ok((repo, Box::new(GhForge::over(&self.git, &self.gh))))
    }

    fn home(&self) -> &Path {
        &self.home
    }
}
