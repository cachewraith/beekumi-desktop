//! The one interface between the screens and where a repository's pull requests are (#307):
//! GitHub through the user's own `gh` here (`GhForge`), a Gitea server over HTTP in
//! `crates/tasks`. Every call names the repository by its folder (`cwd`), blocks, and answers in
//! this crate's own types, so a screen never knows which of them it asked. Issues have theirs
//! already: `beekumi_tasks::Tracker`.

use std::path::Path;

use crate::checks::{fix_checks, FixMessage};
use crate::events::{
    failed_check_text, has_write, poll_checks, poll_issues, poll_labelled, poll_pulls, Polled,
};
use crate::git::pull_request_link;
use crate::merge::{pr_step, pr_work, PrStep, PrWork};
use crate::pr::{create_pull_request, pr_draft, GhState, PrCreated, PrDraft, PrRequest};
use crate::review::{pr_view, PrCheck, PrLookup, PrView};
use crate::runner::{GitError, GitRunner};
use crate::threads::{reply_to_thread, resolve_thread};
use beekumi_i18n::t;

/// What a scheduled job looks for in a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look<'a> {
    Pulls,
    Issues,
    Labelled,
    /// Failed checks of open pull requests and of these branches (`poll_checks`).
    Checks(&'a str),
}

pub trait Forge {
    /// How the screens call it: `GitHub`, or a server's address.
    fn name(&self) -> String;

    /// Whether a pull request can be made in the app, and what its form starts with.
    fn pr_draft(&self, cwd: &Path) -> Result<PrDraft, String>;
    /// Pushes what the remote lacks, then makes the pull request.
    fn create_pr(&self, cwd: &Path, req: &PrRequest) -> Result<PrCreated, String>;
    /// The web page that opens a pull request for the folder's branch.
    fn new_pr_page(&self, cwd: &Path) -> Result<String, String>;

    /// The pull request of the folder's branch.
    fn pr_view(&self, cwd: &Path) -> Result<PrLookup, String>;
    /// Its review threads and what decides its merge.
    fn pr_work(&self, cwd: &Path, pr: &PrView) -> Result<PrWork, String>;
    /// One change to pull request `number` of `repo` (`MergeFacts::repo`), on the user's click.
    fn pr_step(&self, cwd: &Path, repo: &str, number: u64, step: &PrStep) -> Result<(), String>;
    /// The agent's message about the failed ones of `checks`.
    fn fix_checks(
        &self,
        cwd: &Path,
        pr: &PrView,
        checks: &[PrCheck],
    ) -> Result<Result<FixMessage, GhState>, String>;
    /// Posts a reply. True: only the user sees it until they submit their review.
    fn reply(&self, cwd: &Path, thread: &str, body: &str) -> Result<bool, String>;
    fn resolve(&self, cwd: &Path, thread: &str, resolved: bool) -> Result<(), String>;

    /// What happened in `repo` since the last look.
    fn poll(&self, cwd: &Path, repo: &str, what: Look, since: &str) -> Result<Polled, String>;
    fn has_write(&self, cwd: &Path, repo: &str, login: &str) -> Result<bool, String>;
    /// The agent's message about one failed check of `repo`.
    fn failed_check_text(
        &self,
        cwd: &Path,
        repo: &str,
        about: &str,
        check: &str,
        link: &str,
    ) -> String;
}

/// A runner someone else keeps.
struct Lent<'a>(&'a dyn GitRunner);

impl GitRunner for Lent<'_> {
    fn run(&self, args: &[&str], cwd: &Path, slow: bool) -> Result<String, GitError> {
        self.0.run(args, cwd, slow)
    }
}

/// GitHub, asked through `gh`.
pub struct GhForge<'a> {
    git: Box<dyn GitRunner + 'a>,
    gh: Box<dyn GitRunner + 'a>,
    /// The `gh` that reads logs: it should keep `LOG_BUFFER` bytes.
    logs: Box<dyn GitRunner + 'a>,
}

impl<'a> GhForge<'a> {
    pub fn new(
        git: impl GitRunner + 'a,
        gh: impl GitRunner + 'a,
        logs: impl GitRunner + 'a,
    ) -> GhForge<'a> {
        GhForge {
            git: Box::new(git),
            gh: Box::new(gh),
            logs: Box::new(logs),
        }
    }

    /// Over runners that stay the caller's; `gh` reads the logs too.
    pub fn over(git: &'a dyn GitRunner, gh: &'a dyn GitRunner) -> GhForge<'a> {
        GhForge::new(Lent(git), Lent(gh), Lent(gh))
    }
}

