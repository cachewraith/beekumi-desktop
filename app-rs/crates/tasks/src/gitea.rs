//! Gitea servers (#307): what GitHub's features do through `gh`, done with a server's own HTTP
//! API and an access token the user made there. One [`Server`] is one connection. Every address
//! asked is made here from the connection's own base, never taken from an answer, and a redirect
//! is an error, so the token can't leave its server. What a server says is other people's text:
//! cut, cleaned, and without the token should it be echoed.
//!
//! `remote.rs` says which connected server a folder's remote is on, `pulls.rs` is the `Forge`
//! the screens ask (with `pr_work.rs`, `checks.rs`, `threads.rs` and `events.rs`), `issues.rs`
//! the `Tracker`. Servers differ in what they can do: [`Version`] says it, and what one can't do
//! isn't offered.

use std::sync::OnceLock;

use beekumi_core::task_link::TaskSource;
use beekumi_i18n::t;
use beekumi_secrets::Secret;
use serde_json::Value;

use crate::http::{common, Fail, Http, Request, Response, JSON_MAX, LOG_MAX};
use crate::line;

mod checks;
mod events;
pub(crate) mod issues;
mod pr_work;
mod pulls;
pub(crate) mod remote;
mod threads;

pub use issues::issues_of;
pub use remote::{forge_of, job_forge, new_place, Place};

/// Rows asked of a list at once: a server gives 50 at most unless its admin changed that.
const PER_PAGE: usize = 50;
const NAME_MAX: usize = crate::NAME_MAX;

/// A Gitea version as far as it matters: major and minor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32);

impl Version {
    /// `28.5.0`, `1.22.0-rc1`; Forgejo's `13.0.0+gitea-1.22.0` counts as the Gitea it says.
    fn parse(s: &str) -> Option<Version> {
        let s = s.rsplit_once("+gitea-").map_or(s, |(_, gitea)| gitea);
        let mut parts = s.trim().trim_start_matches('v').split('.');
        let mut number = || {
            let part = parts.next()?;
            let end = part.find(|c: char| !c.is_ascii_digit());
            part[..end.unwrap_or(part.len())].parse().ok()
        };
        Some(Version(number()?, number().unwrap_or(0)))
    }
}

/// One connected server, asked with its token.
pub(crate) struct Server {
    /// `https://git.example.com/gitea`, without a last `/`.
    pub base: String,
    /// The login the token belongs to; '' before it is known.
    pub me: String,
    token: Secret,
    http: Http,
    version: OnceLock<Version>,
}

/// An answer's JSON, and how many rows the whole list has.
struct Page {
    rows: Value,
    total: Option<usize>,
}

impl Server {
    pub fn new(base: &str, me: &str, token: Secret, http: Http) -> Server {
        Server {
            base: base.into(),
            me: me.into(),
            token,
            http,
            version: OnceLock::new(),
        }
    }

    /// The address as the screens show it: without `https://`.
    pub fn name(&self) -> String {
        shown(&self.base)
    }

    /// `f` as a line for the user.
    pub fn say(&self, f: Fail) -> String {
        f.say_as(TaskSource::Gitea, &self.name())
    }

    /// Asks `path` (under `/api/v1`, each part encoded by the caller).
    fn send(
        &self,
        verb: Option<&'static str>,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Response, Fail> {
        self.send_max(verb, path, body, JSON_MAX)
    }

    fn send_max(
        &self,
        verb: Option<&'static str>,
        path: &str,
        body: Option<&Value>,
        max: u64,
    ) -> Result<Response, Fail> {
        let r = (self.http)(&Request {
            url: &format!("{}/api/v1{path}", self.base),
            auth: &format!("token {}", self.token.expose()),
            body: body.map(Value::to_string),
            verb,
            max,
        })
        .map_err(Fail::Network)?;
        match self.refused(&r) {
            Some(f) => Err(f),
            None => Ok(r),
        }
    }

