//! The `Forge` of a repository on a connected Gitea server (#307): making a pull request, and
//! the folder's own one with its reviews, comments and checks. Links are made from the server's
//! address as the user connected it, not from what it calls itself: behind a proxy that can be
//! another one.

use std::path::Path;

use beekumi_git::{
    fill_draft, push_for_pr, CheckState, FixMessage, Forge, GhComment, GhState, GitRunner, Look,
    Polled, PrCheck, PrCreated, PrDraft, PrLookup, PrRequest, PrReview, PrState, PrStep, PrView,
    PrWork, GH_BODY_MAX, GH_COMMENT_MAX, GH_ROWS_MAX, GH_TITLE_MAX,
};
use beekumi_i18n::t;
use serde_json::{json, Value};

use super::{checks, events, list, name, pr_work, threads, utc, Server};
use crate::http::Fail;
use crate::{line, text};

/// Pages of open and of closed pull requests looked through for the branch's.
const OPEN_PAGES: usize = 10;
const CLOSED_PAGES: usize = 2;
/// Checks of one commit: 1,000 on a server that gives 50 at once.
const STATUS_PAGES: usize = 20;
/// What marks a draft: Gitea's own words for it, unless a server's admin chose others.
const WIP: &str = "WIP: ";
const WIP_MARKS: [&str; 2] = ["wip:", "[wip]"];

pub(crate) struct Gitea<'a> {
    pub(super) git: Box<dyn GitRunner + 'a>,
    pub(super) server: Server,
    /// `owner/name`.
    pub(super) repo: String,
}

/// The name of the checks that weren't read.
pub(super) fn unread() -> String {
    t!("more checks than Beekumi reads").into()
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

pub(super) fn is_draft(pr: &Value) -> bool {
    // Servers before 1.22 say it only in the title.
    pr["draft"]
        .as_bool()
        .unwrap_or_else(|| ready_title(pr["title"].as_str().unwrap_or("")).is_some())
}

/// Whether `pr` is of `branch` in this repository, not of a branch of that name in a fork.
fn is_of(pr: &Value, branch: &str) -> bool {
    let (head, base) = (&pr["head"], &pr["base"]);
    // The label keeps the name when the branch is deleted.
    (head["ref"] == branch || head["label"] == branch) && head["repo_id"] == base["repo_id"]
}

/// What the reviews come to: a request for changes that stands, or an approval.
pub(super) fn decision(reviews: &[Value]) -> Option<&'static str> {
    let mut last: Vec<(&str, &str)> = vec![];
    for r in reviews {
        let state = r["state"].as_str().unwrap_or("");
        if r["dismissed"] == true || !matches!(state, "APPROVED" | "REQUEST_CHANGES") {
            continue;
        }
        let who = r["user"]["login"].as_str().unwrap_or("");
        last.retain(|(w, _)| *w != who);
        last.push((who, state));
    }
    if last.iter().any(|(_, s)| *s == "REQUEST_CHANGES") {
        Some("changes-requested")
    } else {
        (!last.is_empty()).then_some("approved")
    }
}

fn review(r: &Value) -> Option<PrReview> {
    let state = match r["state"].as_str()? {
        _ if r["dismissed"] == true => "dismissed",
        "APPROVED" => "approved",
        "REQUEST_CHANGES" => "changes-requested",
        "PENDING" => "pending",
        "COMMENT" => "commented",
        // Someone was asked for a review: not one yet.
        _ => return None,
    };
    Some(PrReview {
        author: name(&r["user"]["login"]),
        state: state.into(),
        body: text(r["body"].as_str().unwrap_or(""), GH_COMMENT_MAX),
        at: utc(&r["submitted_at"]),
    })
}

