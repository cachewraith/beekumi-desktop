//! The pull request tab on a Gitea server: what it reads, a failed check's log, and the changes
//! made on a click.

use beekumi_git::{
    can_merge_later, merge_block, CheckState, MergeAsk, MergeMethod, PrLookup, PrState, PrStep,
    PrView, PrWork,
};

use super::*;

pub const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const REPO: &str = "acme/app";

/// Pull request 7 of `feat/x`, as Gitea 28.5 answers.
pub fn pr() -> Value {
    json!({
        "number": 7, "title": "Fix the login", "body": "Why", "state": "open", "draft": false,
        "merged": false, "mergeable": true, "user": {"login": "ann"},
        "head": {"ref": "feat/x", "label": "feat/x", "sha": SHA, "repo_id": 1},
        "base": {"ref": "main", "label": "main", "sha": "b".repeat(40), "repo_id": 1},
    })
}

/// A check of a commit; the server numbers them.
pub fn status(context: &str, state: &str, url: &str) -> Value {
    json!({"context": context, "status": state, "target_url": url})
}

fn job_url(f: &Fake, run: u64, job: u64) -> String {
    format!("{}/acme/app/actions/runs/{run}/jobs/{job}", f.under)
}

/// A server with that pull request, connected as `boss`, who may merge.
pub fn server(under: &str) -> (TempDir, Integrations, Fake) {
    let (dir, i) = app();
    let f = Fake::new(under);
    i.connect(GITEA, &f.base, "", TOKEN).unwrap();
    f.json("GET /repos/acme/app/pulls", json!([pr()]));
    f.json("GET /repos/acme/app/pulls/7", pr());
    f.json(
        "GET /repos/acme/app",
        json!({
            "permissions": {"admin": false, "push": true, "pull": true},
            "allow_merge_commits": true, "allow_squash_merge": true, "allow_rebase": false,
            "default_merge_style": "squash",
        }),
    );
    f.json(
        "GET /repos/acme/app/branches/main",
        json!({
            "name": "main", "user_can_merge": true, "required_approvals": 0,
            "enable_status_check": false, "status_check_contexts": [],
        }),
    );
    f.json("GET /repos/acme/app/pulls/7/reviews", json!([]));
    f.json("GET /repos/acme/app/issues/7/comments", json!([]));
    f.json("GET /repos/acme/app/issues/7/timeline", json!([]));
    checks(&f, json!([]));
    f.forget();
    (dir, i, f)
}

pub fn checks(f: &Fake, all: Value) {
    f.json(
        &format!("GET /repos/acme/app/commits/{SHA}/status"),
        json!({"state": "", "statuses": all}),
    );
}

pub fn of(i: &Integrations, f: &Fake) -> Box<dyn Forge> {
    forge(i, &format!("{}/acme/app.git", f.base))
}

pub fn look(i: &Integrations, f: &Fake) -> (PrView, PrWork) {
    let g = of(i, f);
    let PrLookup { gh, pr } = g.pr_view(here()).unwrap();
    assert_eq!(gh, GhState::Ready);
    let pr = pr.unwrap();
    let work = g.pr_work(here(), &pr).unwrap();
    (pr, work)
}

#[test]
fn the_tab_shows_the_branchs_pull_request() {
    let (_dir, i, f) = server("/git");
    checks(
        &f,
        json!([
            status("ci.yml / test (push)", "failure", &job_url(&f, 3, 5)),
            status("lint", "success", "https://ci.acme.test/9"),
            status("build", "pending", "javascript:alert(1)"),
            status("docs", "skipped", ""),
        ]),
    );
    let review = |who: &str, state: &str| json!({"user": {"login": who}, "state": state, "body": "Hm", "official": true, "submitted_at": "2026-12-28T10:14:51+07:00"});
    f.json(
        "GET /repos/acme/app/pulls/7/reviews",
        json!([
            review("bo", "REQUEST_CHANGES"),
            review("cy", "REQUEST_REVIEW"),
            review("bo", "APPROVED")
        ]),
    );
    f.json(
        "GET /repos/acme/app/issues/7/comments",
        json!([{"user": {"login": "bo"}, "body": "Nice\u{202e}", "created_at": "2026-12-28T03:00:00Z"}]),
    );
    let (pr, work) = look(&i, &f);
    assert_eq!((pr.number, pr.state), (7, PrState::Open));
    assert_eq!((pr.head.as_str(), pr.base.as_str()), ("feat/x", "main"));
    assert_eq!(pr.url, format!("{}/acme/app/pulls/7", f.base));
    assert_eq!(pr.review_decision.as_deref(), Some("approved"));
    assert_eq!(pr.reviews.len(), 2, "a wish for a review is none");
    assert_eq!(pr.reviews[0].at, "2026-12-28T03:14:51Z");
    assert_eq!(pr.comments[0].author, "bo");
    let states: Vec<CheckState> = pr.checks.iter().map(|c| c.state).collect();
    use CheckState::*;
    assert_eq!(states, [Fail, Pass, Pending, Skipped]);
    assert_eq!(
        pr.checks[0].url,
        Some(format!("{}/acme/app/actions/runs/3/jobs/5", f.base))
    );
    assert_eq!(pr.checks[1].url.as_deref(), Some("https://ci.acme.test/9"));
    assert_eq!((&pr.checks[2].url, &pr.checks[3].url), (&None, &None));

    // Checks nobody requires don't stop a merge.
    let w = work.facts;
    assert_eq!(merge_block(&w, 0), None);
    assert_eq!(w.status, "UNSTABLE");
    assert_eq!(w.methods, [MergeMethod::Merge, MergeMethod::Squash]);
    assert_eq!(w.default_method, Some(MergeMethod::Squash));
    assert_eq!((w.repo.as_str(), w.head_commit.as_str()), (REPO, SHA));
    assert!(w.can_close && !w.can_ready && w.auto.is_none());
}

