//! What decides the merge of a pull request on a Gitea server, and the changes made to it on the
//! user's click (#307): the same rules and questions as for GitHub (`beekumi_git::merge`), from
//! what a server lets everyone with access read. The rules themselves (`branch_protections`) are
//! for its admins, so a rule this can't see is said by the server when it refuses the merge.

use beekumi_git::{
    glob_match, CheckState, MergeAsk, MergeFacts, MergeMethod, PrStep, PrView, PrWork,
    NOT_MERGEABLE,
};
use beekumi_i18n::t;
use serde_json::{json, Value};

use super::pulls::{decision, is_draft, ready_title, Gitea};
use super::threads::{self, May};
use super::{enc, name};
use crate::http::Fail;

/// Pages of what happened on a pull request, read for a merge that waits.
const HISTORY_PAGES: usize = 6;

/// Gitea's word for a method: what a merge asks for, and a repository's default.
const METHODS: [(MergeMethod, &str, &str); 3] = [
    (MergeMethod::Merge, "merge", "allow_merge_commits"),
    (MergeMethod::Squash, "squash", "allow_squash_merge"),
    (MergeMethod::Rebase, "rebase", "allow_rebase"),
];

/// A repository's rules as far as they decide this.
#[derive(Default)]
struct Rules {
    can_merge: bool,
    approvals: u64,
    /// Checks the base requires; None: it requires none.
    checks: Option<Vec<String>>,
}

fn flag(v: &Value) -> bool {
    v.as_bool() == Some(true)
}

fn rules(repo: &Value, branch: Option<&Value>) -> Rules {
    let push = flag(&repo["permissions"]["push"]) || flag(&repo["permissions"]["admin"]);
    let Some(b) = branch else {
        return Rules {
            can_merge: push,
            ..Rules::default()
        };
    };
    Rules {
        can_merge: b["user_can_merge"].as_bool().unwrap_or(push),
        approvals: b["required_approvals"].as_u64().unwrap_or(0),
        checks: flag(&b["enable_status_check"])
            .then(|| super::list(&b["status_check_contexts"]).iter())
            .map(|all| all.filter_map(Value::as_str).map(String::from).collect()),
    }
}

/// The required checks that failed, and those that haven't passed yet: a server names them as
/// patterns, and with none named every check has to pass.
fn required(rules: &Rules, checks: &[(String, CheckState)]) -> (Vec<String>, Vec<String>) {
    let (mut failed, mut running) = (vec![], vec![]);
    let Some(patterns) = &rules.checks else {
        return (failed, running);
    };
    let needed = |c: &str| patterns.is_empty() || patterns.iter().any(|p| glob_match(p, c));
    for (check, state) in checks.iter().filter(|(c, _)| needed(c)) {
        match state {
            CheckState::Fail => failed.push(check.clone()),
            CheckState::Pending => running.push(check.clone()),
            _ => {}
        }
    }
    let missing = |p: &&String| !checks.iter().any(|(c, _)| glob_match(p, c));
    running.extend(
        patterns
            .iter()
            .filter(missing)
            .map(|p| crate::line(p, super::NAME_MAX)),
    );
    (failed, running)
}

/// Approvals that count: by people whose word does, and not taken back.
fn approvals(reviews: &[Value]) -> u64 {
    let counts =
        |r: &&Value| r["state"] == "APPROVED" && r["dismissed"] != true && r["official"] != false;
    reviews.iter().filter(counts).count() as u64
}

fn is_mine(g: &Gitea, pr: &Value) -> bool {
    !g.server.me.is_empty() && pr["user"]["login"] == g.server.me.as_str()
}

