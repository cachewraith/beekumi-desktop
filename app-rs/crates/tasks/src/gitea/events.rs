//! What happened in a repository on a Gitea server, for jobs that start from it (#284, #307):
//! the same events as from GitHub, with keys that name each for good. A server is asked at the
//! job's interval, nothing has to reach this computer. Times are the server's, in UTC, so two
//! looks can be compared.

use beekumi_git::{glob_match, CheckState, Polled, RepoEvent, GH_TITLE_MAX};
use beekumi_i18n::t;
use serde_json::Value;

use super::pulls::Gitea;
use super::{checks, enc_value, list, name, utc, PER_PAGE};
use crate::http::Fail;
use crate::line;

/// Pages read at one look: 500 changed pull requests or issues.
const PAGES_MAX: usize = 10;
/// Labels: issues changed since the last look that are looked into, each a question of its own.
const LABELLED_MAX: usize = 50;
/// Failed checks: open pull requests (the last changed) and commits of a branch looked at.
const PULLS_MAX: usize = 30;
const COMMITS_MAX: usize = 10;
/// Branches a `*` is looked up as, the newest first.
const BRANCHES_MAX: usize = 10;

fn title(v: &Value) -> String {
    let first = v.as_str().unwrap_or("").lines().next().unwrap_or("");
    line(first, GH_TITLE_MAX)
}

/// Reads pages, the newest first, until one ends before `since` (empty: every page).
fn pages(
    g: &Gitea,
    path: &str,
    since: &str,
    stamp: &str,
    event: impl Fn(&Value) -> Option<RepoEvent>,
) -> Result<Polled, Fail> {
    let mut out = Polled {
        cut: !since.is_empty(),
        ..Polled::default()
    };
    let mut read = 0;
    for n in 1..=PAGES_MAX {
        let page = g.server.page(path, n)?;
        let rows = list(&page.rows);
        read += rows.len();
        if n == 1 {
            out.newest = rows.first().map(|r| utc(&r[stamp])).unwrap_or_default();
        }
        out.events.extend(rows.iter().filter_map(&event));
        let old = rows.last().is_none_or(|r| utc(&r[stamp]).as_str() < since);
        if old || page.total.is_some_and(|t| read >= t) {
            out.cut = false;
            break;
        }
    }
    if out.newest.as_str() < since {
        out.newest = since.into();
    }
    Ok(out)
}

fn labels(v: &Value) -> Vec<String> {
    let all = list(&v["labels"]).iter();
    all.map(|l| name(&l["name"])).collect()
}

/// A pull request as the event of its newest commit.
fn pull(g: &Gitea, pr: &Value) -> Option<RepoEvent> {
    let number = pr["number"].as_u64()?;
    let commit = checks::sha(&pr["head"]["sha"])?;
    let state = if pr["merged"] == true {
        "merged".into()
    } else {
        name(&pr["state"])
    };
    Some(RepoEvent {
        key: format!("pr:{number}:{commit}"),
        group: format!("pr:{number}:"),
        order: number,
        at: utc(&pr["updated_at"]),
        action: "opened".into(),
        number,
        title: title(&pr["title"]),
        branch: name(&pr["head"]["label"]),
        base: name(&pr["base"]["ref"]),
        author: name(&pr["user"]["login"]),
        labels: labels(pr),
        state,
        link: g.pr_page(number),
        commit,
        ..RepoEvent::default()
    })
}

/// Pull requests by last change. Which of them are new is the caller's to know.
pub(super) fn pulls(g: &Gitea, since: &str) -> Result<Polled, Fail> {
    let path = g.at("/pulls?state=all&sort=recentupdate");
    pages(g, &path, since, "updated_at", |pr| pull(g, pr))
}

