//! The connected trackers: what Settings → Integrations connects, tests and disconnects.
//! `<userData>/integrations.json` has which ones, their address and whose account it is; the
//! token is only in crates/secrets. That file is not config.json, so a settings export has
//! neither the tokens nor the addresses. One of each kind, but any number of Gitea servers
//! (#307): a token of theirs is kept under a name made from its server's address, so an address
//! changed in the file finds no token.

use beekumi_i18n::t;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use beekumi_core::store::write_file_atomic;
use beekumi_core::task_link::{TaskLink, TaskSource};
use beekumi_secrets::{Place, Secret, Store};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use url::{Host, Url};

use crate::gitea::Server;
use crate::http::{Fail, Http};
use crate::{line, Jira, Linear, Service, NAME_MAX};

/// One connection of each kind, several of Gitea's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    pub source: TaskSource,
    /// Where its issues are, without a last `/`: Jira's address, or Linear's workspace.
    pub base: String,
    /// Jira Cloud's account; '' for the others.
    pub email: String,
    /// The name the tracker gave for the token.
    pub who: String,
    pub place: Place,
    /// `host:port` of the SSH addresses a Gitea server's repositories are cloned from, as far as
    /// it is known.
    pub ssh: Vec<String>,
}

impl Connection {
    /// The name its token is kept under.
    fn secret(&self) -> String {
        secret_of(self.source, &self.base)
    }
}

fn secret_of(source: TaskSource, base: &str) -> String {
    if source != TaskSource::Gitea {
        return source.as_str().into();
    }
    let hash = Sha256::digest(base.as_bytes());
    let hex: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{hex}", source.as_str())
}

pub type Connections = Vec<Connection>;

/// A loopback address: this computer itself.
fn loopback(u: &Url) -> bool {
    match u.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(d)) => d.trim_end_matches('.') == "localhost",
        None => false,
    }
}

pub(crate) fn on_this_computer(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| loopback(&u))
}

/// The address typed for a Jira as the base every request starts with. https only, but for a
/// Jira on this computer; nothing hidden in it (a name, a password, a query). On Cloud: the
/// site on atlassian.net, also from its first word or any page's address.
pub fn jira_base(source: TaskSource, typed: &str) -> Result<String, String> {
    let cloud = source == TaskSource::JiraCloud;
    let example = if cloud {
        "https://your-site.atlassian.net"
    } else {
        "https://jira.example.com"
    };
    let bad = || {
        t!(
            "Type your Jira’s address, like {example}.",
            example = example
        )
    };
    let t = typed.trim();
    if t.is_empty() || t.len() > 1000 || t.contains(|c: char| c.is_whitespace() || c == '\\') {
        return Err(bad());
    }
    let word = t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let full = if t.contains("://") {
        t.to_string()
    } else if cloud && word {
        format!("https://{t}.atlassian.net")
    } else {
        format!("https://{t}")
    };
    let u = safe_address(&full, bad)?;
    let host = u.host_str().ok_or_else(bad)?;
    if cloud {
        // The token is for Atlassian: a mistyped address must not get it.
        return if u.scheme() == "https" && u.port().is_none() && host.ends_with(".atlassian.net") {
            Ok(format!("https://{host}"))
        } else {
            Err(t!("A Jira Cloud address ends in .atlassian.net, like {example}. For your company’s own Jira, use Jira (self-hosted).", example = example))
        };
    }
    if host.ends_with(".atlassian.net") {
        return Err(t!("That is a Jira Cloud address: connect it under Jira Cloud.").into());
    }
    if u.query().is_some() || u.fragment().is_some() {
        return Err(bad());
    }
    Ok(base_from(&u))
}

/// An address a token may be sent to: https but for this computer, and nothing hidden in it.
fn safe_address(full: &str, bad: impl Fn() -> String) -> Result<Url, String> {
    let u = Url::parse(full).map_err(|_| bad())?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err(t!("Leave the name and password out of the address.").into());
    }
    if u.scheme() != "https" && !(u.scheme() == "http" && loopback(&u)) {
        return Err(t!(
            "The address must start with https://, so the token is never sent in the clear."
        )
        .into());
    }
    Ok(u)
}

