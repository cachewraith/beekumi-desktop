//! Scheduled jobs that start from what happened on a Gitea server: the events themselves, which
//! server a job's repository is on, and one run for each through the real engine.

use beekumi_core::config::{ScheduleTarget, ScheduleWhen, ScheduledJob};
use beekumi_core::event_job::{EventKind, EventTrigger};
use beekumi_git::Look;
use beekumi_schedule::events::{github_name, Engine, Hub, JobHere};
use beekumi_tasks::job_forge;

use super::pulls::{checks, pr, server, status, SHA};
use super::*;

const THEN: &str = "2026-12-28T03:00:00Z";

fn issue(n: u64, who: &str, created: &str, updated: &str) -> Value {
    json!({
        "number": n, "title": format!("Issue {n}"), "state": "open", "user": {"login": who},
        "labels": [{"name": "agent"}], "created_at": created, "updated_at": updated,
        "pull_request": null,
    })
}

fn label(id: u64, on: bool, who: &str, at: &str) -> Value {
    json!({
        "id": id, "type": "label", "body": if on { "1" } else { "" }, "user": {"login": who},
        "label": {"name": "agent"}, "created_at": at, "updated_at": at,
    })
}

fn at(i: &Integrations, repo: &str) -> Box<dyn Forge> {
    let found = job_forge(i, git("unused"), repo, None).unwrap().unwrap();
    assert_eq!(found.0, repo);
    found.1
}

#[test]
fn a_jobs_repository_is_on_the_server_its_address_names() {
    let (_dir, i, f) = server("/git");
    let repo = format!("{}/acme/app", f.base);
    assert_eq!(at(&i, &repo).name(), f.base.split_once("://").unwrap().1);
    // GitHub's, by name or by folder.
    let github = "git@github.com:acme/app.git";
    let none = |repo: &str, url: &str| job_forge(&i, git(url), repo, Some(here())).unwrap();
    assert!(none("acme/app", &repo).is_none() && none("", github).is_none());
    assert!(job_forge(&i, git(&repo), "", None).unwrap().is_none());
    // The folder's own, on the server.
    let (name, _) = none("", &format!("{repo}.git")).unwrap();
    assert_eq!(name, repo);
    // One nobody connected isn't asked, and neither is another server for the same name.
    for away in ["https://git.acme.test/acme/app", "https://acme.test/x"] {
        let e = job_forge(&i, git(""), away, None).err().unwrap();
        assert!(e.contains("isn’t connected"), "{e}");
    }
    let g = at(&i, &repo);
    let e = g.poll(here(), "https://git.acme.test/acme/app", Look::Pulls, "");
    assert!(e.is_err());
    assert!(f.asked().is_empty());
}

#[test]
fn pull_requests_and_issues_since_the_last_look() {
    let (_dir, i, f) = server("");
    let repo = format!("{}/acme/app", f.base);
    let g = at(&i, &repo);
    let mut all = vec![];
    for n in 0..30_u64 {
        let mut p = pr();
        p["number"] = (100 - n).into();
        p["updated_at"] = format!("2026-12-28T10:{:02}:00+07:00", 59 - n).into();
        all.push(p);
    }
    all[0]["merged"] = true.into();
    f.json("GET /repos/acme/app/pulls", json!(all));
    let p = g.poll(here(), &repo, Look::Pulls, "").unwrap();
    assert_eq!((p.events.len(), p.cut), (30, false), "every page");
    let e = &p.events[0];
    assert_eq!(e.key, format!("pr:100:{SHA}"));
    assert_eq!(
        (e.at.as_str(), e.state.as_str()),
        ("2026-12-28T03:59:00Z", "merged")
    );
    assert_eq!(e.link, format!("{repo}/pulls/100"));
    assert_eq!(p.newest, e.at);
    // Back to the last look, no further.
    f.forget();
    let since = "2026-12-28T03:50:00Z";
    g.poll(here(), &repo, Look::Pulls, since).unwrap();
    assert_eq!(f.asked().len(), 1);

    let mut pull = issue(9, "ann", THEN, THEN);
    pull["pull_request"] = json!({});
    f.json(
        "GET /repos/acme/app/issues",
        json!([issue(8, "ann", THEN, THEN), pull]),
    );
    let p = g.poll(here(), &repo, Look::Issues, "").unwrap();
    let keys: Vec<&str> = p.events.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, ["issue:8"]);
    assert_eq!(p.events[0].link, format!("{repo}/issues/8"));
}

