//! The same client against a real Gitea, for trying a version by hand. It makes a repository
//! of its own and leaves it there, so only for a throwaway server:
//!
//! `docker run -d -p 127.0.0.1:3000:3000 -e GITEA__security__INSTALL_LOCK=true gitea/gitea:<version>`,
//! an admin made with `gitea admin user create`, a token of it with every permission, then
//! `GITEA_URL=http://127.0.0.1:3000 GITEA_TOKEN=… cargo test -p beekumi-tasks live -- --ignored`

use beekumi_git::{Look, MergeAsk, MergeMethod, PrRequest, PrState, PrStep};
use beekumi_tasks::{issues_of, job_forge, Filter, Github, Query, Request, Stage, JSON_MAX};

use super::*;

struct Real {
    base: String,
    token: String,
}

impl Real {
    /// What the app itself never does: made for the test.
    fn make(&self, path: &str, body: Value) -> Value {
        let r = ureq_http(&Request {
            url: &format!("{}/api/v1{path}", self.base),
            auth: &format!("token {}", self.token),
            body: Some(body.to_string()),
            verb: None,
            max: JSON_MAX,
        })
        .unwrap();
        assert!(
            (200..300).contains(&r.status),
            "{path}: {} {}",
            r.status,
            r.body
        );
        serde_json::from_str(&r.body).unwrap_or(Value::Null)
    }
}