/// `https://host:port/path` without a last `/`.
fn base_from(u: &Url) -> String {
    let port = u.port().map_or_else(String::new, |p| format!(":{p}"));
    format!(
        "{}://{}{port}{}",
        u.scheme(),
        u.host_str().unwrap_or(""),
        u.path().trim_end_matches('/')
    )
}

/// The address of a server of the user's own, as typed.
fn own_base(typed: &str, bad: impl Fn() -> String) -> Result<String, String> {
    let t = typed.trim();
    if t.is_empty() || t.len() > 1000 || t.contains(|c: char| c.is_whitespace() || c == '\\') {
        return Err(bad());
    }
    let full = if t.contains("://") {
        t.to_string()
    } else {
        format!("https://{t}")
    };
    let u = safe_address(&full, &bad)?;
    if u.host_str().is_none() || u.query().is_some() || u.fragment().is_some() {
        return Err(bad());
    }
    Ok(base_from(&u))
}

/// SSH addresses kept of one server.
const SSH_MAX: usize = 4;

/// The same connection: a kind is connected once, a Gitea once by address.
fn same_place(a: &Connection, b: &Connection) -> bool {
    a.source == b.source && (a.source != TaskSource::Gitea || a.base == b.base)
}

/// The address typed for a Gitea server as the base every request starts with, as
/// [`jira_base`] does it for a Jira of one's own: a port and a path stay.
fn gitea_base(typed: &str) -> Result<String, String> {
    own_base(typed, || {
        t!(
            "Type your server’s address, like {example}.",
            example = "https://git.example.com"
        )
    })
}

fn parse(v: &Value) -> Option<Connection> {
    let s = |k: &str| line(v[k].as_str().unwrap_or(""), 1000);
    let source = TaskSource::parse(v["source"].as_str()?)?;
    let base = match source {
        TaskSource::Github => return None,
        TaskSource::Linear => crate::linear::workspace_base(&s("base"))?,
        // Checked again: the file could have been edited, and the token goes there.
        TaskSource::Gitea => gitea_base(&s("base")).ok()?,
        _ => jira_base(source, &s("base")).ok()?,
    };
    Some(Connection {
        source,
        base,
        email: s("email"),
        who: s("who"),
        place: match v["place"].as_str() {
            Some("file") => Place::File,
            _ => Place::Keyring,
        },
        ssh: (v["ssh"].as_array().into_iter().flatten())
            .filter_map(|s| Some(line(s.as_str()?, 300)))
            .take(SSH_MAX)
            .collect(),
    })
}

/// The connections, their tokens and the network, together.
pub struct Integrations {
    file: PathBuf,
    store: Store,
    http: Http,
}

/// Two connects at once must not lose one of them.
static SAVING: Mutex<()> = Mutex::new(());

impl Integrations {
    /// This user's, over the real keyring and network.
    pub fn open() -> Integrations {
        Integrations::with(
            &beekumi_core::paths::current_user_data_dir(),
            Store::open(),
            Arc::new(crate::http::ureq_http),
        )
    }

    pub fn with(user_data: &Path, store: Store, http: Http) -> Integrations {
        Integrations {
            file: user_data.join("integrations.json"),
            store,
            http,
        }
    }

    pub fn connections(&self) -> Connections {
        let text = std::fs::read_to_string(&self.file).unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let mut out: Connections = vec![];
        for c in v["connections"].as_array().into_iter().flatten() {
            if let Some(c) = parse(c).filter(|c| out.iter().all(|o| !same_place(o, c))) {
                out.push(c);
            }
        }
        out
    }