#[test]
fn a_label_is_an_event_when_it_is_put_on() {
    let (_dir, i, f) = server("");
    let repo = format!("{}/acme/app", f.base);
    let g = at(&i, &repo);
    let first = g.poll(here(), &repo, Look::Labelled, "").unwrap();
    // The server's clock (its Date header), not this computer's.
    assert_eq!(first.newest, "2026-12-28T04:00:00Z");
    assert!(first.events.is_empty());
    assert_eq!(f.log(), ["GET /version"]);

    let now = "2026-12-28T04:05:00Z";
    f.json(
        "GET /repos/acme/app/issues",
        json!([issue(8, "ann", THEN, now)]),
    );
    f.json(
        "GET /repos/acme/app/issues/8/timeline",
        json!([
            label(9, true, "ann", THEN),
            {"id": 12, "type": "comment", "body": "1", "user": {"login": "ann"}, "created_at": now},
            label(13, false, "ann", now),
            label(14, true, "bo", now),
        ]),
    );
    f.forget();
    let p = g
        .poll(here(), &repo, Look::Labelled, &first.newest)
        .unwrap();
    let [e] = &p.events[..] else {
        panic!("{:?}", p.events)
    };
    assert_eq!((e.key.as_str(), e.order, e.number), ("label:14", 14, 8));
    assert_eq!((e.actor.as_str(), e.author.as_str()), ("bo", "ann"));
    assert_eq!(
        (e.labels.clone(), p.newest.as_str()),
        (vec!["agent".to_string()], now)
    );
    assert!(f.asked()[0].path.contains("since=2026-12-28T04%3A00%3A00Z"));
}

#[test]
fn failed_checks_of_pull_requests_and_branches() {
    let (_dir, i, f) = server("");
    let repo = format!("{}/acme/app", f.base);
    let g = at(&i, &repo);
    let (new, old) = ("c".repeat(40), "d".repeat(40));
    let at_time = |mut s: Value, at: &str| {
        s["updated_at"] = at.into();
        s
    };
    let mut stopped = status("slow", "failure", "");
    stopped["description"] = "Has been cancelled".into();
    checks(
        &f,
        json!([
            at_time(
                status(
                    "ci.yml / test (push)",
                    "failure",
                    "/acme/app/actions/runs/1/jobs/2"
                ),
                "2026-12-28T03:10:00Z"
            ),
            stopped,
            status("lint", "success", ""),
        ]),
    );
    let commit = |sha: &str| json!({"sha": sha, "commit": {"message": "Break it\n\nreally"}, "author": {"login": "bo"}});
    f.json(
        "GET /repos/acme/app/commits",
        json!([commit(&new), commit(SHA)]),
    );
    f.json(
        &format!("GET /repos/acme/app/commits/{new}/status"),
        json!({"statuses": [at_time(status("deploy", "error", ""), "2026-12-28T03:20:00Z")]}),
    );
    f.json(
        &format!("GET /repos/acme/app/commits/{old}/status"),
        json!({"statuses": null}),
    );
    f.json(
        "GET /repos/acme/app/branches",
        json!([
            {"name": "release/1", "commit": {"timestamp": THEN}},
            {"name": "topic", "commit": {"timestamp": THEN}},
        ]),
    );
    let p = g
        .poll(here(), &repo, Look::Checks("release/*"), "")
        .unwrap();
    let keys: Vec<&str> = p.events.iter().map(|e| e.key.as_str()).collect();
    // The pull request's commit is on the branch too: its check counts once.
    // Both are the first of their commit: the commit tells them apart.
    assert_eq!(keys, [format!("status:{new}:1"), format!("status:{SHA}:1")]);
    assert_eq!(p.newest, "2026-12-28T03:20:00Z");
    let (deploy, test) = (&p.events[0], &p.events[1]);
    assert_eq!(
        (deploy.branch.as_str(), deploy.own_branch),
        ("release/1", true)
    );
    assert_eq!(
        (deploy.title.as_str(), deploy.author.as_str()),
        ("Break it", "bo")
    );
    assert_eq!(deploy.link, format!("{repo}/commit/{new}"));
    assert_eq!((test.number, test.own_branch, test.order), (7, false, 0));
    assert_eq!(test.check_link, format!("{repo}/actions/runs/1/jobs/2"));
    let list = f
        .asked()
        .iter()
        .filter(|a| a.path.contains("/commits?"))
        .count();
    assert_eq!(list, 1, "only the branch that fits");
    assert!(f
        .asked()
        .iter()
        .any(|a| a.path.contains("sha=release%2F1&")));
}

#[test]
fn who_can_write_is_the_servers_word_or_an_error() {
    let (_dir, i, f) = server("");
    let repo = format!("{}/acme/app", f.base);
    let g = at(&i, &repo);
    let may = |who: &str| g.has_write(here(), &repo, who);
    for (who, permission, yes) in [
        ("ann", "write", true),
        ("bo", "read", false),
        ("cy", "owner", true),
    ] {
        f.json(
            &format!("GET /repos/acme/app/collaborators/{who}/permission"),
            json!({ "permission": permission }),
        );
        assert_eq!(may(who), Ok(yes), "{who}");
    }
    assert_eq!(may("boss"), Ok(true), "one's own, from the repository");
    f.forget();
    assert_eq!(may("gone"), Ok(false));
    assert_eq!(f.asked().len(), 1);
    assert_eq!((may("a/../b"), may("")), (Ok(false), Ok(false)));
    assert_eq!(f.asked().len(), 1);
    f.answer(
        "GET /repos/acme/app/collaborators/dee/permission",
        403,
        json!({"message": "Only admins can query all permissions"}),
    );
    assert!(may("dee").unwrap_err().contains("admin’s token"));
}

