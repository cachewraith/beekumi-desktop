//! The issues of a repository on a Gitea server: listed, read, closed, and a chat's linked one
//! asked only of its own server.

use beekumi_core::task_link::TaskLink;
use beekumi_tasks::{issues_of, Fail, Filter, Github, Move, Query, Row, Stage, Task, Tracker};

use super::*;

/// GitHub's issues, which nothing here may ask for.
struct NoGithub;

impl Tracker for NoGithub {
    fn list(&self, _: &Query) -> Result<Vec<Row>, Fail> {
        panic!("GitHub was asked")
    }
    fn task(&self, _: &str) -> Result<Task, Fail> {
        panic!("GitHub was asked")
    }
    fn moves(&self, _: &str) -> Result<Vec<Move>, Fail> {
        panic!("GitHub was asked")
    }
    fn set_status(&self, _: &str, _: &Move) -> Result<(), Fail> {
        panic!("GitHub was asked")
    }
}

fn of(i: &Integrations, url: &str) -> Box<dyn Tracker> {
    let (place, all) = issues_of(i, &git(url), NoGithub, here()).unwrap();
    assert_eq!(place.source, GITEA);
    all
}

pub fn issue(n: u64, who: &str) -> Value {
    json!({
        "number": n, "title": "Crash\non start", "body": "It\u{0} breaks", "state": "open",
        "user": {"login": who}, "labels": [{"name": "bug"}], "comments": 2,
        "updated_at": "2026-01-02T10:04:05+07:00", "pull_request": null,
        // Its own name for itself is another one.
        "html_url": format!("http://git.internal/acme/app/issues/{n}"),
    })
}

fn link(url: String) -> TaskLink {
    TaskLink {
        source: GITEA,
        key: "#7".into(),
        title: "Crash".into(),
        url,
    }
}

#[test]
fn issues_are_listed_as_githubs_are() {
    let (_dir, i) = app();
    let f = Fake::new("/git");
    i.connect(GITEA, &f.base, "", TOKEN).unwrap();
    let t = of(&i, &format!("{}/acme/app.git", f.base));
    let mut pull = issue(9, "ann");
    pull["pull_request"] = json!({"merged": false});
    f.json(
        "GET /repos/acme/app/issues",
        json!([issue(7, "ann"), pull, issue(8, "boss")]),
    );
    f.forget();
    let q = |filter, mine, text: &str| Query {
        filter,
        mine,
        text: text.into(),
        scope: None,
    };
    let rows = t.list(&q(Filter::Open, false, "")).unwrap();
    let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, ["#7", "#8"], "a pull request is no issue");
    assert_eq!(rows[0].title, "Crash on start");
    assert_eq!(rows[0].url, format!("{}/acme/app/issues/7", f.base));
    assert_eq!(rows[0].updated, Some(1_767_323_045_000));
    assert_eq!((rows[0].comments, rows[0].own), (Some(2), false));
    assert!(rows[1].own);

    t.list(&q(Filter::Done, true, "log in & out")).unwrap();
    assert!(t.list(&q(Filter::Doing, false, "")).unwrap().is_empty());
    let list = "GET /repos/acme/app/issues?type=issues";
    assert_eq!(
        f.log(),
        [
            format!("{list}&state=open&limit=50&page=1"),
            format!("{list}&state=closed&limit=50&page=1&assigned_by=boss&q=log%20in%20%26%20out"),
        ]
    );
}