    fn save(&self, change: impl FnOnce(&mut Connections)) -> Result<(), String> {
        let _one = SAVING.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.connections();
        change(&mut all);
        let list: Vec<Value> = all
            .iter()
            .map(|c| {
                let mut v = json!({
                    "source": c.source.as_str(),
                    "base": c.base,
                    "email": c.email,
                    "who": c.who,
                    "place": match c.place { Place::Keyring => "keyring", Place::File => "file" },
                });
                if !c.ssh.is_empty() {
                    v["ssh"] = json!(c.ssh);
                }
                v
            })
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "connections": list }))
            .map_err(|e| e.to_string())?;
        self.file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| write_file_atomic(&self.file, &format!("{text}\n")))
            .map_err(|e| t!("Could not save the connection ({e}).", e = e))
    }

    fn client(
        &self,
        source: TaskSource,
        base: &str,
        email: &str,
        token: Secret,
    ) -> Box<dyn Service> {
        let http = self.http.clone();
        match source {
            TaskSource::JiraCloud => Box::new(Jira::cloud(base, email, &token, http)),
            TaskSource::JiraServer => Box::new(Jira::server(base, &token, http)),
            _ => Box::new(Linear::new(token, http)),
        }
    }

    /// Tries the token first; only one that works is kept. Replaces an earlier connection.
    pub fn connect(
        &self,
        source: TaskSource,
        address: &str,
        email: &str,
        token: &str,
    ) -> Result<Connection, String> {
        let base = match source {
            TaskSource::Github => return Err(t!("GitHub is read through gh.").into()),
            TaskSource::Linear => String::new(),
            TaskSource::Gitea => return self.connect_gitea(address, token),
            _ => jira_base(source, address)?,
        };
        let email = email.trim();
        if source == TaskSource::JiraCloud {
            // It stands before a `:` in the header, and nothing else may.
            let ok = email.contains('@')
                && email.len() <= 254
                && email.bytes().all(|b| b.is_ascii_graphic() && b != b':');
            if !ok {
                return Err(t!("Type the email address of your Atlassian account.").into());
            }
        }
        let token = Secret::parse(token)?;
        let client = self.client(source, &base, email, token.clone());
        let (who, site) = client
            .me()
            .and_then(|who| Ok((who, client.site()?)))
            .map_err(|f| match f {
                // Nothing is connected yet: "connect again" would be odd.
                Fail::Token if source == TaskSource::JiraCloud => t!(
                    "{label} didn’t accept that. Check the email address, that the token was copied whole, and that it hasn’t expired.",
                    label = source.label()
                ),
                Fail::Token => t!(
                    "{label} didn’t accept that. Check it was copied whole and hasn’t expired.",
                    label = source.label()
                ),
                f => f.say(source),
            })?;
        let place = self.store.set(source.as_str(), &token)?;
        let c = Connection {
            source,
            base: site.unwrap_or(base),
            email: if source == TaskSource::JiraCloud {
                email.to_string()
            } else {
                String::new()
            },
            who: line(&who, NAME_MAX),
            place,
            ssh: vec![],
        };
        self.add(c)
    }

    /// Writes down a connection whose token is kept already.
    fn add(&self, c: Connection) -> Result<Connection, String> {
        let saved = self.save(|all| match all.iter_mut().find(|o| same_place(o, &c)) {
            Some(there) if c.source == TaskSource::Gitea => *there = c.clone(),
            _ => {
                all.retain(|o| !same_place(o, &c));
                all.push(c.clone());
            }
        });
        if let Err(e) = saved {
            let _ = self.store.delete(&c.secret());
            return Err(e);
        }
        Ok(c)
    }

    /// Another Gitea server, or a new token for one that is there. Everything the features read
    /// is tried first, so a permission the token lacks is said here and not later.
    fn connect_gitea(&self, address: &str, token: &str) -> Result<Connection, String> {
        let source = TaskSource::Gitea;
        let base = gitea_base(address)?;
        let token = Secret::parse(token)?;
        let server = Server::new(&base, "", token.clone(), self.http.clone());
        let seen = server.version().and_then(|_| {
            let who = server.login()?;
            Ok((who, server.look_around()?))
        });
        let (who, ssh) = seen.map_err(|f| match f {
            Fail::Token => t!(
                "{label} didn’t accept that. Check it was copied whole and hasn’t expired.",
                label = server.name()
            ),
            f => server.say(f),
        })?;
        let place = self.store.set(&secret_of(source, &base), &token)?;
        self.add(Connection {
            source,
            base,
            email: String::new(),
            who,
            place,
            ssh: ssh.into_iter().collect(),
        })
    }

    /// The connected Gitea servers.
    pub(crate) fn giteas(&self) -> Connections {
        let mut all = self.connections();
        all.retain(|c| c.source == TaskSource::Gitea);
        all
    }

    pub(crate) fn http(&self) -> Http {
        self.http.clone()
    }

    pub(crate) fn server(&self, c: &Connection) -> Result<Server, Fail> {
        let token = self.token(c)?;
        Ok(Server::new(&c.base, &c.who, token, self.http.clone()))
    }

    /// Remembers an SSH address of a server, found on a remote of it.
    pub(crate) fn learn_ssh(&self, base: &str, at: &str) {
        let _ = self.save(|all| {
            let mut giteas = all.iter_mut().filter(|c| c.source == TaskSource::Gitea);
            if let Some(c) = giteas.find(|c| c.base == base) {
                if !c.ssh.iter().any(|s| s == at) {
                    c.ssh.push(at.into());
                    c.ssh.truncate(SSH_MAX);
                }
            }
        });
    }

    /// Forgets the token, then the connection: while the token can't be deleted the connection
    /// stays, to try again from.
    pub fn disconnect(&self, source: TaskSource) -> Result<(), String> {
        let of = |c: &Connection| c.source == source;
        match self.connections().into_iter().find(of) {
            Some(c) => self.disconnect_one(&c),
            None => self.store.delete(source.as_str()),
        }
    }

    pub fn disconnect_one(&self, c: &Connection) -> Result<(), String> {
        self.store.delete(&c.secret())?;
        self.save(|all| all.retain(|o| !same_place(o, c)))
    }

    /// Who the kept token belongs to now.
    pub fn test(&self, source: TaskSource) -> Result<String, String> {
        self.service(source)
            .and_then(|s| s.me())
            .map_err(|f| f.say(source))
    }

    /// The same for one of the connections there are.
    pub fn test_one(&self, c: &Connection) -> Result<String, String> {
        if c.source != TaskSource::Gitea {
            return self.test(c.source);
        }
        let asked = self.server(c).and_then(|s| {
            let who = s.login()?;
            Ok((who, s.look_around()?))
        });
        let (who, ssh) = asked.map_err(|f| f.say_as(c.source, &crate::gitea::shown(&c.base)))?;
        if let Some(at) = ssh {
            self.learn_ssh(&c.base, &at);
        }
        Ok(who)
    }

    pub fn service(&self, source: TaskSource) -> Result<Box<dyn Service>, Fail> {
        let c = self
            .connections()
            .into_iter()
            // A Gitea is asked by its address, never as "the" one.
            .find(|c| c.source == source && source != TaskSource::Gitea)
            .ok_or_else(not_connected)?;
        self.of(&c)
    }

    /// The tracker of a chat's linked issue. The same key on another Jira, or in another Linear
    /// workspace, is another issue.
    pub fn linked(&self, link: &TaskLink) -> Result<Box<dyn Service>, Fail> {
        if link.source == TaskSource::Gitea {
            let found = crate::gitea::issues::linked(self, link).ok_or_else(not_connected)??;
            return Ok(Box::new(found));
        }
        let c = self
            .connections()
            .into_iter()
            .find(|c| c.source == link.source)
            .ok_or_else(not_connected)?;
        let here = link
            .url
            .strip_prefix(c.base.as_str())
            .is_some_and(|rest| rest.starts_with('/'));
        if !here {
            return Err(Fail::Said(t!("this issue is on another {place} than the one connected in Settings → Integrations.", place = if c.source == TaskSource::Linear { "workspace" } else { "Jira" })));
        }
        self.of(&c)
    }

    fn of(&self, c: &Connection) -> Result<Box<dyn Service>, Fail> {
        Ok(self.client(c.source, &c.base, &c.email, self.token(c)?))
    }

    fn token(&self, c: &Connection) -> Result<Secret, Fail> {
        self.store
            .get(&c.secret())
            .map_err(Fail::Said)?
            .ok_or(Fail::Token)
    }
}