    fn json(&self, r: &Response) -> Result<Value, Fail> {
        if r.body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&r.body).map_err(|_| Fail::NotIt)
    }

    pub(crate) fn get(&self, path: &str) -> Result<Value, Fail> {
        self.json(&self.send(None, path, None)?)
    }

    /// The same, None where there is nothing (404).
    fn find(&self, path: &str) -> Result<Option<Value>, Fail> {
        match self.get(path) {
            Ok(v) => Ok(Some(v)),
            Err(Fail::NotFound) => Ok(None),
            Err(f) => Err(f),
        }
    }

    fn page(&self, path: &str, page: usize) -> Result<Page, Fail> {
        let r = self.send(None, &format!("{path}&limit={PER_PAGE}&page={page}"), None)?;
        Ok(Page {
            rows: self.json(&r)?,
            total: r.total,
        })
    }

    /// Reads a list page by page (`path` with a `?` already), at most `pages` of them, until it
    /// ends or `more` has enough. True: there was more. A server may give fewer rows at once than
    /// asked, so only an empty page or the whole count ends it.
    fn rows(
        &self,
        path: &str,
        pages: usize,
        more: impl FnMut(&Value) -> bool,
    ) -> Result<bool, Fail> {
        self.walk(path, pages, |v| v, more)
    }

    /// The same for a list that is the `key` of an object. The object's own count can be of the
    /// page alone, so only the header's is believed.
    fn rows_in(
        &self,
        path: &str,
        key: &str,
        pages: usize,
        more: impl FnMut(&Value) -> bool,
    ) -> Result<bool, Fail> {
        self.walk(path, pages, |v| &v[key], more)
    }

    fn walk(
        &self,
        path: &str,
        pages: usize,
        of: impl Fn(&Value) -> &Value,
        mut more: impl FnMut(&Value) -> bool,
    ) -> Result<bool, Fail> {
        let mut read = 0;
        for page in 1..=pages {
            let p = self.page(path, page)?;
            let rows = match of(&p.rows) {
                Value::Array(rows) => rows.as_slice(),
                Value::Null => &[],
                _ => return Err(Fail::NotIt),
            };
            read += rows.len();
            if rows.is_empty() || !rows.iter().all(&mut more) || p.total.is_some_and(|t| read >= t)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, Fail> {
        self.json(&self.send(None, path, Some(body))?)
    }

    /// Another verb: a change, or taking one back.
    fn change(&self, verb: &'static str, path: &str, body: Option<&Value>) -> Result<(), Fail> {
        self.send(Some(verb), path, body).map(|_| ())
    }

    /// An answer that is no JSON: a log.
    fn text(&self, path: &str) -> Result<String, Fail> {
        Ok(self.send_max(None, path, None, LOG_MAX)?.body)
    }

    /// The server's time now: its events are compared with it, never with this computer's.
    fn clock(&self) -> Result<String, Fail> {
        let date = self.send(None, "/version", None)?.date;
        let date = date.and_then(|d| chrono::DateTime::parse_from_rfc2822(&d).ok());
        Ok(utc(&date.ok_or(Fail::NotIt)?.to_rfc3339().into()))
    }

    /// Reads what happened on an issue (`path` with a `?`), the oldest first. Its pages can be
    /// short, and the count it gives is the page's own, so only an empty one is the end.
    fn history(&self, path: &str, pages: usize, mut each: impl FnMut(&Value)) -> Result<(), Fail> {
        for page in 1..=pages {
            let p = self.page(path, page)?;
            let rows = list(&p.rows);
            rows.iter().for_each(&mut each);
            if rows.is_empty() {
                break;
            }
        }
        Ok(())
    }

    /// Who the token belongs to.
    pub fn login(&self) -> Result<String, Fail> {
        let v = self.get("/user")?;
        let who = v["login"].as_str().ok_or(Fail::NotIt)?;
        Ok(line(who, NAME_MAX))
    }

    pub fn version(&self) -> Result<Version, Fail> {
        if let Some(v) = self.version.get() {
            return Ok(*v);
        }
        let v = self.get("/version")?;
        let v = v["version"]
            .as_str()
            .and_then(Version::parse)
            .ok_or(Fail::NotIt)?;
        Ok(*self.version.get_or_init(|| v))
    }

    /// Whether the token may read what the features need, and one repository's SSH address when
    /// the server names one: people clone from there, and it needn't be like the web address.
    pub fn look_around(&self) -> Result<Option<String>, Fail> {
        let found = self.get("/repos/search?limit=1")?;
        self.get("/repos/issues/search?limit=1")?;
        Ok(found["data"][0]["ssh_url"]
            .as_str()
            .and_then(remote::ssh_at))
    }

    /// Why this answer is no success, said without the token.
    fn refused(&self, r: &Response) -> Option<Fail> {
        if let 300..=399 = r.status {
            let to = r.location.as_deref().unwrap_or("");
            // The same server under another path: the repository was renamed or moved.
            if to.starts_with("/api/v1/repos/")
                || to.starts_with(&format!("{}/api/v1/repos/", self.base))
            {
                return Some(Fail::Said(
                    t!("the repository has another name or owner now. Set the remote to its new address.").into(),
                ));
            }
        }
        let said = || {
            let v: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
            let said = v["message"].as_str().unwrap_or("");
            line(&said.replace(self.token.expose(), "\u{2026}"), 300)
        };
        match r.status {
            403 => {
                if let Some(scope) = missing_scope(&said()) {
                    return Some(Fail::Scope(scope));
                }
            }
            400 | 405 | 409 | 412 | 422 | 423 => {
                let said = said();
                return Some(if said.is_empty() {
                    Fail::Server(r.status)
                } else {
                    Fail::Said(said)
                });
            }
            404 => return Some(Fail::NotFound),
            _ => {}
        }
        common(r).or_else(|| (!(200..300).contains(&r.status)).then_some(Fail::NotIt))
    }
}

/// `https://git.example.com/x` without its scheme.
pub(crate) fn shown(base: &str) -> String {
    let at = base.split_once("://").map_or(base, |(_, at)| at);
    at.to_string()
}

/// The permission a token lacks, as Gitea's own form for a new token names it. Its 403 says
/// "token does not have at least one of required scope(s), required=[write:issue], …".
fn missing_scope(said: &str) -> Option<String> {
    let (_, rest) = said.split_once("required scope")?;
    let (_, rest) = rest.split_once('[')?;
    let (scopes, _) = rest.split_once(']')?;
    let (level, what) = scopes.split([',', ' ']).next()?.split_once(':')?;
    let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic());
    (plain(level) && plain(what)).then(|| {
        let level = if level == "read" {
            "Read"
        } else {
            "Read and Write"
        };
        format!("{what}: {level}")
    })
}

