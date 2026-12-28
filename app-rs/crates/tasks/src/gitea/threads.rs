//! The review threads of a pull request on a Gitea server (#307). Its API knows comments, not
//! threads: those of one review on the same line are one, answered and resolved through its first
//! comment. Replies came with Gitea 1.27 and resolving with 1.26; on an older server threads can
//! be read and sent to an agent, and what it can't do isn't offered.

use beekumi_git::{check_reply, hunk_end, PrState, PrView, ReviewThread, ThreadComment};
use beekumi_i18n::t;
use serde_json::{json, Value};

use super::pulls::Gitea;
use super::{list, name, utc, Version};
use crate::http::Fail;
use crate::{line, text};

const REPLIES: Version = Version(1, 27);
const RESOLVING: Version = Version(1, 26);
/// Reviews whose comments are read, the newest: each is a question of its own.
const REVIEWS_MAX: usize = 50;
const COMMENTS_MAX: usize = 50;
const PATH_MAX: usize = 1_000;

/// What the user may do with the threads of a pull request.
pub(super) struct May {
    pub reply: bool,
    pub resolve: bool,
}

impl May {
    /// `push`: they can write to the repository; `mine`: the pull request is theirs.
    pub fn of(version: Version, pr: &Value, push: bool, mine: bool) -> May {
        let locked = pr["is_locked"] == true;
        May {
            reply: version >= REPLIES && (push || !locked),
            resolve: version >= RESOLVING && (push || mine),
        }
    }
}

/// The line a comment is on, and whether that is the old file's; None: no line.
fn place(c: &Value) -> Option<(u64, bool)> {
    let at = |key: &str| c[key].as_u64().filter(|n| *n > 0);
    at("position")
        .map(|n| (n, false))
        .or(at("original_position").map(|n| (n, true)))
}

/// The threads in one review's comments, in the order they were begun.
fn of_review(
    g: &Gitea,
    number: u64,
    review: &Value,
    comments: &[Value],
    may: &May,
) -> Vec<ReviewThread> {
    let pending = review["state"] == "PENDING";
    let mut all: Vec<&Value> = comments.iter().filter(|c| c["id"].is_u64()).collect();
    all.sort_by_key(|c| c["id"].as_u64());
    let mut groups: Vec<Vec<&Value>> = vec![];
    for c in all {
        let same = |of: &&mut Vec<&Value>| of[0]["path"] == c["path"] && place(of[0]) == place(c);
        match groups.iter_mut().find(same) {
            Some(of) => of.push(c),
            None => groups.push(vec![c]),
        }
    }
    let str_of = |v: &Value, key: &str| v[key].as_str().unwrap_or("").to_string();
    let thread = |of: Vec<&Value>| {
        let first = of[0];
        let id = first["id"].as_u64().unwrap_or(0);
        let at = place(first);
        let old_side = at.is_some_and(|(_, old)| old);
        ReviewThread {
            id: format!("{number}:{id}"),
            path: line(&str_of(first, "path"), PATH_MAX),
            lines: at.map(|(n, _)| (n, n)),
            old_side,
            // Said of the commit it was written on, which isn't the newest any more.
            outdated: review["stale"] == true,
            resolved: first["resolver"].is_object(),
            code: match at {
                Some(_) => hunk_end(&str_of(first, "diff_hunk"), 1, old_side),
                None => vec![],
            },
            more: of.len().saturating_sub(COMMENTS_MAX),
            comments: of
                .iter()
                .take(COMMENTS_MAX)
                .map(|c| ThreadComment {
                    author: name(&c["user"]["login"]),
                    body: text(&str_of(c, "body"), beekumi_git::GH_COMMENT_MAX),
                    at: utc(&c["created_at"]),
                    pending,
                })
                .collect(),
            url: Some(format!("{}#issuecomment-{id}", g.pr_page(number))),
            // One in a review nobody has seen yet has nobody to answer.
            can_reply: may.reply && !pending,
            can_resolve: may.resolve && !pending,
        }
    };
    groups.into_iter().map(thread).collect()
}

/// The threads of these reviews, and how many comments are in the ones not read.
pub(super) fn read(
    g: &Gitea,
    pr: &PrView,
    reviews: &[Value],
    may: &May,
) -> Result<(Vec<ReviewThread>, usize), Fail> {
    let comments = |r: &Value| r["comments_count"].as_u64().unwrap_or(0) as usize;
    let with: Vec<&Value> = reviews.iter().filter(|r| comments(r) > 0).collect();
    let (left, read) = with.split_at(with.len().saturating_sub(REVIEWS_MAX));
    let mut out = vec![];
    for r in read {
        let id = r["id"].as_u64().ok_or(Fail::NotIt)?;
        let path = g.at(&format!("/pulls/{}/reviews/{id}/comments", pr.number));
        let mut threads = of_review(g, pr.number, r, list(&g.server.get(&path)?), may);
        if matches!(pr.state, PrState::Merged | PrState::Closed) {
            // As it was when it ended: nothing on it is out of date.
            threads.iter_mut().for_each(|t| t.outdated = false);
        }
        out.extend(threads);
    }
    Ok((out, left.iter().map(|r| comments(r)).sum()))
}

/// The pull request and first comment of a thread's id.
fn parts(id: &str) -> Result<(u64, u64), String> {
    let of = |s: &str| s.parse::<u64>().ok().filter(|n| *n > 0);
    id.split_once(':')
        .and_then(|(pr, comment)| Some((of(pr)?, of(comment)?)))
        .ok_or_else(|| t!("Not a review thread.").into())
}

pub(super) fn reply(g: &Gitea, id: &str, body: &str) -> Result<(), String> {
    let (number, comment) = parts(id)?;
    let body = check_reply(body)?;
    let path = g.at(&format!("/pulls/{number}/comments/{comment}/replies"));
    let sent = g.server.post(&path, &json!({ "body": body }));
    sent.map(|_| ()).map_err(|f| g.say(f))
}

pub(super) fn resolve(g: &Gitea, id: &str, resolved: bool) -> Result<(), String> {
    let (_, comment) = parts(id)?;
    let what = if resolved { "resolve" } else { "unresolve" };
    let path = g.at(&format!("/pulls/comments/{comment}/{what}"));
    let done = g.server.post(&path, &json!({}));
    done.map(|_| ()).map_err(|f| g.say(f))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_threads_id_is_two_numbers() {
        assert_eq!(parts("7:42"), Ok((7, 42)));
        for bad in ["42", "7:0", "7:4/../1", "7:4:1", "PRRT_x", ""] {
            assert!(parts(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_what_the_server_and_the_user_can_do_is_offered() {
        let may = |v, pr: Value, push, mine| {
            let m = May::of(v, &pr, push, mine);
            (m.reply, m.resolve)
        };
        let open = || json!({"is_locked": false});
        assert_eq!(may(Version(1, 25), open(), true, true), (false, false));
        assert_eq!(may(Version(1, 26), open(), true, false), (false, true));
        assert_eq!(may(Version(28, 5), open(), false, false), (true, false));
        assert_eq!(may(Version(28, 5), open(), false, true), (true, true));
        let locked = json!({"is_locked": true});
        assert_eq!(may(Version(28, 5), locked, false, true), (false, true));
    }
}