#[test]
fn a_failed_check_on_a_later_page_is_seen() {
    let (_dir, i, f) = server("");
    let ok = |n: usize| status(&format!("ok-{n}"), "success", "");
    let mut all: Vec<Value> = (0..60).map(ok).collect();
    all.push(status("zz-fails", "failure", ""));
    checks(&f, json!(all));
    let (pr, w) = look(&i, &f);
    assert_eq!(pr.checks.len(), 61);
    assert_eq!(pr.checks[60].state, CheckState::Fail);
    assert_eq!(w.facts.status, "UNSTABLE");

    let requires = |on: bool| {
        f.json(
            "GET /repos/acme/app/branches/main",
            json!({
                "name": "main", "user_can_merge": true, "required_approvals": 0,
                "enable_status_check": on, "status_check_contexts": ["ok-*"],
            }),
        );
    };
    // More than are read: never clean, and no merge where some are required.
    checks(&f, json!((0..500).map(ok).collect::<Vec<_>>()));
    let (pr, w) = look(&i, &f);
    let last = pr.checks.last().unwrap();
    assert_eq!((pr.checks.len(), last.state), (401, CheckState::Pending));
    assert_eq!(w.facts.status, "UNSTABLE");
    requires(true);
    let w = look(&i, &f).1.facts;
    assert_eq!(w.status, "BLOCKED");
    assert!(merge_block(&w, 0).unwrap().contains("more checks than"));
    // All of them read and passed.
    checks(&f, json!((0..60).map(ok).collect::<Vec<_>>()));
    assert_eq!(look(&i, &f).1.facts.status, "CLEAN");
}

#[test]
fn a_branch_without_one_and_a_merged_one() {
    let (_dir, i, f) = server("");
    let mut merged = pr();
    merged["state"] = "closed".into();
    merged["merged"] = true.into();
    // The list is asked for open ones first; this server answers both the same.
    f.json("GET /repos/acme/app/pulls", json!([merged.clone()]));
    f.json("GET /repos/acme/app/pulls/7", merged);
    let (pr, work) = look(&i, &f);
    assert_eq!(pr.state, PrState::Merged);
    assert!(!work.facts.open && !work.facts.can_reopen);

    f.json("GET /repos/acme/app/pulls", json!([]));
    let none = of(&i, &f).pr_view(here()).unwrap();
    assert_eq!((none.gh, none.pr), (GhState::Ready, None));
}