fn issue(g: &Gitea, i: &Value) -> Option<RepoEvent> {
    // A server without `type` gives pull requests too.
    let number = i["number"]
        .as_u64()
        .filter(|_| !i["pull_request"].is_object())?;
    Some(RepoEvent {
        key: format!("issue:{number}"),
        order: number,
        at: utc(&i["created_at"]),
        action: "opened".into(),
        number,
        title: title(&i["title"]),
        author: name(&i["user"]["login"]),
        labels: labels(i),
        state: name(&i["state"]),
        link: g.page(&format!("/issues/{number}")),
        ..RepoEvent::default()
    })
}

pub(super) fn issues(g: &Gitea, since: &str) -> Result<Polled, Fail> {
    let path = g.at("/issues?type=issues&state=all");
    pages(g, &path, since, "created_at", |i| issue(g, i))
}

/// Labels put on issues since the last look. The first look only notes the server's time: what
/// was labelled before is old, and would take a question for every issue there is.
pub(super) fn labelled(g: &Gitea, since: &str) -> Result<Polled, Fail> {
    if since.is_empty() {
        return Ok(Polled {
            newest: g.server.clock()?,
            ..Polled::default()
        });
    }
    let after = enc_value(since);
    let path = g.at(&format!("/issues?type=issues&state=all&since={after}"));
    let mut changed = vec![];
    let more = g.server.rows(&path, LABELLED_MAX.div_ceil(PER_PAGE), |i| {
        changed.push(i.clone());
        true
    })?;
    let mut out = Polled {
        newest: since.into(),
        cut: more,
        ..Polled::default()
    };
    for i in &changed {
        let newest = utc(&i["updated_at"]);
        out.newest = std::mem::take(&mut out.newest).max(newest);
        let Some(of) = issue(g, i) else {
            continue;
        };
        let path = g.at(&format!("/issues/{}/timeline?since={after}", of.number));
        g.server.history(&path, PAGES_MAX, |e| {
            let at = utc(&e["created_at"]);
            // A label taken off is one of these too, without the "1".
            if e["type"] != "label" || e["body"] != "1" || at.as_str() < since {
                return;
            }
            let Some(id) = e["id"].as_u64() else {
                return;
            };
            out.events.push(RepoEvent {
                key: format!("label:{id}"),
                order: id,
                at,
                action: "labelled".into(),
                actor: name(&e["user"]["login"]),
                labels: vec![name(&e["label"]["name"])],
                ..of.clone()
            });
        })?;
    }
    out.events.sort_by_key(|e| std::cmp::Reverse(e.order));
    Ok(out)
}

/// The failed checks of one commit, each as `of` with the check in it.
fn failed(g: &Gitea, sha: &str, of: &RepoEvent, out: &mut Polled) -> Result<(), Fail> {
    let (all, more) = g.statuses(sha)?;
    out.cut |= more;
    for s in all {
        let at = match utc(&s["updated_at"]) {
            at if at.is_empty() => utc(&s["created_at"]),
            at => at,
        };
        out.newest = std::mem::take(&mut out.newest).max(at.clone());
        let check = g.check(&s);
        // Cancelled is no failure to act on; Actions says it in words only.
        let stopped = s["description"] == "Has been cancelled";
        if check.state != CheckState::Fail || stopped || check.name.is_empty() {
            continue;
        }
        let key = match s["id"].as_u64() {
            // A rerun has a new id: it failed again. Each commit counts its own from 1.
            Some(id) => format!("status:{sha}:{id}"),
            None => format!("status:{sha}:{}", check.name),
        };
        // A commit can be in several lists: its check counts once.
        if out.events.iter().any(|e| e.key == key) {
            continue;
        }
        out.events.push(RepoEvent {
            key,
            at,
            action: "failed".into(),
            check: check.name,
            check_link: check.url.unwrap_or_default(),
            commit: sha.into(),
            ..of.clone()
        });
    }
    Ok(())
}