/// One part of a path. `/` goes in as it is: a branch may have one, and proxies differ about %2F.
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The same for a value after `=`.
fn enc_value(s: &str) -> String {
    enc(s).replace('/', "%2F")
}

/// A time as the server says it (in its own zone) as `2026-12-28T03:14:51Z`, so that two can be
/// compared as text; '' for anything else, and for Gitea's "never" (the year 1 or 1970).
fn utc(v: &Value) -> String {
    v.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .filter(|t| t.timestamp() > 0)
        .map(|t| {
            t.with_timezone(&chrono::Utc)
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        })
        .unwrap_or_default()
}

fn name(v: &Value) -> String {
    line(v.as_str().unwrap_or(""), NAME_MAX)
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// `owner/name` in the characters Gitea allows: it goes into a path as it is.
fn is_repo(s: &str) -> bool {
    beekumi_core::event_job::is_repo(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_compare_across_both_schemes_and_forgejo() {
        let v = |s| Version::parse(s).unwrap();
        assert_eq!(v("1.22.6"), Version(1, 22));
        assert_eq!(v("1.27.0-rc0"), Version(1, 27));
        assert_eq!(v("1.24.0+dev-321-gabc"), Version(1, 24));
        assert_eq!(v("13.0.1+gitea-1.22.0"), Version(1, 22));
        assert!(v("28.5.0") > v("1.27.3") && v("1.9.1") < v("1.20.0"));
        assert_eq!(Version::parse("main"), None);
    }

    #[test]
    fn a_missing_scope_is_named_as_the_token_form_names_it() {
        let new = "token does not have at least one of required scope(s), required=[write:repository], token scope=read:user";
        assert_eq!(
            missing_scope(new).as_deref(),
            Some("repository: Read and Write")
        );
        let old = "token does not have at least one of required scope(s): [read:issue]";
        assert_eq!(missing_scope(old).as_deref(), Some("issue: Read"));
        assert_eq!(missing_scope("user should be an owner"), None);
    }

    #[test]
    fn times_of_every_zone_compare_as_text() {
        assert_eq!(
            utc(&json!("2026-12-28T10:14:51+07:00")),
            "2026-12-28T03:14:51Z"
        );
        for none in [
            json!(null),
            json!("0001-01-01T00:00:00Z"),
            json!("1970-01-01T00:00:00Z"),
        ] {
            assert_eq!(utc(&none), "");
        }
    }

    #[test]
    fn what_goes_into_an_address_is_encoded() {
        assert_eq!(enc("feat/a b?x=1#y&z"), "feat/a%20b%3Fx%3D1%23y%26z");
        assert_eq!(enc_value("a/b&c"), "a%2Fb%26c");
    }
}