#[test]
fn why_merge_is_off() {
    let (_dir, i, f) = server("");
    let why = |i: &Integrations, f: &Fake| merge_block(&look(i, f).1.facts, 0).unwrap_or_default();
    let base = |more: Value| {
        let mut b = json!({"name": "main", "user_can_merge": true, "required_approvals": 0});
        for (k, v) in more.as_object().unwrap() {
            b[k] = v.clone();
        }
        f.json("GET /repos/acme/app/branches/main", b);
    };
    checks(&f, json!([status("ci.yml / test (push)", "failure", "")]));
    base(json!({"enable_status_check": true, "status_check_contexts": ["ci.yml / *"]}));
    assert!(why(&i, &f).contains("A required check failed: ci.yml / test (push)"));
    base(json!({"enable_status_check": true, "status_check_contexts": ["deploy"]}));
    assert!(why(&i, &f).contains("finished: deploy"));
    assert!(can_merge_later(&look(&i, &f).1.facts, 0));

    base(json!({"required_approvals": 1}));
    assert!(why(&i, &f).contains("approving review"));
    let review = |state: &str, official: bool| json!([{"user": {"login": "bo"}, "state": state, "official": official}]);
    let reviews = "GET /repos/acme/app/pulls/7/reviews";
    f.json(reviews, review("REQUEST_CHANGES", true));
    assert!(why(&i, &f).contains("asked for changes"));
    f.json(reviews, review("APPROVED", false));
    assert!(why(&i, &f).contains("approving review"));
    f.json(reviews, review("APPROVED", true));
    assert_eq!(why(&i, &f), "");

    base(json!({"user_can_merge": false}));
    assert!(why(&i, &f).contains("can\u{2019}t merge into"));
    base(json!({}));
    let mut other = pr();
    other["mergeable"] = false.into();
    f.json("GET /repos/acme/app/pulls/7", other.clone());
    assert!(why(&i, &f).contains("conflicts with main, or the server is still checking"));
    other["title"] = "WIP: Fix the login".into();
    other["draft"] = true.into();
    f.json("GET /repos/acme/app/pulls/7", other);
    assert!(why(&i, &f).contains("draft"));
    assert!(look(&i, &f).1.facts.can_ready);

    // The base is gone: what the user may do in the repository is left.
    f.json("GET /repos/acme/app/pulls/7", pr());
    f.answer(
        "GET /repos/acme/app/branches/main",
        404,
        json!({"message": "x"}),
    );
    assert_eq!(why(&i, &f), "");
}

fn ask(commit: &str, base: &str) -> MergeAsk {
    MergeAsk {
        method: MergeMethod::Squash,
        head: "feat/x".into(),
        base: base.into(),
        head_commit: commit.into(),
    }
}

#[test]
fn a_merge_is_for_the_commit_and_base_that_were_shown() {
    let (_dir, i, f) = server("/git");
    let g = of(&i, &f);
    let merge = "POST /repos/acme/app/pulls/7/merge";
    let run = |step: PrStep| g.pr_step(here(), REPO, 7, &step);
    f.answer(merge, 200, Value::Null);
    run(PrStep::Merge(ask(SHA, "main"))).unwrap();
    assert_eq!(
        f.asked().last().unwrap().body,
        json!({"Do": "squash", "head_commit_id": SHA, "merge_when_checks_succeed": false})
    );

    f.forget();
    let e = run(PrStep::Merge(ask(SHA, "release"))).unwrap_err();
    assert!(e.contains("into main, not release"), "{e}");
    assert!(run(PrStep::Merge(ask("abc", "main"))).is_err());
    assert_eq!(f.log(), ["GET /repos/acme/app/pulls/7"], "nothing merged");
    // Another repository's, should the folder's remote have changed since.
    assert!(g.pr_step(here(), "acme/other", 7, &PrStep::Close).is_err());

    let why = "Not all required status checks successful";
    f.answer(merge, 405, json!({ "message": why }));
    let e = run(PrStep::Merge(ask(SHA, "main"))).unwrap_err();
    assert!(e.contains(why), "{e}");
}

#[test]
fn a_merge_can_wait_for_the_checks_and_be_called_off() {
    let (_dir, i, f) = server("");
    let g = of(&i, &f);
    f.answer(
        "POST /repos/acme/app/pulls/7/merge",
        201,
        json!({"message": ""}),
    );
    g.pr_step(here(), REPO, 7, &PrStep::MergeLater(ask(SHA, "main")))
        .unwrap();
    assert_eq!(
        f.asked().last().unwrap().body["merge_when_checks_succeed"],
        true
    );
    // On the last of several pages, some rows of which the server leaves out.
    let mut all = vec![json!({"type": "comment"}); 45];
    all.push(json!({"type": "pull_scheduled_merge"}));
    let history = "GET /repos/acme/app/issues/7/timeline";
    f.json(history, json!(all));
    assert_eq!(look(&i, &f).1.facts.auto, Some(MergeMethod::Chosen));

    f.answer("DELETE /repos/acme/app/pulls/7/merge", 204, Value::Null);
    g.pr_step(here(), REPO, 7, &PrStep::StopMergeLater).unwrap();
    all.push(json!({"type": "pull_cancel_scheduled_merge"}));
    f.json(history, json!(all));
    assert_eq!(look(&i, &f).1.facts.auto, None);
}

#[test]
fn ready_close_and_reopen_change_only_that() {
    let (_dir, i, f) = server("");
    let g = of(&i, &f);
    let mut draft = pr();
    draft["title"] = "[WIP] Fix the login".into();
    f.json("GET /repos/acme/app/pulls/7", draft);
    f.answer("PATCH /repos/acme/app/pulls/7", 201, json!({}));
    let sent = |step: PrStep| {
        g.pr_step(here(), REPO, 7, &step).unwrap();
        f.asked().last().unwrap().body.clone()
    };
    assert_eq!(sent(PrStep::Ready), json!({"title": "Fix the login"}));
    assert_eq!(sent(PrStep::Close), json!({"state": "closed"}));
    assert_eq!(sent(PrStep::Reopen), json!({"state": "open"}));
}