#[test]
#[ignore = "needs a real Gitea"]
fn a_real_server_does_what_the_fake_one_does() {
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} isn't set"));
    let real = Real {
        base: var("GITEA_URL"),
        token: var("GITEA_TOKEN"),
    };
    let (dir, i) = app();
    let c = i.connect(GITEA, &real.base, "", &real.token).unwrap();
    for (file, text) in all_files(dir.path()) {
        assert!(
            !text.contains(&real.token) || file.contains("secrets"),
            "{file}"
        );
    }
    let at = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    let name = format!("live-{at}");
    let made = real.make(
        "/user/repos",
        json!({"name": name, "auto_init": true, "default_branch": "main"}),
    );
    let repo = format!("/repos/{}/{name}", c.who);
    let file = json!({"content": "b25lCnR3bwo=", "message": "Fix the login", "branch": "main", "new_branch": "feat/x"});
    let sha = real.make(&format!("{repo}/contents/a.txt"), file)["commit"]["sha"].clone();
    let sha = sha.as_str().unwrap();

    // Over HTTP, and over SSH at whatever address the server says for that.
    let web = format!("{}/{}/{name}.git", c.base, c.who);
    let g = forge(&i, &web);
    assert_eq!(
        forge(&i, made["ssh_url"].as_str().unwrap()).name(),
        g.name()
    );

    let req = PrRequest {
        title: "Fix the login".into(),
        body: "Why".into(),
        base: "main".into(),
        draft: true,
    };
    let first = g.create_pr(here(), &req).unwrap();
    let again = g.create_pr(here(), &req).unwrap();
    assert!(!first.existed && again.existed && first.url == again.url);
    let context =
        json!({"context": "ci", "state": "failure", "target_url": "https://ci.example.invalid/1"});
    real.make(&format!("{repo}/statuses/{sha}"), context);
    let n = first.url.rsplit('/').next().unwrap().to_string();
    let review = json!({"event": "COMMENT", "body": "", "comments": [
        {"path": "a.txt", "body": "why two?", "new_position": 2}]});
    real.make(&format!("{repo}/pulls/{n}/reviews"), review);

    let look = || {
        let pr = g.pr_view(here()).unwrap().pr.unwrap();
        let work = g.pr_work(here(), &pr).unwrap();
        (pr, work)
    };
    let (pr, w) = look();
    assert_eq!((pr.state, pr.checks.len()), (PrState::Draft, 1));
    let t = &w.threads[0];
    assert_eq!((t.path.as_str(), t.lines), ("a.txt", Some((2, 2))));
    eprintln!("replies: {}, resolving: {}", t.can_reply, t.can_resolve);
    if t.can_reply {
        g.reply(here(), &t.id, "because").unwrap();
        assert_eq!(look().1.threads[0].comments.len(), 2);
    }
    if t.can_resolve {
        g.resolve(here(), &t.id, true).unwrap();
        assert!(look().1.threads[0].resolved);
        g.resolve(here(), &t.id, false).unwrap();
        assert!(!look().1.threads[0].resolved);
    }
    let of = w.facts.repo.clone();
    let step = |s: PrStep| g.pr_step(here(), &of, pr.number, &s);
    step(PrStep::Close).unwrap();
    assert_eq!(look().0.state, PrState::Closed);
    step(PrStep::Reopen).unwrap();
    step(PrStep::Ready).unwrap();
    // The server works out whether it merges after it was opened again.
    let mut tries = 0;
    while look().1.facts.checking && tries < 20 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        tries += 1;
    }
    let (now, w) = look();
    assert_eq!(
        (now.state, now.title.as_str()),
        (PrState::Open, "Fix the login")
    );
    assert_eq!(beekumi_git::merge_block(&w.facts, 0), None);

    let address = format!("{}/{}/{name}", c.base, c.who);
    let (_, job) = job_forge(&i, git(&web), &address, None).unwrap().unwrap();
    let poll = |what, since: &str| job.poll(here(), &address, what, since).unwrap();
    assert_eq!(poll(Look::Pulls, "").events.len(), 1);
    assert_eq!(poll(Look::Checks(""), "").events.len(), 1);
    assert_eq!(poll(Look::Checks("feat/*"), "").events.len(), 1);
    // Another commit's first check, with the number the first one's has too.
    let file = json!({"content": "b25lCg==", "message": "More", "branch": "main"});
    let other = real.make(&format!("{repo}/contents/b.txt"), file)["commit"]["sha"].clone();
    let fails = json!({"context": "ci", "state": "failure"});
    real.make(
        &format!("{repo}/statuses/{}", other.as_str().unwrap()),
        fails,
    );
    assert_eq!(poll(Look::Checks(""), "").events.len(), 2);
    // More checks than come at once, the failed one after the others.
    for n in 0..60 {
        let passes = json!({"context": format!("a-{n}"), "state": "success"});
        real.make(&format!("{repo}/statuses/{sha}"), passes);
    }
    let (pr, w) = look();
    assert_eq!(pr.checks.len(), 61);
    assert_eq!(w.facts.status, "UNSTABLE");
    assert_eq!(poll(Look::Checks(""), "").events.len(), 2);
    assert!(job.has_write(here(), &address, &c.who).unwrap());
    let before = poll(Look::Labelled, "").newest;
    let label = real.make(
        &format!("{repo}/labels"),
        json!({"name": "agent", "color": "#00aabb"}),
    );
    let bug = json!({"title": "Crash", "body": "It breaks", "labels": [label["id"]]});
    real.make(&format!("{repo}/issues"), bug);
    let labelled = poll(Look::Labelled, &before).events;
    assert_eq!(
        (labelled.len(), labelled[0].labels[0].as_str()),
        (1, "agent")
    );
    assert_eq!(poll(Look::Issues, "").events.len(), 1);

    let hub = Github::here(git(""), git(""), here());
    let (_, all) = issues_of(&i, &git(&web), hub, here()).unwrap();
    let rows = |filter| {
        let q = Query {
            filter,
            ..Query::default()
        };
        all.list(&q).unwrap()
    };
    let key = rows(Filter::Open)[0].key.clone();
    assert_eq!(all.task(&key).unwrap().body, "It breaks");
    for stage in [Stage::Done, Stage::Todo] {
        let to = all.moves(&key).unwrap().remove(0);
        assert_eq!(to.stage, stage);
        all.set_status(&key, &to).unwrap();
    }
    assert_eq!((rows(Filter::Open).len(), rows(Filter::Done).len()), (1, 0));

    let ask = |commit: &str| MergeAsk {
        method: MergeMethod::Squash,
        head: "feat/x".into(),
        base: "main".into(),
        head_commit: commit.into(),
    };
    let e = step(PrStep::Merge(ask(&"a".repeat(40)))).unwrap_err();
    eprintln!("a merge of another commit: {e}");
    // The refused one may have made it check again: "Please try again later".
    let mut done = step(PrStep::Merge(ask(sha)));
    while done.as_ref().is_err_and(|e| e.contains("try again")) && tries < 40 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        tries += 1;
        done = step(PrStep::Merge(ask(sha)));
    }
    done.unwrap();
    assert_eq!(look().0.state, PrState::Merged);
}
