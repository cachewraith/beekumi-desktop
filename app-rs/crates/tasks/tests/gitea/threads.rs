//! Review threads on a Gitea server: put together from its comments, answered, resolved, and
//! only as far as the server's version goes.

use beekumi_git::{threads_message_from, DiffLineKind};

use super::pulls::{look, of, pr, server, REPO};
use super::*;

fn comment(id: u64, who: &str, lines: (u64, u64), body: &str) -> Value {
    json!({
        "id": id, "user": {"login": who}, "body": body, "path": "src/a.rs", "resolver": null,
        "position": lines.0, "original_position": lines.1,
        "diff_hunk": "@@ -1,5 +1,6 @@\n one\n-two\n+TWO", "created_at": "2026-12-28T03:14:51Z",
        "html_url": "http://git.internal/acme/app/pulls/7#issuecomment-1",
    })
}

/// Review 1 with a thread of two on line 2, one on the old line 2, and a resolved one.
fn with_threads(f: &Fake) {
    f.json(
        "GET /repos/acme/app/pulls/7/reviews",
        json!([
            {"id": 1, "state": "COMMENT", "user": {"login": "ann"}, "stale": false, "comments_count": 4},
            {"id": 2, "state": "APPROVED", "user": {"login": "bo"}, "comments_count": 0},
            {"id": 3, "state": "PENDING", "user": {"login": "boss"}, "comments_count": 1},
        ]),
    );
    let mut done = comment(9, "ann", (5, 0), "fixed?");
    done["resolver"] = json!({"login": "boss"});
    f.json(
        "GET /repos/acme/app/pulls/7/reviews/1/comments",
        json!([
            comment(5, "boss", (2, 0), "because"),
            comment(2, "ann", (2, 0), "why TWO?"),
            comment(3, "ann", (0, 2), "old line"),
            done,
        ]),
    );
    f.json(
        "GET /repos/acme/app/pulls/7/reviews/3/comments",
        json!([comment(11, "boss", (2, 0), "not sent yet")]),
    );
}

#[test]
fn comments_on_a_line_are_one_thread() {
    let (_dir, i, f) = server("/git");
    with_threads(&f);
    let (view, work) = look(&i, &f);
    let ids: Vec<&str> = work.threads.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["7:2", "7:3", "7:9", "7:11"]);
    assert!(!f.log().iter().any(|l| l.ends_with("/reviews/2/comments")));
    let t = &work.threads[0];
    assert_eq!(
        (t.path.as_str(), t.lines, t.old_side),
        ("src/a.rs", Some((2, 2)), false)
    );
    let said: Vec<&str> = t.comments.iter().map(|c| c.body.as_str()).collect();
    assert_eq!(
        said,
        ["why TWO?", "because"],
        "in the order they were written"
    );
    assert_eq!(
        t.code.last().unwrap(),
        &(DiffLineKind::Add, "TWO".to_string())
    );
    assert_eq!(
        t.url.as_deref(),
        Some(format!("{}/acme/app/pulls/7#issuecomment-2", f.base).as_str())
    );
    assert!(t.can_reply && t.can_resolve && !t.resolved);
    assert!(work.threads[1].old_side);
    assert!(work.threads[2].resolved);
    let own = &work.threads[3];
    assert!(own.comments[0].pending && !own.can_reply && !own.can_resolve);

    let place = of(&i, &f).name();
    let text = threads_message_from(&place, &beekumi_git::about_pr(&view), &[t]);
    assert!(text.contains(&format!("quoted from {place}")) && !text.contains("GitHub"));
}

#[test]
fn a_reply_and_resolve_go_to_the_first_comment() {
    let (_dir, i, f) = server("");
    let g = of(&i, &f);
    let reply = "POST /repos/acme/app/pulls/7/comments/2/replies";
    f.answer(reply, 201, json!({"id": 12}));
    assert_eq!(g.reply(here(), "7:2", " done \n"), Ok(false));
    assert_eq!(f.asked().last().unwrap().body, json!({"body": "done"}));
    for (what, yes) in [("resolve", true), ("unresolve", false)] {
        let path = format!("POST /repos/acme/app/pulls/comments/2/{what}");
        f.answer(&path, 204, Value::Null);
        g.resolve(here(), "7:2", yes).unwrap();
        assert_eq!(f.log().last().unwrap(), &path);
    }
    f.forget();
    assert!(g.reply(here(), "7:2", "  ").is_err());
    assert!(g.reply(here(), "7/../8:2", "x").is_err());
    assert!(g.resolve(here(), "PRRT_x", true).is_err());
    assert!(f.asked().is_empty());

    // Fewer rights than it looked like.
    f.answer(reply, 403, json!({"message": "no"}));
    let e = g.reply(here(), "7:2", "x").unwrap_err();
    assert!(
        e.contains(f.at()) && e.contains("isn\u{2019}t allowed"),
        "{e}"
    );
}

#[test]
fn an_older_server_offers_only_what_it_can() {
    for (version, reply, resolve) in [
        ("1.20.6", false, false),
        ("1.26.4", false, true),
        ("1.27.0", true, true),
        ("13.0.1+gitea-1.22.0", false, false),
    ] {
        let (_dir, i, f) = server("");
        f.json("GET /version", json!({ "version": version }));
        with_threads(&f);
        let t = &look(&i, &f).1.threads[0];
        assert_eq!((t.can_reply, t.can_resolve), (reply, resolve), "{version}");
    }
}

#[test]
fn someone_who_may_only_read_can_answer_but_not_resolve() {
    let (_dir, i, f) = server("");
    with_threads(&f);
    f.json(
        "GET /repos/acme/app",
        json!({"permissions": {"pull": true}, "allow_merge_commits": true}),
    );
    f.json(
        "GET /repos/acme/app/branches/main",
        json!({"name": "main", "user_can_merge": false}),
    );
    let w = look(&i, &f).1;
    assert!(w.threads[0].can_reply && !w.threads[0].can_resolve);
    assert!(!w.facts.can_close && !w.facts.can_write);
    let mut locked = pr();
    locked["is_locked"] = true.into();
    f.json("GET /repos/acme/app/pulls/7", locked);
    assert!(!look(&i, &f).1.threads[0].can_reply);
    assert_eq!(w.facts.repo, REPO);
}