impl Forge for GhForge<'_> {
    fn name(&self) -> String {
        "GitHub".into()
    }

    fn pr_draft(&self, cwd: &Path) -> Result<PrDraft, String> {
        pr_draft(&*self.git, &*self.gh, cwd)
    }

    fn create_pr(&self, cwd: &Path, req: &PrRequest) -> Result<PrCreated, String> {
        create_pull_request(&*self.git, &*self.gh, cwd, req)
    }

    fn new_pr_page(&self, cwd: &Path) -> Result<String, String> {
        pull_request_link(&*self.git, cwd)
    }

    fn pr_view(&self, cwd: &Path) -> Result<PrLookup, String> {
        pr_view(&*self.git, &*self.gh, cwd)
    }

    fn pr_work(&self, cwd: &Path, pr: &PrView) -> Result<PrWork, String> {
        let repo = pr.repo().ok_or(t!("gh gave no page for it."))?;
        pr_work(&*self.gh, cwd, repo, pr.number)
    }

    fn pr_step(&self, cwd: &Path, repo: &str, number: u64, step: &PrStep) -> Result<(), String> {
        pr_step(&*self.gh, cwd, repo, number, step)
    }

    fn fix_checks(
        &self,
        cwd: &Path,
        pr: &PrView,
        checks: &[PrCheck],
    ) -> Result<Result<FixMessage, GhState>, String> {
        fix_checks(&*self.git, &*self.logs, cwd, pr, checks)
    }

    fn reply(&self, cwd: &Path, thread: &str, body: &str) -> Result<bool, String> {
        reply_to_thread(&*self.gh, cwd, thread, body)
    }

    fn resolve(&self, cwd: &Path, thread: &str, resolved: bool) -> Result<(), String> {
        resolve_thread(&*self.gh, cwd, thread, resolved)
    }

    fn poll(&self, cwd: &Path, repo: &str, what: Look, since: &str) -> Result<Polled, String> {
        let gh = &*self.gh;
        match what {
            Look::Pulls => poll_pulls(gh, cwd, repo, since),
            Look::Issues => poll_issues(gh, cwd, repo, since),
            Look::Labelled => poll_labelled(gh, cwd, repo, since),
            Look::Checks(branches) => poll_checks(gh, cwd, repo, branches, since),
        }
    }

    fn has_write(&self, cwd: &Path, repo: &str, login: &str) -> Result<bool, String> {
        has_write(&*self.gh, cwd, repo, login)
    }

    fn failed_check_text(
        &self,
        cwd: &Path,
        repo: &str,
        about: &str,
        check: &str,
        link: &str,
    ) -> String {
        failed_check_text(&*self.logs, cwd, repo, about, check, link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// What each call runs, seen from outside: the same commands as the functions behind it.
    #[test]
    fn github_is_asked_through_gh_as_before() {
        let ran: RefCell<Vec<String>> = RefCell::default();
        let git = |args: &[&str], _: &Path, _: bool| {
            Ok(match args {
                ["remote"] => "origin\n",
                ["remote", ..] => "git@github.com:acme/app.git\n",
                ["rev-parse", ..] => "feat/x\n",
                _ => "",
            }
            .to_string())
        };
        let gh = |args: &[&str], _: &Path, _: bool| {
            ran.borrow_mut().push(args[..2].join(" "));
            Ok(match args[0] {
                "pr" => r#"{"number":4,"url":"https://github.com/acme/app/pull/4"}"#,
                "api" => "[]",
                _ => "",
            }
            .to_string())
        };
        let (forge, cwd) = (GhForge::over(&git, &gh), Path::new("."));
        assert_eq!(forge.name(), "GitHub");
        let found = forge.pr_view(cwd).unwrap();
        assert_eq!((found.gh, found.pr.unwrap().number), (GhState::Ready, 4));
        assert_eq!(
            forge.new_pr_page(cwd).unwrap(),
            "https://github.com/acme/app/compare/feat%2Fx?expand=1"
        );
        forge.pr_step(cwd, "acme/app", 4, &PrStep::Close).unwrap();
        forge.poll(cwd, "acme/app", Look::Pulls, "").unwrap();
        assert_eq!(
            *ran.borrow(),
            [
                "auth status",
                "pr view",
                "pr close",
                "api --hostname=github.com"
            ]
        );
    }
}
