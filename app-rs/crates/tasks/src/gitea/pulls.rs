//! The `Forge` of a repository on a connected Gitea server (#307): making a pull request, and
//! the folder's own one. Links are made from the server's
//! address as the user connected it, not from what it calls itself: behind a proxy that can be
//! another one.

use std::path::Path;

use beekumi_git::{
    fill_draft, push_for_pr, FixMessage, Forge, GhState, GitRunner, Look, Polled, PrCheck,
    PrCreated, PrDraft, PrLookup, PrRequest, PrStep, PrView, PrWork,
};
use beekumi_i18n::t;
use serde_json::{json, Value};

use super::Server;
use crate::http::Fail;

/// Pages of open and of closed pull requests looked through for the branch's.
const OPEN_PAGES: usize = 10;
const CLOSED_PAGES: usize = 2;
/// What marks a draft: Gitea's own words for it, unless a server's admin chose others.
const WIP: &str = "WIP: ";
const WIP_MARKS: [&str; 2] = ["wip:", "[wip]"];

pub(crate) struct Gitea<'a> {
    pub(super) git: Box<dyn GitRunner + 'a>,
    pub(super) server: Server,
    /// `owner/name`.
    pub(super) repo: String,
}

/// The title without its draft mark, None when it has none.
pub(super) fn ready_title(title: &str) -> Option<&str> {
    let t = title.trim();
    WIP_MARKS.iter().find_map(|m| {
        t.get(..m.len())
            .filter(|start| start.eq_ignore_ascii_case(m))
            .map(|_| t[m.len()..].trim())
    })
}

/// Whether `pr` is of `branch` in this repository, not of a branch of that name in a fork.
fn is_of(pr: &Value, branch: &str) -> bool {
    let (head, base) = (&pr["head"], &pr["base"]);
    // The label keeps the name when the branch is deleted.
    (head["ref"] == branch || head["label"] == branch) && head["repo_id"] == base["repo_id"]
}

impl<'a> Gitea<'a> {
    pub fn new(git: impl GitRunner + 'a, server: Server, repo: String) -> Gitea<'a> {
        Gitea {
            git: Box::new(git),
            server,
            repo,
        }
    }

    pub(super) fn say(&self, f: Fail) -> String {
        self.server.say(f)
    }

    /// `/repos/owner/name` and what comes after it.
    pub(super) fn at(&self, rest: &str) -> String {
        format!("/repos/{}{rest}", self.repo)
    }

    /// The repository's own page and what comes after it.
    pub(super) fn page(&self, rest: &str) -> String {
        format!("{}/{}{rest}", self.server.base, self.repo)
    }

    pub(super) fn pr_page(&self, number: u64) -> String {
        self.page(&format!("/pulls/{number}"))
    }

    /// The branch's pull request: an open one, else the last closed or merged.
    fn pr_of(&self, branch: &str) -> Result<Option<Value>, Fail> {
        for (state, pages) in [("open", OPEN_PAGES), ("closed", CLOSED_PAGES)] {
            let path = self.at(&format!("/pulls?state={state}&sort=recentupdate"));
            let mut found = None;
            self.server.rows(&path, pages, |pr| {
                if is_of(pr, branch) {
                    found = Some(pr.clone());
                }
                found.is_none()
            })?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    fn make(&self, req: &PrRequest, branch: &str) -> Result<PrCreated, Fail> {
        let title = req.title.trim();
        let title = if req.draft && ready_title(title).is_none() {
            format!("{WIP}{title}")
        } else {
            title.to_string()
        };
        let body = json!({ "title": title, "body": req.body, "head": branch, "base": req.base });
        let (pr, existed) = match self.server.post(&self.at("/pulls"), &body) {
            Ok(pr) => (pr, false),
            // A second Create, or one made elsewhere: the open one.
            Err(Fail::Said(why)) if why.contains("already exists") => {
                (self.pr_of(branch)?.ok_or(Fail::Said(why))?, true)
            }
            Err(f) => return Err(f),
        };
        let number = pr["number"].as_u64().ok_or(Fail::NotIt)?;
        Ok(PrCreated {
            url: self.pr_page(number),
            existed,
        })
    }
}

impl Forge for Gitea<'_> {
    fn name(&self) -> String {
        self.server.name()
    }

    fn pr_draft(&self, cwd: &Path) -> Result<PrDraft, String> {
        fill_draft(&*self.git, cwd)
    }

    fn create_pr(&self, cwd: &Path, req: &PrRequest) -> Result<PrCreated, String> {
        let branch = push_for_pr(&*self.git, cwd, req)?;
        self.make(req, &branch).map_err(|f| self.say(f))
    }

    fn new_pr_page(&self, cwd: &Path) -> Result<String, String> {
        super::remote::compare_page(&*self.git, cwd, &self.server.base, &self.repo)
    }

    // Reading and finishing one: as for any remote but GitHub's until then.
    fn pr_view(&self, _: &Path) -> Result<PrLookup, String> {
        Ok(PrLookup {
            gh: GhState::NotGithub,
            pr: None,
        })
    }

    fn pr_work(&self, _: &Path, _: &PrView) -> Result<PrWork, String> {
        later()
    }

    fn pr_step(&self, _: &Path, _: &str, _: u64, _: &PrStep) -> Result<(), String> {
        later()
    }

    fn fix_checks(
        &self,
        _: &Path,
        _: &PrView,
        _: &[PrCheck],
    ) -> Result<Result<FixMessage, GhState>, String> {
        Ok(Err(GhState::NotGithub))
    }

    fn reply(&self, _: &Path, _: &str, _: &str) -> Result<bool, String> {
        later()
    }

    fn resolve(&self, _: &Path, _: &str, _: bool) -> Result<(), String> {
        later()
    }

    fn poll(&self, _: &Path, _: &str, _: Look, _: &str) -> Result<Polled, String> {
        later()
    }

    fn has_write(&self, _: &Path, _: &str, _: &str) -> Result<bool, String> {
        later()
    }

    fn failed_check_text(&self, _: &Path, _: &str, about: &str, check: &str, _: &str) -> String {
        format!("The check {check} failed on {about}.")
    }
}

fn later<T>() -> Result<T, String> {
    Err(t!("The project's remote is not on github.com.").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_marked_in_its_title() {
        assert_eq!(ready_title("WIP: Fix it"), Some("Fix it"));
        assert_eq!(ready_title("[wip] Fix it"), Some("Fix it"));
        assert_eq!(ready_title("Wipe the disk"), None);
        assert_eq!(ready_title("é"), None);
    }

    #[test]
    fn a_forks_branch_of_the_same_name_is_another_one() {
        let pr = |head: u64| json!({"head": {"ref": "fix", "label": "fix", "repo_id": head}, "base": {"repo_id": 1}});
        assert!(is_of(&pr(1), "fix"));
        assert!(!is_of(&pr(2), "fix") && !is_of(&pr(1), "main"));
        let gone = json!({"head": {"ref": "refs/pull/4/head", "label": "fix", "repo_id": 1}, "base": {"repo_id": 1}});
        assert!(is_of(&gone, "fix"));
    }
}