/// The branches of a filter (comma separated, `*` allowed; empty: the default one).
fn branches(g: &Gitea, filter: &str) -> Result<Vec<String>, Fail> {
    let entries: Vec<&str> = filter
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect();
    if entries.is_empty() {
        let repo = g.server.get(&g.at(""))?;
        return Ok(vec![name(&repo["default_branch"])]);
    }
    let any = |e: &str| e.contains(['*', '?']);
    let mut all: Vec<(String, String)> = vec![];
    if entries.iter().any(|e| any(e)) {
        g.server.rows(&g.at("/branches?"), PAGES_MAX, |b| {
            all.push((utc(&b["commit"]["timestamp"]), name(&b["name"])));
            true
        })?;
        all.sort_by(|a, b| b.0.cmp(&a.0));
    }
    let mut out: Vec<String> = vec![];
    for e in entries {
        let found: Vec<String> = if any(e) {
            let fits = all.iter().filter(|(_, b)| glob_match(e, b));
            fits.take(BRANCHES_MAX).map(|(_, b)| b.clone()).collect()
        } else {
            vec![e.into()]
        };
        for b in found {
            if !out.contains(&b) {
                out.push(b);
            }
        }
    }
    Ok(out)
}

/// Failed checks of the open pull requests changed last, and of the newest commits on `filter`'s
/// branches. A check's end changes neither, so all of them are looked at every time.
pub(super) fn checks(g: &Gitea, filter: &str, since: &str) -> Result<Polled, Fail> {
    let mut out = Polled::default();
    let mut open = vec![];
    let path = g.at("/pulls?state=open&sort=recentupdate");
    g.server.rows(&path, PULLS_MAX.div_ceil(PER_PAGE), |pr| {
        open.extend(pull(g, pr));
        open.len() < PULLS_MAX
    })?;
    for pr in open {
        let (sha, of) = (
            pr.commit.clone(),
            RepoEvent {
                group: String::new(),
                order: 0,
                ..pr
            },
        );
        failed(g, &sha, &of, &mut out)?;
    }
    for branch in branches(g, filter)? {
        let path = format!(
            "/commits?sha={}&limit={COMMITS_MAX}&page=1&stat=false&verification=false&files=false",
            enc_value(&branch)
        );
        // No such branch (yet): nothing on it.
        let Some(commits) = g.server.find(&g.at(&path))? else {
            continue;
        };
        for c in list(&commits).iter().take(COMMITS_MAX) {
            let Some(sha) = checks::sha(&c["sha"]) else {
                continue;
            };
            let of = RepoEvent {
                title: title(&c["commit"]["message"]),
                branch: branch.clone(),
                author: name(&c["author"]["login"]),
                link: g.page(&format!("/commit/{sha}")),
                own_branch: true,
                ..RepoEvent::default()
            };
            failed(g, &sha, &of, &mut out)?;
        }
    }
    if out.newest.as_str() < since {
        out.newest = since.into();
    }
    // Several lists put together: newest first again.
    out.events.sort_by(|a, b| b.at.cmp(&a.at));
    Ok(out)
}

/// Whether this person can push to the repository. An error means the server didn't say, which
/// is not a yes.
pub(super) fn has_write(g: &Gitea, login: &str) -> Result<bool, String> {
    let plain = (1..=100).contains(&login.len())
        && !login.starts_with('.')
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !plain {
        return Ok(false);
    }
    if login == g.server.me {
        let repo = g.server.get(&g.at("")).map_err(|f| g.say(f))?;
        let may = &repo["permissions"];
        return Ok(may["push"] == true || may["admin"] == true);
    }
    match g
        .server
        .find(&g.at(&format!("/collaborators/{login}/permission")))
    {
        Ok(Some(v)) => Ok(matches!(
            v["permission"].as_str(),
            Some("owner" | "admin" | "write")
        )),
        // Nobody of that name any more.
        Ok(None) => Ok(false),
        Err(Fail::Permission) => Err(t!(
            "{name} tells only the repository’s admins who has write access. Connect it with an admin’s token, or let anyone’s events start the job.",
            name = g.server.name()
        )),
        Err(f) => Err(g.say(f)),
    }
}