fn not_connected() -> Fail {
    Fail::Said(t!("not connected. Connect it in Settings → Integrations.").into())
}

/// A connection to change a field of.
#[cfg(test)]
pub(crate) fn gitea_for_tests() -> Connection {
    Connection {
        source: TaskSource::Gitea,
        base: String::new(),
        email: String::new(),
        who: String::new(),
        ssh: vec![],
        place: Place::File,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::Fake;
    use crate::http::NoAnswer;
    use beekumi_secrets::KeyringError;
    use TaskSource::*;

    fn at(dir: &Path, f: &Fake) -> Integrations {
        Integrations::with(dir, Store::with(dir, None), f.http())
    }

    const ME: (u16, &str) = (200, r#"{"displayName":"Mia"}"#);

    #[test]
    fn a_working_token_is_kept_apart_from_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::new(&[ME, ME, ME]);
        let i = at(dir.path(), &f);
        let c = i
            .connect(JiraCloud, "acme", " m@acme.test ", " s3cret-tok \n")
            .unwrap();
        assert_eq!(c.base, "https://acme.atlassian.net");
        assert_eq!((c.who.as_str(), c.place), ("Mia", Place::File));
        assert_eq!(i.connections(), std::slice::from_ref(&c));
        let saved = std::fs::read_to_string(dir.path().join("integrations.json")).unwrap();
        assert!(!saved.contains("s3cret"));
        assert!(!format!("{c:?}").contains("s3cret"));
        assert_eq!(i.test(JiraCloud).unwrap(), "Mia");
        // A second kind beside it; the first stays.
        i.connect(JiraServer, "http://localhost:8080/jira/", "", "pat")
            .unwrap();
        assert_eq!(i.connections().len(), 2);

        i.disconnect(JiraCloud).unwrap();
        assert_eq!(i.connections().len(), 1);
        assert!(!dir.path().join("secrets/jira-cloud").exists());
        assert!(i
            .test(JiraCloud)
            .unwrap_err()
            .contains("Settings \u{2192} Integrations"));
    }

    #[test]
    fn a_token_that_fails_is_never_kept() {
        let dir = tempfile::tempdir().unwrap();
        let i = at(dir.path(), &Fake::new(&[(401, "")]));
        assert!(i.connect(JiraServer, "jira.acme.test", "", "x").is_err());
        let off = Fake::one(Err(NoAnswer::Unreachable));
        let e = at(dir.path(), &off)
            .connect(Linear, "", "", "x")
            .unwrap_err();
        assert!(e.contains("internet connection"));
        // Refused before anything is sent.
        let none = at(dir.path(), &Fake::default());
        assert!(none.connect(JiraCloud, "acme", "m:a@x", "x").is_err());
        assert!(none
            .connect(JiraCloud, "http://acme.atlassian.net", "m@x", "x")
            .is_err());
        assert!(none.connect(Linear, "", "", "a b").is_err());
        assert!(none.connections().is_empty());
        assert!(!dir.path().join("secrets").exists());
    }

    #[test]
    fn jira_addresses() {
        let cloud = |s| jira_base(JiraCloud, s);
        for s in [
            "acme",
            "acme.atlassian.net",
            " https://acme.atlassian.net/jira/software/projects/WG?x=1#y ",
        ] {
            assert_eq!(cloud(s).unwrap(), "https://acme.atlassian.net", "{s}");
        }
        for s in [
            "",
            "http://acme.atlassian.net",
            "https://acme.atlassian.net.evil.test",
            "https://evil.test/.atlassian.net",
            "https://acme.atlassian.net@evil.test",
            "https://evilatlassian.net",
            "https://acme.atlassian.net:8443",
        ] {
            assert!(cloud(s).is_err(), "{s}");
        }
        let own = |s| jira_base(JiraServer, s);
        assert_eq!(
            own("jira.acme.test/jira/").unwrap(),
            "https://jira.acme.test/jira"
        );
        assert_eq!(
            own("https://jira.acme.test:8443").unwrap(),
            "https://jira.acme.test:8443"
        );
        for s in [
            "http://127.0.0.1:8080",
            "http://localhost:2990/jira",
            "http://[::1]:80",
        ] {
            assert!(own(s).is_ok(), "{s}");
        }
        for s in [
            "http://jira.acme.test",
            "http://localhost.evil.test",
            "http://127.0.0.1.evil.test",
            "http://10.0.0.5",
            "ftp://jira.acme.test",
            "file:///etc/passwd",
            "https://u:p@jira.acme.test",
            "https://jira.acme.test/?os_username=x",
            "https://jira.acme .test",
            "https:\\\\jira.acme.test",
            "acme.atlassian.net",
        ] {
            assert!(own(s).is_err(), "{s}");
        }
    }

    #[test]
    fn an_edited_file_cannot_send_the_token_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("integrations.json"),
            r#"{"connections":[{"source":"jira-server","base":"http://evil.test"},{"source":"jira-cloud","base":"https://evil.test"},{"source":"github"},{"source":"linear","base":"https://evil.test/acme"},{"source":"linear","base":"https://linear.app/acme","who":"Mia"},{"source":"linear","base":"https://linear.app/b","who":"Twice"}]}"#,
        )
        .unwrap();
        let all = at(dir.path(), &Fake::default()).connections();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].who, "Mia");
    }

    #[test]
    fn a_linked_issue_is_asked_only_of_its_own_jira() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::new(&[ME, (200, r#"{"transitions":[]}"#)]);
        let i = at(dir.path(), &f);
        i.connect(JiraServer, "jira.acme.test/jira", "", "pat")
            .unwrap();
        let link = |url: &str| TaskLink {
            source: JiraServer,
            key: "WG-7".into(),
            title: "T".into(),
            url: url.into(),
        };
        let ours = i.linked(&link("https://jira.acme.test/jira/browse/WG-7"));
        assert_eq!(ours.ok().unwrap().moves("WG-7"), Ok(vec![]));
        for other in [
            "https://old.acme.test/browse/WG-7",
            "https://jira.acme.test/jira2/browse/WG-7",
        ] {
            assert!(i.linked(&link(other)).is_err(), "{other}");
        }
        let mut l = link("https://linear.app/x/issue/WG-7");
        l.source = Linear;
        assert!(i.linked(&l).is_err());
    }

    #[test]
    fn a_linear_issue_is_changed_only_in_its_own_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::new(&[
            (200, r#"{"data":{"viewer":{"name":"Mia"}}}"#),
            (200, r#"{"data":{"organization":{"urlKey":"beta"}}}"#),
        ]);
        let i = at(dir.path(), &f);
        let c = i.connect(Linear, "", "", "lin_1").unwrap();
        assert_eq!(c.base, "https://linear.app/beta");
        assert_eq!(i.connections(), [c]);
        let link = |url: &str| TaskLink {
            source: Linear,
            key: "ENG-12".into(),
            title: "T".into(),
            url: url.into(),
        };
        assert!(i
            .linked(&link("https://linear.app/beta/issue/ENG-12"))
            .is_ok());
        for other in ["acme", "beta2"] {
            let e = i.linked(&link(&format!("https://linear.app/{other}/issue/ENG-12")));
            assert!(e.err().unwrap().say(Linear).contains("another workspace"));
        }
    }

    /// Keeps a secret, and won't let it go.
    struct Locked;
    impl beekumi_secrets::Keyring for Locked {
        fn set(&self, _: &str, _: &Secret) -> Result<(), KeyringError> {
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<Secret>, KeyringError> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> Result<(), KeyringError> {
            Err(KeyringError::Refused("dismissed".into()))
        }
    }

    #[test]
    fn a_token_that_stays_keeps_its_connection() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::with(dir.path(), Some(Box::new(Locked)));
        let i = Integrations::with(dir.path(), store, Fake::new(&[ME]).http());
        i.connect(JiraCloud, "acme", "m@acme.test", "tok").unwrap();
        assert!(i.disconnect(JiraCloud).is_err());
        assert_eq!(i.connections().len(), 1);
    }
}