fn facts(
    g: &Gitea,
    pr: &Value,
    repo: &Value,
    rules: &Rules,
    reviews: &[Value],
    checks: &[(String, CheckState)],
    unread: bool,
) -> Result<MergeFacts, Fail> {
    let open = pr["state"] == "open";
    let draft = is_draft(pr);
    let (required_failed, mut required_running) = required(rules, checks);
    // A required one can be among those that weren't read.
    let rest = super::pulls::unread();
    if unread && rules.checks.is_some() && !required_running.contains(&rest) {
        required_running.push(rest);
    }
    let methods: Vec<MergeMethod> = METHODS
        .iter()
        .filter(|(.., key)| flag(&repo[key]))
        .map(|(m, ..)| *m)
        .collect();
    let default = METHODS
        .iter()
        .find(|(_, word, _)| repo["default_merge_style"] == *word)
        .map(|(m, ..)| *m);
    let missing = approvals(reviews) < rules.approvals;
    let review = match decision(reviews) {
        _ if !missing => "",
        Some("changes-requested") => "CHANGES_REQUESTED",
        _ => "REVIEW_REQUIRED",
    };
    let checking = open && !draft && pr["mergeable"] != true;
    let status = if checking {
        NOT_MERGEABLE
    } else if missing || !required_failed.is_empty() || !required_running.is_empty() {
        "BLOCKED"
    } else if checks
        .iter()
        .any(|(_, s)| matches!(s, CheckState::Fail | CheckState::Pending))
    {
        "UNSTABLE"
    } else {
        "CLEAN"
    };
    let push = flag(&repo["permissions"]["push"]) || flag(&repo["permissions"]["admin"]);
    let mine = is_mine(g, pr);
    Ok(MergeFacts {
        repo: g.repo.clone(),
        number: pr["number"].as_u64().ok_or(Fail::NotIt)?,
        head: name(&pr["head"]["label"]),
        base: name(&pr["base"]["ref"]),
        head_commit: super::checks::sha(&pr["head"]["sha"]).ok_or(Fail::NotIt)?,
        open,
        draft,
        conflicts: false,
        checking,
        status: status.into(),
        review: review.into(),
        required_failed,
        required_running,
        default_method: default
            .filter(|m| methods.contains(m))
            .or(methods.first().copied()),
        methods,
        can_write: rules.can_merge,
        queue: false,
        auto: None,
        can_auto: rules.can_merge,
        can_stop_auto: rules.can_merge,
        // Only a mark this knows can be taken off the title.
        can_ready: (push || mine) && ready_title(pr["title"].as_str().unwrap_or("")).is_some(),
        can_close: push || mine,
        can_reopen: (push || mine) && pr["merged"] != true,
    })
}

/// Whether a merge waits for its checks: the last word on it in the pull request's history.
fn waits(g: &Gitea, number: u64) -> Result<bool, Fail> {
    let mut on = false;
    g.server.history(
        &g.at(&format!("/issues/{number}/timeline?")),
        HISTORY_PAGES,
        |e| match e["type"].as_str() {
            Some("pull_scheduled_merge") => on = true,
            Some("pull_cancel_scheduled_merge") => on = false,
            _ => {}
        },
    )?;
    Ok(on)
}

pub(super) fn read(g: &Gitea, view: &PrView) -> Result<PrWork, Fail> {
    let number = view.number;
    let pr = g.server.get(&g.at(&format!("/pulls/{number}")))?;
    let repo = g.server.get(&g.at(""))?;
    let base = pr["base"]["ref"].as_str().unwrap_or("");
    // Gone when it was deleted: the repository's permissions are left.
    let branch = g.server.find(&g.at(&format!("/branches/{}", enc(base))))?;
    let reviews = g.reviews(number)?;
    let sha = super::checks::sha(&pr["head"]["sha"]).ok_or(Fail::NotIt)?;
    let (checks, unread) = g.checks(&sha)?;
    let checks: Vec<(String, CheckState)> = checks.into_iter().map(|c| (c.name, c.state)).collect();
    let rules = rules(&repo, branch.as_ref());
    let mut facts = facts(g, &pr, &repo, &rules, &reviews, &checks, unread)?;
    if facts.open && waits(g, number)? {
        facts.auto = Some(MergeMethod::Chosen);
    }
    let push = flag(&repo["permissions"]["push"]) || flag(&repo["permissions"]["admin"]);
    let may = May::of(g.server.version()?, &pr, push, is_mine(g, &pr));
    let (threads, more_threads) = threads::read(g, view, &reviews, &may)?;
    Ok(PrWork {
        facts,
        threads,
        more_threads,
    })
}

