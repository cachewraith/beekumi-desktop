//! The failed checks of a Gitea server for "Fix failing checks" and scheduled jobs (#307): the
//! job and step that failed and the end of its log, in the same message as GitHub's. Gitea gives
//! a job by its id and its logs since 1.25; on an older server the check goes by name and link.

use beekumi_git::{
    failed_checks_message, fix_message, plain_log_end, CheckState, FailedCheck, FailedLog,
    FixMessage, PrCheck, PrView, Step, LOG_CHARS_MAX,
};
use serde_json::Value;

use super::pulls::Gitea;
use super::{list, name, utc, Version};
use crate::http::Fail;

/// Gitea's first version with an address for a run's jobs and one for a job's log.
const JOBS: Version = Version(1, 25);
/// Pages of runs looked through for one the check's link names by its number.
const RUN_PAGES: usize = 3;
/// Pages of one run's jobs: a matrix can have 256.
const JOB_PAGES: usize = 15;
/// Failed steps taken of one job.
const STEPS_MAX: usize = 10;

/// A commit id, or None for anything else: it goes into an address.
pub(super) fn sha(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    (matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.into())
}

/// The run in a job's page (`…/actions/runs/12/jobs/34`), None for another page. Newer servers
/// have ids there, older ones the run's number and the job's place in it.
fn run_of(page: &str) -> Option<u64> {
    let (_, rest) = page.split_once("/actions/runs/")?;
    let (run, job) = rest.split_once("/jobs/")?;
    job.split(['?', '#', '/']).next()?.parse::<u64>().ok()?;
    run.parse().ok()
}

/// What comes after the repository in an address, to compare two: a server's own address for
/// itself can differ from ours.
fn tail(page: &str) -> &str {
    page.find("/actions/runs/").map_or("", |i| &page[i..])
}

fn is_job(g: &Gitea, c: &PrCheck) -> Option<u64> {
    let url = c.url.as_deref()?;
    url.starts_with(&g.page("/actions/runs/"))
        .then(|| run_of(url))
        .flatten()
}

/// The job whose page is `page`, among those of run `run` as the link says it, else of the newest
/// runs.
fn job(g: &Gitea, run: u64, page: &str) -> Result<Option<Value>, Fail> {
    let in_run = |id: u64| -> Result<Option<Value>, Fail> {
        let path = g.at(&format!("/actions/runs/{id}/jobs?"));
        let mut found = None;
        let read = g.server.rows_in(&path, "jobs", JOB_PAGES, |j| {
            if tail(j["html_url"].as_str().unwrap_or("")) == tail(page) {
                found = Some(j.clone());
            }
            found.is_none()
        });
        match read {
            Ok(_) | Err(Fail::NotFound) => Ok(found),
            Err(f) => Err(f),
        }
    };
    if let Some(job) = in_run(run)? {
        return Ok(Some(job));
    }
    let its = tail(page).split("/jobs/").next().unwrap_or("");
    for n in 1..=RUN_PAGES {
        let v = g
            .server
            .get(&g.at(&format!("/actions/runs?limit=50&page={n}")))?;
        let runs = list(&v["workflow_runs"]);
        let named = |r: &&Value| tail(r["html_url"].as_str().unwrap_or("")) == its;
        if let Some(r) = runs.iter().find(named) {
            return match r["id"].as_u64().filter(|id| *id != run) {
                Some(id) => in_run(id),
                None => Ok(None),
            };
        }
        if runs.is_empty() {
            break;
        }
    }
    Ok(None)
}

fn failed_steps(job: &Value) -> Vec<Step> {
    let secs = |v: &Value| utc(v).chars().take(19).collect::<String>();
    list(&job["steps"])
        .iter()
        .filter(|s| s["conclusion"] == "failure")
        .take(STEPS_MAX)
        .map(|s| Step {
            name: name(&s["name"]),
            from: secs(&s["started_at"]),
            to: secs(&s["completed_at"]),
        })
        .collect()
}

/// What failed in one check. Its log's texts go to the agent, like the rest of the message.
fn read(g: &Gitea, check: &PrCheck, chars_max: usize) -> FailedCheck {
    let mut out = FailedCheck {
        name: check.name.clone(),
        url: check.url.clone(),
        ..FailedCheck::default()
    };
    let mut ask = || -> Result<FailedLog, Fail> {
        let unread = |why: &str| Ok(FailedLog::Unread(why.into()));
        let Some(run) = is_job(g, check) else {
            return unread("it is not a Gitea Actions job of this repository.");
        };
        if g.server.version()? < JOBS {
            return unread("this server gives no logs (Gitea 1.25 and newer do).");
        }
        let Some(job) = job(g, run, check.url.as_deref().unwrap_or(""))? else {
            return unread("the server has no such job any more.");
        };
        let steps = failed_steps(&job);
        out.job = name(&job["name"]);
        out.steps = steps.iter().map(|s| s.name.clone()).collect();
        let id = job["id"].as_u64().ok_or(Fail::NotIt)?;
        match g.server.text(&g.at(&format!("/actions/jobs/{id}/logs"))) {
            Ok(raw) => Ok(plain_log_end(&raw, &steps, chars_max)),
            Err(Fail::NotFound) => unread("the server no longer has it."),
            Err(f) => Err(f),
        }
    };
    out.log = ask().unwrap_or_else(|f| FailedLog::Unread(g.say(f)));
    out
}

pub(super) fn fix(g: &Gitea, pr: &PrView, checks: &[PrCheck]) -> Result<FixMessage, String> {
    let has_log = |c: &PrCheck| is_job(g, c).is_some();
    fix_message(pr, checks, has_log, |c, max| read(g, c, max))
}

/// The message about one failed check, for a scheduled job.
pub(super) fn one(g: &Gitea, about: &str, check: &str, link: &str) -> String {
    let check = PrCheck {
        name: check.into(),
        state: CheckState::Fail,
        url: (!link.is_empty()).then(|| link.to_string()),
    };
    failed_checks_message(about, &[read(g, &check, LOG_CHARS_MAX)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_jobs_page_names_a_run() {
        assert_eq!(run_of("https://x/a/b/actions/runs/12/jobs/34"), Some(12));
        assert_eq!(run_of("/a/b/actions/runs/12/jobs/0?x=1"), Some(12));
        for no in [
            "/a/b/actions/runs/12",
            "/a/b/actions/runs/x/jobs/1",
            "/a/b/actions/runs/1/jobs/../../x",
        ] {
            assert_eq!(run_of(no), None, "{no}");
        }
    }

    #[test]
    fn a_commit_is_a_whole_id() {
        assert!(sha(&json!("a".repeat(40))).is_some());
        for no in [json!("abc"), json!("../../x".repeat(6)), json!(null)] {
            assert_eq!(sha(&no), None);
        }
    }
}
