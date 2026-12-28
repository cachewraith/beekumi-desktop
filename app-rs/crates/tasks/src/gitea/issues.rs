//! The issues of one repository on a connected Gitea server in the common list (#307): read,
//! closed and reopened as GitHub's are, and found by the server's own search.

use beekumi_core::task_link::{TaskLink, TaskScope, TaskSource};
use beekumi_git::GitRunner;
use serde_json::{json, Value};

use super::remote::{away, here, say, Here, Place};
use super::{enc_value, is_repo, list, name, Server};
use crate::connect::{Connection, Integrations};
use crate::github::{moves_from, note, number, status};
use crate::http::Fail;
use crate::{
    text, title, when, Comment, Filter, Move, Query, Row, Service, Stage, Task, Tracker, BODY_MAX,
    COMMENTS_MAX, ROWS,
};

pub(crate) struct Issues {
    server: Server,
    /// `owner/name`.
    repo: String,
}

impl Issues {
    pub fn new(server: Server, repo: String) -> Issues {
        Issues { server, repo }
    }

    fn at(&self, key: &str) -> Result<String, Fail> {
        Ok(format!("/repos/{}/issues/{}", self.repo, number(key)?))
    }

    fn row(&self, i: &Value) -> Option<Row> {
        let n = i["number"].as_u64()?;
        let who = name(&i["user"]["login"]);
        let s = |v: &Value| v.as_str().unwrap_or("").to_string();
        Some(Row {
            source: TaskSource::Gitea,
            key: format!("#{n}"),
            title: title(&s(&i["title"])),
            status: status(i["state"] == "closed"),
            own: !who.is_empty() && who == self.server.me,
            who,
            labels: list(&i["labels"])
                .iter()
                .map(|l| name(&l["name"]))
                .collect(),
            comments: i["comments"].as_u64().map(|c| c as usize),
            updated: when(&s(&i["updated_at"])),
            // As the user connected the server, not as it calls itself.
            url: format!("{}/{}/issues/{n}", self.server.base, self.repo),
            asked: None,
        })
    }
}

impl Tracker for Issues {
    fn list(&self, q: &Query) -> Result<Vec<Row>, Fail> {
        // As on GitHub: open or closed, nothing between.
        if q.filter == Filter::Doing {
            return Ok(vec![]);
        }
        let state = if q.filter == Filter::Done {
            "closed"
        } else {
            "open"
        };
        let mut path = format!(
            "/repos/{}/issues?type=issues&state={state}&limit={ROWS}&page=1",
            self.repo
        );
        if q.mine {
            path.push_str(&format!("&assigned_by={}", enc_value(&self.server.me)));
        }
        if !q.text.trim().is_empty() {
            path.push_str(&format!("&q={}", enc_value(q.text.trim())));
        }
        let rows = self.server.get(&path)?;
        // A server without `type` gives pull requests too.
        let issues = list(&rows)
            .iter()
            .filter(|i| !i["pull_request"].is_object());
        Ok(issues.filter_map(|i| self.row(i)).collect())
    }

    fn task(&self, key: &str) -> Result<Task, Fail> {
        let at = self.at(key)?;
        let i = self.server.get(&at)?;
        let row = self.row(&i).ok_or(Fail::NotIt)?;
        // The server gives all of them at once, the oldest first; the newest are kept.
        let said = self.server.get(&format!("{at}/comments"))?;
        let said = list(&said);
        let words = |v: &Value| text(v.as_str().unwrap_or(""), BODY_MAX);
        Ok(Task {
            body: words(&i["body"]),
            author: row.who.clone(),
            comments: said[said.len().saturating_sub(COMMENTS_MAX)..]
                .iter()
                .map(|c| Comment {
                    author: name(&c["user"]["login"]),
                    body: words(&c["body"]),
                    at: c["created_at"].as_str().and_then(when),
                })
                .collect(),
            row,
        })
    }

    fn moves(&self, key: &str) -> Result<Vec<Move>, Fail> {
        let i = self.server.get(&self.at(key)?)?;
        Ok(moves_from(i["state"] == "closed"))
    }

    fn set_status(&self, key: &str, to: &Move) -> Result<(), Fail> {
        let state = if to.stage == Stage::Done {
            "closed"
        } else {
            "open"
        };
        let body = json!({ "state": state });
        self.server.change("PATCH", &self.at(key)?, Some(&body))
    }
}

impl Service for Issues {
    fn me(&self) -> Result<String, Fail> {
        self.server.login()
    }

    /// The repository is the folder's.
    fn scopes(&self) -> Result<Vec<TaskScope>, Fail> {
        Ok(vec![])
    }
}

/// Which of `servers` has the issue at `url`, and in which repository.
fn owner_of<'a>(servers: &'a [Connection], url: &str) -> Option<(&'a Connection, String)> {
    let on = |c: &'a Connection| {
        let (repo, n) = url
            .strip_prefix(c.base.as_str())?
            .strip_prefix('/')?
            .split_once("/issues/")?;
        (is_repo(repo) && number(n).is_ok()).then(|| (c, repo.to_string()))
    };
    servers.iter().find_map(on)
}

/// The issues of a chat's linked issue's own repository; None when its server isn't connected.
pub(crate) fn linked(i: &Integrations, link: &TaskLink) -> Option<Result<Issues, Fail>> {
    let servers = i.giteas();
    let (c, repo) = owner_of(&servers, &link.url)?;
    Some(i.server(c).map(|s| Issues::new(s, repo)))
}

/// The issues of the repository in `cwd`: `gh` unless its remote is on another server. What goes
/// wrong is said as the place's, whose name comes with it.
pub fn issues_of<'a>(
    i: &Integrations,
    git: &dyn GitRunner,
    gh: impl Tracker + 'a,
    cwd: &std::path::Path,
) -> Result<(Place, Box<dyn Tracker + 'a>), String> {
    match here(i, git, cwd).map_err(|a| away(*a))? {
        Here::Github => Ok((Place::github(), Box::new(gh))),
        Here::Gitea(c, repo) => {
            let place = Place::gitea(&c);
            match i.server(&c) {
                Ok(s) => Ok((place, Box::new(Issues::new(s, repo)))),
                Err(f) => Err(say(&c, f)),
            }
        }
        Here::Other(_) => Err(note(beekumi_git::GhState::OtherHost)
            .unwrap_or_default()
            .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linked_issue_is_on_the_server_its_address_begins_with() {
        let at = |base: &str| Connection {
            base: base.into(),
            ..crate::connect::gitea_for_tests()
        };
        let all = [at("https://acme.test"), at("https://acme.test/git")];
        let of = |url: &str| owner_of(&all, url).map(|(c, r)| (c.base.clone(), r));
        assert_eq!(
            of("https://acme.test/ann/app/issues/7"),
            Some(("https://acme.test".into(), "ann/app".into()))
        );
        assert_eq!(
            of("https://acme.test/git/ann/app/issues/7"),
            Some(("https://acme.test/git".into(), "ann/app".into()))
        );
        for no in [
            "https://acme.test.evil.example/ann/app/issues/7",
            "https://acme.test/ann/app/pulls/7",
            "https://acme.test/ann/../issues/7",
            "https://other.test/ann/app/issues/7",
        ] {
            assert_eq!(of(no), None, "{no}");
        }
    }
}