fn merge(g: &Gitea, number: u64, a: &MergeAsk, later: bool) -> Result<(), String> {
    a.check_commit()?;
    let at = g.at(&format!("/pulls/{number}"));
    let pr = g.server.get(&at).map_err(|f| g.say(f))?;
    a.check_base(&name(&pr["base"]["ref"]))?;
    let how = METHODS.iter().find(|(m, ..)| *m == a.method);
    let (_, word, _) = how.ok_or(t!("The repository allows no way to merge."))?;
    let body = json!({
        "Do": word,
        // A newer push is refused.
        "head_commit_id": a.head_commit,
        "merge_when_checks_succeed": later,
    });
    g.server
        .post(&format!("{at}/merge"), &body)
        .map(|_| ())
        .map_err(|f| g.say(f))
}

pub(super) fn step(g: &Gitea, repo: &str, number: u64, step: &PrStep) -> Result<(), String> {
    if number == 0 || !repo.eq_ignore_ascii_case(&g.repo) {
        return Err(t!("Not a pull request number.").into());
    }
    let at = g.at(&format!("/pulls/{number}"));
    let change = |body: Value| g.server.change("PATCH", &at, Some(&body));
    let done =
        match step {
            PrStep::Merge(a) => return merge(g, number, a, false),
            PrStep::MergeLater(a) => return merge(g, number, a, true),
            PrStep::Close => change(json!({ "state": "closed" })),
            PrStep::Reopen => change(json!({ "state": "open" })),
            PrStep::StopMergeLater => g.server.change("DELETE", &format!("{at}/merge"), None),
            // The title as it is now, not as it was shown.
            PrStep::Ready => g.server.get(&at).and_then(|pr| {
                match ready_title(pr["title"].as_str().unwrap_or("")) {
                    Some(title) => change(json!({ "title": title })),
                    None => Ok(()),
                }
            }),
        };
    done.map_err(|f| g.say(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    use CheckState::{Fail, Pass, Pending};

    fn checks(all: &[(&str, CheckState)]) -> Vec<(String, CheckState)> {
        all.iter().map(|(c, s)| (c.to_string(), *s)).collect()
    }

    fn needs(patterns: &[&str]) -> Rules {
        Rules {
            checks: Some(patterns.iter().map(|p| p.to_string()).collect()),
            ..Rules::default()
        }
    }

    #[test]
    fn required_checks_are_patterns_and_none_named_means_all() {
        let ran = checks(&[
            ("ci.yml / test (push)", Fail),
            ("lint", Pending),
            ("docs", Pass),
        ]);
        assert_eq!(required(&Rules::default(), &ran), (vec![], vec![]));
        assert_eq!(
            required(&needs(&["ci.yml / *", "docs"]), &ran),
            (vec!["ci.yml / test (push)".to_string()], vec![])
        );
        assert_eq!(
            required(&needs(&["build*", "docs"]), &ran),
            (vec![], vec!["build*".to_string()]),
            "one that never ran is waited for"
        );
        let (failed, running) = required(&needs(&[]), &ran);
        assert_eq!((failed.len(), running.len()), (1, 1));
    }

    #[test]
    fn an_approval_counts_until_it_is_taken_back() {
        let r = |state: &str, official: bool, dismissed: bool| json!({"state": state, "official": official, "dismissed": dismissed});
        let all = [
            r("APPROVED", true, false),
            r("APPROVED", false, false),
            r("APPROVED", true, true),
            r("COMMENT", true, false),
        ];
        assert_eq!(approvals(&all), 1);
    }

    #[test]
    fn a_base_nobody_protects_goes_by_the_repositorys_permission() {
        let repo = |push: bool| json!({"permissions": {"push": push}});
        assert!(rules(&repo(true), None).can_merge && !rules(&repo(false), None).can_merge);
        let b = json!({"user_can_merge": false, "required_approvals": 2, "enable_status_check": false, "status_check_contexts": ["x"]});
        let r = rules(&repo(true), Some(&b));
        assert!(!r.can_merge && r.approvals == 2 && r.checks.is_none());
    }
}