/// The newest rows of a list that has the oldest first.
fn newest(all: &[Value]) -> &[Value] {
    &all[all.len().saturating_sub(GH_ROWS_MAX)..]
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

    /// `repo` must be this one: `owner/name`, or its whole address as a job names it.
    fn ours(&self, repo: &str) -> Result<(), String> {
        if repo.eq_ignore_ascii_case(&self.repo) || repo.eq_ignore_ascii_case(&self.page("")) {
            return Ok(());
        }
        Err(t!("Not a repository.").into())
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

    /// A check's page: Actions gives it without the server (`/owner/name/actions/runs/1/jobs/2`).
    pub(super) fn check_link(&self, url: &str) -> Option<String> {
        if url.starts_with('/') && !url.starts_with("//") {
            let ours = format!("/{}/", self.repo.to_ascii_lowercase());
            // With the server's own path before it or not.
            let at = url.to_ascii_lowercase().find(&ours)?;
            let rest = &url[at + ours.len() - 1..];
            let plain = !rest.contains(|c: char| c.is_whitespace() || c.is_control());
            return plain.then(|| self.page(rest));
        }
        beekumi_git::safe_url(url, false).or_else(|| {
            // A server on this computer, over http.
            let here = url.starts_with(&self.page("/"));
            (here && !url.contains(|c: char| c.is_whitespace() || c.is_control()))
                .then(|| url.to_string())
        })
    }

    /// The newest status of each check of a commit, as the server gives them. True: there are
    /// more than are read, so nobody may take these for all.
    pub(super) fn statuses(&self, sha: &str) -> Result<(Vec<Value>, bool), Fail> {
        let mut out: Vec<Value> = vec![];
        let path = self.at(&format!("/commits/{sha}/status?"));
        let more = self.server.rows_in(&path, "statuses", STATUS_PAGES, |s| {
            out.push(s.clone());
            true
        })?;
        Ok((out, more))
    }

    /// The checks of a commit. One that never ends stands for those that weren't read.
    pub(super) fn checks(&self, sha: &str) -> Result<(Vec<PrCheck>, bool), Fail> {
        let (all, more) = self.statuses(sha)?;
        let mut checks: Vec<PrCheck> = all.iter().map(|s| self.check(s)).collect();
        if more {
            checks.push(PrCheck {
                name: unread(),
                state: CheckState::Pending,
                url: None,
            });
        }
        Ok((checks, more))
    }

    pub(super) fn check(&self, s: &Value) -> PrCheck {
        // `state` before it was called `status`.
        let state = s["status"].as_str().or(s["state"].as_str()).unwrap_or("");
        PrCheck {
            name: name(&s["context"]),
            state: match state {
                "success" => CheckState::Pass,
                "failure" | "error" => CheckState::Fail,
                "skipped" => CheckState::Skipped,
                "warning" => CheckState::Neutral,
                _ => CheckState::Pending,
            },
            url: self.check_link(s["target_url"].as_str().unwrap_or("")),
        }
    }

    /// Every review, the oldest first.
    pub(super) fn reviews(&self, number: u64) -> Result<Vec<Value>, Fail> {
        let mut all = vec![];
        self.server.rows(
            &self.at(&format!("/pulls/{number}/reviews?")),
            OPEN_PAGES,
            |r| {
                all.push(r.clone());
                true
            },
        )?;
        Ok(all)
    }

    fn view(&self, pr: &Value) -> Result<PrView, Fail> {
        let number = pr["number"].as_u64().ok_or(Fail::NotIt)?;
        let sha = checks::sha(&pr["head"]["sha"]).ok_or(Fail::NotIt)?;
        let (checks, _) = self.checks(&sha)?;
        let reviews = self.reviews(number)?;
        let said = self
            .server
            .get(&self.at(&format!("/issues/{number}/comments")))?;
        let state = if pr["merged"] == true {
            PrState::Merged
        } else if pr["state"] == "closed" {
            PrState::Closed
        } else if is_draft(pr) {
            PrState::Draft
        } else {
            PrState::Open
        };
        Ok(PrView {
            number,
            title: line(pr["title"].as_str().unwrap_or(""), GH_TITLE_MAX),
            body: text(pr["body"].as_str().unwrap_or(""), GH_BODY_MAX),
            state,
            url: self.pr_page(number),
            head: name(&pr["head"]["label"]),
            base: name(&pr["base"]["ref"]),
            review_decision: decision(&reviews).map(String::from),
            // "Not mergeable" is also what a server says that hasn't worked it out yet.
            mergeable: (pr["mergeable"] == true).then(|| "mergeable".into()),
            checks,
            reviews: newest(&reviews).iter().filter_map(review).collect(),
            comments: newest(list(&said))
                .iter()
                .map(|c| GhComment {
                    author: name(&c["user"]["login"]),
                    body: text(c["body"].as_str().unwrap_or(""), GH_COMMENT_MAX),
                    at: utc(&c["created_at"]),
                })
                .collect(),
        })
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

    fn pr_view(&self, cwd: &Path) -> Result<PrLookup, String> {
        let (branch, _) = beekumi_git::branch_and_base(&*self.git, cwd)?;
        let pr = self
            .pr_of(&branch)
            .and_then(|pr| pr.map(|pr| self.view(&pr)).transpose())
            .map_err(|f| self.say(f))?;
        Ok(PrLookup {
            gh: GhState::Ready,
            pr,
        })
    }

    fn pr_work(&self, _: &Path, pr: &PrView) -> Result<PrWork, String> {
        pr_work::read(self, pr).map_err(|f| self.say(f))
    }

    fn pr_step(&self, _: &Path, repo: &str, number: u64, step: &PrStep) -> Result<(), String> {
        pr_work::step(self, repo, number, step)
    }

    fn fix_checks(
        &self,
        _: &Path,
        pr: &PrView,
        checks: &[PrCheck],
    ) -> Result<Result<FixMessage, GhState>, String> {
        checks::fix(self, pr, checks).map(Ok)
    }

    /// Never part of a review the user has yet to submit: a reply here is out at once.
    fn reply(&self, _: &Path, thread: &str, body: &str) -> Result<bool, String> {
        threads::reply(self, thread, body).map(|()| false)
    }

    fn resolve(&self, _: &Path, thread: &str, resolved: bool) -> Result<(), String> {
        threads::resolve(self, thread, resolved)
    }

    fn poll(&self, _: &Path, repo: &str, what: Look, since: &str) -> Result<Polled, String> {
        self.ours(repo)?;
        match what {
            Look::Pulls => events::pulls(self, since),
            Look::Issues => events::issues(self, since),
            Look::Labelled => events::labelled(self, since),
            Look::Checks(branches) => events::checks(self, branches, since),
        }
        .map_err(|f| self.say(f))
    }

    fn has_write(&self, _: &Path, repo: &str, login: &str) -> Result<bool, String> {
        self.ours(repo)?;
        events::has_write(self, login)
    }

    fn failed_check_text(&self, _: &Path, _: &str, about: &str, check: &str, link: &str) -> String {
        checks::one(self, about, check, link)
    }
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
        assert!(is_draft(&json!({"title": "WIP: x"})));
        assert!(!is_draft(&json!({"title": "WIP: x", "draft": false})));
    }

    #[test]
    fn a_forks_branch_of_the_same_name_is_another_one() {
        let pr = |head: u64| json!({"head": {"ref": "fix", "label": "fix", "repo_id": head}, "base": {"repo_id": 1}});
        assert!(is_of(&pr(1), "fix"));
        assert!(!is_of(&pr(2), "fix") && !is_of(&pr(1), "main"));
        let gone = json!({"head": {"ref": "refs/pull/4/head", "label": "fix", "repo_id": 1}, "base": {"repo_id": 1}});
        assert!(is_of(&gone, "fix"));
    }

    #[test]
    fn the_last_word_of_each_reviewer_counts() {
        let r = |who: &str, state: &str, gone: bool| json!({"user": {"login": who}, "state": state, "dismissed": gone});
        let (no, yes) = ("REQUEST_CHANGES", "APPROVED");
        assert_eq!(decision(&[]), None);
        assert_eq!(
            decision(&[r("a", no, false), r("a", yes, false)]),
            Some("approved")
        );
        assert_eq!(
            decision(&[r("a", yes, false), r("b", no, false)]),
            Some("changes-requested")
        );
        assert_eq!(
            decision(&[r("a", no, true), r("b", "COMMENT", false)]),
            None
        );
    }
}