#[test]
fn one_is_read_with_its_comments_closed_and_reopened() {
    let (_dir, i) = app();
    let f = Fake::new("");
    i.connect(GITEA, &f.base, "", TOKEN).unwrap();
    let t = i
        .linked(&link(format!("{}/acme/app/issues/7", f.base)))
        .ok()
        .unwrap();
    f.json("GET /repos/acme/app/issues/7", issue(7, "ann"));
    let said: Vec<Value> = (0..120)
        .map(|n| json!({"user": {"login": "bo"}, "body": format!("c{n}"), "created_at": "2026-01-02T03:04:05Z"}))
        .collect();
    f.json("GET /repos/acme/app/issues/7/comments", json!(said));
    let one = t.task("#7").unwrap();
    assert_eq!(
        (one.body.as_str(), one.author.as_str()),
        ("It breaks", "ann")
    );
    assert_eq!(one.comments.len(), 100);
    assert_eq!(one.comments[99].body, "c119", "the newest are kept");

    let to = t.moves("#7").unwrap();
    assert_eq!((to.len(), to[0].stage), (1, Stage::Done));
    f.answer("PATCH /repos/acme/app/issues/7", 201, json!({}));
    t.set_status("#7", &to[0]).unwrap();
    assert_eq!(f.asked().last().unwrap().body, json!({"state": "closed"}));
    let mut closed = issue(7, "ann");
    closed["state"] = "closed".into();
    f.json("GET /repos/acme/app/issues/7", closed);
    let to = t.moves("#7").unwrap();
    t.set_status("#7", &to[0]).unwrap();
    assert_eq!(f.asked().last().unwrap().body, json!({"state": "open"}));

    f.forget();
    for bad in ["#0", "7/../8", "ENG-7", ""] {
        assert_eq!(t.task(bad).unwrap_err(), Fail::NotFound, "{bad}");
    }
    assert!(f.asked().is_empty());

    let scope = "token does not have at least one of required scope(s), required=[write:issue], token scope=read:issue";
    f.answer(
        "PATCH /repos/acme/app/issues/7",
        403,
        json!({ "message": scope }),
    );
    let e = t.set_status("#7", &to[0]).unwrap_err().say(GITEA);
    assert!(e.contains("issue: Read and Write"), "{e}");
}

#[test]
fn two_servers_and_github_side_by_side() {
    let (_dir, i) = app();
    let (a, b) = (Fake::new(""), Fake::new("/git"));
    for f in [&a, &b] {
        i.connect(GITEA, &f.base, "", TOKEN).unwrap();
        f.json("GET /repos/acme/app/issues/7", issue(7, "ann"));
        f.json("GET /repos/acme/app/issues/7/comments", json!([]));
        f.forget();
    }
    // The same repository name and number on each.
    let ours = i
        .linked(&link(format!("{}/acme/app/issues/7", b.base)))
        .ok()
        .unwrap();
    ours.task("#7").unwrap();
    assert!(a.asked().is_empty() && b.asked().len() == 2);
    b.forget();
    of(&i, &format!("{}/acme/app", a.base)).task("#7").unwrap();
    assert!(b.asked().is_empty() && a.asked().len() == 2);
    a.forget();

    let gone = i.linked(&link("https://old.acme.test/acme/app/issues/7".into()));
    let e = gone.err().unwrap().say(GITEA);
    assert!(e.contains("not connected"), "{e}");

    // A GitHub folder beside them goes through gh, which is what answers here.
    let gh = |args: &[&str], _: &Path, _: bool| -> Result<String, GitError> {
        Ok(match args {
            ["api", ..] => r#"[{"number":7,"title":"Hub"}]"#.into(),
            _ => String::new(),
        })
    };
    let run = |args: &[&str], cwd: &Path, slow: bool| {
        git("git@github.com:acme/app.git").run(args, cwd, slow)
    };
    let both = |args: &[&str], cwd: &Path, slow: bool| match args {
        ["api", ..] | ["auth", ..] => gh(args, cwd, slow),
        _ => run(args, cwd, slow),
    };
    let hub = Github::here(both, both, here());
    let (place, all) = issues_of(&i, &both, hub, here()).unwrap();
    assert_eq!(place.name, "GitHub");
    assert_eq!(all.list(&Query::default()).unwrap()[0].title, "Hub");
    assert!(a.asked().is_empty() && b.asked().is_empty());

    // A server nobody connected is neither.
    let e = issues_of(&i, &git("https://old.acme.test/a/b"), NoGithub, here());
    assert!(e.err().unwrap().contains("Settings → Integrations"));
}
