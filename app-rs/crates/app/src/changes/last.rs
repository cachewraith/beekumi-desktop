//! What a folder's Changes said last, for the next panel on it: its first frame has the counts
//! and the diff, not a "Loading" that git's answer pushes aside. What git says by then takes
//! its place as at any refresh. Kept while the app runs, for the last few folders.

use std::path::{Path, PathBuf};

use beekumi_git::{GitDiff, GitStatus};
use gpui_kit::*;

use super::diff::FileView;
use super::repos::Repos;
use super::ChangesPanel;

/// A diff can be large.
const FOLDERS: usize = 4;

struct Said {
    folder: PathBuf,
    cwd: PathBuf,
    repos: Repos,
    status: GitStatus,
    diff: Option<Result<GitDiff, String>>,
    work: Vec<FileView>,
}

#[derive(Default)]
struct Last(Vec<Said>);

impl Global for Last {}

impl Last {
    /// The newest last; one of each folder.
    fn keep(&mut self, said: Said) {
        self.0.retain(|s| s.folder != said.folder);
        self.0.push(said);
        let over = self.0.len().saturating_sub(FOLDERS);
        self.0.drain(..over);
    }

    fn take(&mut self, folder: &Path) -> Option<Said> {
        let at = self.0.iter().position(|s| s.folder == folder)?;
        Some(self.0.remove(at))
    }
}

impl ChangesPanel {
    /// The panel goes: the next one on this folder starts with what it knew.
    pub(super) fn leave_said(&mut self, cx: &mut App) {
        if !self.loaded {
            return;
        }
        let said = Said {
            folder: self.folder.clone(),
            cwd: self.cwd.clone(),
            repos: std::mem::take(&mut self.repos).at_rest(),
            status: std::mem::take(&mut self.status),
            diff: self.diff.take(),
            work: std::mem::take(&mut self.work),
        };
        cx.default_global::<Last>().keep(said);
    }

    /// A new panel, before its first frame.
    pub(super) fn take_said(&mut self, cx: &mut Context<Self>) {
        let Some(said) = cx.default_global::<Last>().take(&self.folder) else {
            return;
        };
        self.loaded = true;
        self.cwd = said.cwd;
        self.repos = said.repos;
        self.status = said.status;
        self.diff = said.diff;
        self.work = said.work;
        self.sort_out();
        if let Some(found) = self.found().cloned() {
            self.comments.open(&self.folder, Some(found), cx);
        }
        // The poll that begins now asks the folder; these are asked less often.
        self.read_repos(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn said(folder: &str, branch: &str) -> Said {
        Said {
            folder: folder.into(),
            cwd: folder.into(),
            repos: Repos::default(),
            status: GitStatus {
                branch: Some(branch.into()),
                ..GitStatus::default()
            },
            diff: None,
            work: vec![],
        }
    }

    #[test]
    fn a_folder_has_its_newest_answer_and_the_oldest_folder_goes() {
        let mut last = Last::default();
        for folder in ["/a", "/b", "/c", "/d"] {
            last.keep(said(folder, "old"));
        }
        last.keep(said("/a", "new"));
        last.keep(said("/e", "x"));
        assert_eq!(last.0.len(), FOLDERS);
        assert!(last.take(Path::new("/b")).is_none());
        let a = last.take(Path::new("/a")).unwrap();
        assert_eq!(a.status.branch.as_deref(), Some("new"));
        assert!(last.take(Path::new("/a")).is_none());
    }
}