/// Job 5 of run 3, whose page the server calls by another host.
fn with_job(f: &Fake, run: u64, run_page: u64, job_page: u64) {
    f.json(
        &format!("GET /repos/acme/app/actions/runs/{run}/jobs"),
        json!({"total_count": 1, "jobs": [{
            "id": 5, "name": "test", "conclusion": "failure",
            "html_url": format!("http://git.internal/acme/app/actions/runs/{run_page}/jobs/{job_page}"),
            "steps": [
                {"name": "Set up job", "conclusion": "success", "started_at": "2026-12-28T10:15:50+07:00", "completed_at": "2026-12-28T10:15:55+07:00"},
                {"name": "Run tests", "conclusion": "failure", "started_at": "2026-12-28T10:16:00+07:00", "completed_at": "2026-12-28T10:16:01+07:00"},
            ],
        }]}),
    );
    f.text(
        "GET /repos/acme/app/actions/jobs/5/logs",
        "2026-12-28T03:15:51.1Z setting up\n2026-12-28T03:16:00.8582125Z col\ta\tb\n2026-12-28T03:16:01.0Z about to fail\n2026-12-28T03:16:05.0Z cleaning up\n",
    );
}

#[test]
fn a_failed_check_gives_the_agent_its_step_and_log() {
    let (_dir, i, f) = server("/git");
    let g = of(&i, &f);
    checks(
        &f,
        json!([
            status("ci.yml / test (push)", "failure", &job_url(&f, 3, 5)),
            status("outside", "error", "https://ci.acme.test/9"),
        ]),
    );
    with_job(&f, 3, 3, 5);
    let (pr, _) = look(&i, &f);
    let m = g.fix_checks(here(), &pr, &pr.checks).unwrap().unwrap();
    assert!(m.text.contains("Failed step: Run tests"), "{}", m.text);
    assert!(
        m.text.contains("```text\ncol\ta\tb\nabout to fail\n```"),
        "{}",
        m.text
    );
    assert!(m.text.contains("not a Gitea Actions job"));
    assert_eq!(m.notes.len(), 1);

    // One of many jobs: a matrix, more than come at once.
    let mut jobs = vec![json!({"id": 1, "name": "other", "html_url": ""}); 70];
    let ours = json!({"id": 5, "name": "test", "html_url": job_url(&f, 3, 5)});
    jobs.push(ours);
    f.json(
        "GET /repos/acme/app/actions/runs/3/jobs",
        json!({ "jobs": jobs }),
    );
    let text = g.failed_check_text(
        here(),
        REPO,
        "main",
        "test",
        &pr.checks[0].url.clone().unwrap(),
    );
    assert!(text.contains("cleaning up"), "{text}");

    // Some versions call a run by its number and a job by its place.
    let old = Fake::new("");
    i.connect(GITEA, &old.base, "", TOKEN).unwrap();
    with_job(&old, 90, 3, 0);
    old.json(
        "GET /repos/acme/app/actions/runs",
        json!({"total_count": 1, "workflow_runs": [{"id": 90, "html_url": "http://git.internal/acme/app/actions/runs/3"}]}),
    );
    let link = format!("{}{}", old.base, job_url(&old, 3, 0));
    let text = of(&i, &old).failed_check_text(here(), REPO, "main", "test", &link);
    assert!(text.contains("about to fail"), "{text}");

    // And one before 1.25 has no logs to give: the check goes by name and link.
    let older = Fake::new("");
    older.json("GET /version", json!({"version": "1.21.4"}));
    i.connect(GITEA, &older.base, "", TOKEN).unwrap();
    older.forget();
    let link = format!("{}{}", older.base, job_url(&older, 3, 0));
    let text = of(&i, &older).failed_check_text(here(), REPO, "main", "test", &link);
    assert!(
        text.contains("Gitea 1.25") && text.contains(&link),
        "{text}"
    );
    assert_eq!(older.log(), ["GET /version"], "asked for what it lacks");
}

#[test]
fn an_old_server_says_a_draft_in_the_title_only() {
    let (_dir, i, f) = server("");
    let mut old = pr();
    old["title"] = "WIP: Fix the login".into();
    old["mergeable"] = false.into();
    old.as_object_mut().unwrap().remove("draft");
    f.json("GET /repos/acme/app/pulls", json!([old.clone()]));
    f.json("GET /repos/acme/app/pulls/7", old);
    let (pr, work) = look(&i, &f);
    assert_eq!(pr.state, PrState::Draft);
    assert!(work.facts.draft && work.facts.can_ready && !work.facts.checking);
}