#[test]
fn a_later_commits_failure_starts_the_job_though_its_number_was_seen() {
    let (dir, i, f) = server("");
    let mut t = EventTrigger::new(EventKind::CheckFailed);
    t.repo = format!("{}/acme/app", f.base);
    let job = job(ScheduleWhen::Event(Box::new(t)));
    let engine = Engine::open(
        dir.path().join("e.json"),
        std::slice::from_ref(&job),
        0,
        Box::new(|_| {}),
    );
    let here = [JobHere {
        job: job.clone(),
        folder: None,
    }];
    let mut now = 1_800_000_000_000;
    let mut step = || {
        now += 10 * 60_000;
        engine.step(&here, &Window(&i), now);
        let e = engine.ready(&job, now);
        if let Some(e) = &e {
            assert!(engine.take(&job.id, &e.key, now));
            engine.started(&job.id, true);
        }
        e
    };
    f.json(
        "GET /repos/acme/app/collaborators/ann/permission",
        json!({"permission": "write"}),
    );
    let fails = |sha: &str, at: &str| {
        let mut s = status("test", "failure", "");
        s["updated_at"] = at.into();
        f.json(
            &format!("GET /repos/acme/app/commits/{sha}/status"),
            json!({ "statuses": [s] }),
        );
        let mut on = pr();
        on["head"]["sha"] = sha.into();
        f.json("GET /repos/acme/app/pulls", json!([on]));
    };
    fails(SHA, "2026-12-28T04:05:00Z");
    assert!(step().is_none(), "the first look only looks");
    let next = "c".repeat(40);
    fails(&next, "2026-12-28T04:15:00Z");
    let e = step().expect("its number was used by another commit");
    assert_eq!(e.key, format!("status:{next}:1"));
    assert!(step().is_none(), "once");
}

struct Window<'a>(&'a Integrations);

impl Hub for Window<'_> {
    fn open(
        &self,
        repo: &str,
        folder: Option<&Path>,
    ) -> Result<(String, Box<dyn Forge + '_>), String> {
        match job_forge(self.0, git("unused"), repo, folder)? {
            Some(found) => Ok(found),
            None => {
                github_name(&git("unused"), repo, folder).map(|r| panic!("asked GitHub for {r}"))
            }
        }
    }
    fn home(&self) -> &Path {
        here()
    }
}

#[test]
fn an_event_starts_one_run_and_a_strangers_none() {
    let (dir, i, f) = server("/git");
    let repo = format!("{}/acme/app", f.base);
    let mut t = EventTrigger::new(EventKind::Issue);
    t.repo = repo.clone();
    t.label = "agent".into();
    // As it is saved: the address comes back.
    let t = EventTrigger::parse(&serde_json::to_value(&t).unwrap()).unwrap();
    let job = job(ScheduleWhen::Event(Box::new(t)));
    let engine = Engine::open(
        dir.path().join("e.json"),
        std::slice::from_ref(&job),
        0,
        Box::new(|_| {}),
    );
    let here = [JobHere {
        job: job.clone(),
        folder: None,
    }];
    let mut now = 1_800_000_000_000;
    let mut step = || {
        now += 10 * 60_000;
        engine.step(&here, &Window(&i), now);
        let e = engine.ready(&job, now);
        if let Some(e) = &e {
            assert!(engine.take(&job.id, &e.key, now));
            engine.started(&job.id, true);
        }
        e
    };
    let (a, b) = ("2026-12-28T04:05:00Z", "2026-12-28T04:06:00Z");
    f.json(
        "GET /repos/acme/app/issues",
        json!([issue(8, "ann", THEN, b)]),
    );
    f.json(
        "GET /repos/acme/app/issues/8/timeline",
        json!([
            label(9, true, "ann", THEN),
            label(14, true, "eve", a),
            label(15, true, "ann", b)
        ]),
    );
    f.json(
        "GET /repos/acme/app/collaborators/ann/permission",
        json!({"permission": "write"}),
    );
    f.json(
        "GET /repos/acme/app/collaborators/eve/permission",
        json!({"permission": "read"}),
    );
    assert!(step().is_none(), "the first look only looks");
    let e = step().unwrap();
    assert_eq!(
        (e.key.as_str(), e.repo.as_str()),
        ("label:15", repo.as_str())
    );
    assert_eq!(e.link, format!("{repo}/issues/8"));
    assert!(step().is_none() && step().is_none());
    assert!(engine.status(&job, now).error.is_empty());
}

fn job(when: ScheduleWhen) -> ScheduledJob {
    ScheduledJob {
        id: "j-1".into(),
        ws_id: "w-1".into(),
        account_id: "a-1".into(),
        prompt: "Fix it".into(),
        model: None,
        effort: None,
        chat_mode: None,
        when,
        target: ScheduleTarget::New,
        at_limit: "wait".into(),
        enabled: true,
        one_shot: false,
        next_at: None,
        runs: vec![],
    }
}
