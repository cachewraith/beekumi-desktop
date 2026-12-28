//! Which server a folder's remote is on (#307). A web address must begin with a connected
//! server's own. An SSH one may have another host and port, so a server's repositories say which
//! theirs is; that is learned when connecting, and asked again for a remote on the server's own
//! host. Never by what a name looks like.
//!
//! A remote on no connected server is [`Unconnected`]: its tabs say how to connect, and Pull
//! request opens the server's page once a click has asked that server whether it is a Gitea.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

use beekumi_core::task_link::TaskSource;
use beekumi_git::{
    remote_url, FixMessage, Forge, GhState, GitRunner, Look, Polled, PrCheck, PrCreated, PrDraft,
    PrLookup, PrRequest, PrStep, PrView, PrWork,
};
use beekumi_i18n::t;
use serde_json::Value;
use url::Url;

use super::pulls::Gitea;
use super::{enc, is_repo, shown, Version};
use crate::connect::{on_this_computer, Connection, Integrations};
use crate::http::{Http, Request};

/// A remote's address, taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Remote {
    Web(Url),
    /// Host (lower case), port and path without a first `/`.
    Ssh(String, u16, String),
}

impl Remote {
    /// None for a folder on this computer, `git://` and the like.
    pub fn parse(s: &str) -> Option<Remote> {
        let s = s.trim();
        if s.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\') {
            return None;
        }
        if s.contains("://") {
            let u = Url::parse(s).ok()?;
            let host = u.host_str()?.to_ascii_lowercase();
            return match u.scheme() {
                "https" | "http" => Some(Remote::Web(u)),
                "ssh" => Some(Remote::Ssh(
                    host,
                    u.port().unwrap_or(22),
                    u.path().trim_start_matches('/').into(),
                )),
                _ => None,
            };
        }
        // `git@host:owner/name`; `C:/x` is a folder on Windows.
        let (at, path) = s.split_once(':')?;
        let host = at.rsplit_once('@').map_or(at, |(_, h)| h);
        let ok = host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        (ok && (host.len() > 1 || at.contains('@')) && !host.is_empty()).then(|| {
            Remote::Ssh(
                host.to_ascii_lowercase(),
                22,
                path.trim_start_matches('/').into(),
            )
        })
    }

    fn host(&self) -> &str {
        match self {
            Remote::Web(u) => u.host_str().unwrap_or(""),
            Remote::Ssh(host, ..) => host,
        }
    }

    /// `host:port` of an SSH remote, as [`Connection::ssh`] has them.
    fn at(&self) -> Option<String> {
        match self {
            Remote::Web(_) => None,
            Remote::Ssh(host, port, _) => Some(format!("{host}:{port}")),
        }
    }
}

/// `owner/name` from the end of a remote's path.
fn repo(path: &str) -> Option<String> {
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    is_repo(path).then(|| path.to_string())
}

/// `host:port` of a repository's `ssh_url`.
pub(super) fn ssh_at(ssh_url: &str) -> Option<String> {
    Remote::parse(ssh_url)?.at()
}

/// The repository a web remote is on `base`, None when it is somewhere else.
fn under(base: &str, remote: &Url) -> Option<String> {
    let b = Url::parse(base).ok()?;
    // An http:// remote of an https:// server, both on their usual ports, is the same server.
    let usual = |u: &Url| u.port().is_none();
    let same = b.host() == remote.host()
        && (b.port_or_known_default() == remote.port_or_known_default()
            || (usual(&b) && usual(remote)));
    let path = remote.path().strip_prefix(b.path().trim_end_matches('/'))?;
    (same && path.starts_with('/'))
        .then(|| repo(path))
        .flatten()
}

/// The server a web address is on, and the repository.
fn on_web(servers: &[Connection], u: &Url) -> Option<(Connection, String)> {
    servers
        .iter()
        .filter_map(|c| Some((c.clone(), under(&c.base, u)?)))
        // One server can be under another's path.
        .max_by_key(|(c, _)| c.base.len())
}

/// Where a folder's repository is.
pub(super) enum Here {
    /// GitHub, GitLab, no remote or none we could ask: `gh`, with its own words for each.
    Github,
    Gitea(Box<Connection>, String),
    Other(Remote),
}

/// The connection an SSH remote belongs to. More than one server can say an address is theirs
/// (two on one computer), and one may not know its own: those are asked for the repository.
fn over_ssh(i: &Integrations, servers: &[Connection], remote: &Remote) -> Option<Connection> {
    let (Remote::Ssh(host, _, path), at) = (remote, remote.at()?) else {
        return None;
    };
    let repo = repo(path)?;
    let claim: Vec<&Connection> = servers.iter().filter(|c| c.ssh.contains(&at)).collect();
    if let [one] = claim[..] {
        return Some(one.clone());
    }
    let same_host =
        |c: &Connection| Url::parse(&c.base).is_ok_and(|u| u.host_str().is_some_and(|h| h == host));
    let near: Vec<&Connection> = if claim.is_empty() {
        // One that had no repository to show when it was connected hasn't named its address yet.
        let maybe = |c: &&Connection| c.ssh.is_empty() || same_host(c);
        servers.iter().filter(maybe).collect()
    } else {
        claim
    };
    let mut has = vec![];
    for c in &near {
        let found = i.server(c).and_then(|s| s.get(&format!("/repos/{repo}")));
        if let Ok(v) = found {
            let sure = v["ssh_url"].as_str().and_then(ssh_at).as_ref() == Some(&at);
            // Elsewhere the same name says nothing.
            if sure || same_host(c) {
                has.push((*c, sure));
            }
        }
    }
    let sure: Vec<&Connection> = has.iter().filter(|(_, s)| *s).map(|(c, _)| *c).collect();
    let one = match (&sure[..], &has[..]) {
        ([one], _) => *one,
        // It is on that host, and only there: the server doesn't know its own address.
        ([], [(one, _)]) => *one,
        _ => return None,
    };
    if near.len() == 1 || sure.len() == 1 {
        i.learn_ssh(&one.base, &at);
    }
    Some(one.clone())
}

pub(super) fn here(i: &Integrations, git: &dyn GitRunner, cwd: &Path) -> Here {
    let Ok(Some(url)) = remote_url(git, cwd) else {
        return Here::Github;
    };
    let remote = match Remote::parse(&url) {
        Some(r) if beekumi_git::remote_host(&url).is_none() => r,
        _ => return Here::Github,
    };
    let servers = i.giteas();
    let found = match &remote {
        Remote::Web(u) => on_web(&servers, u),
        Remote::Ssh(.., path) => {
            over_ssh(i, &servers, &remote).and_then(|c| Some((c, repo(path)?)))
        }
    };
    match found {
        Some((c, repo)) => Here::Gitea(Box::new(c), repo),
        None => Here::Other(remote),
    }
}

/// Where a folder's pull requests and issues are, for the screens' words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// `GitHub`, or a server's address without `https://`.
    pub name: String,
    pub source: TaskSource,
}

impl Place {
    pub(super) fn github() -> Place {
        Place {
            name: "GitHub".into(),
            source: TaskSource::Github,
        }
    }

    pub(super) fn gitea(c: &Connection) -> Place {
        Place {
            name: shown(&c.base),
            source: TaskSource::Gitea,
        }
    }
}

/// The `Forge` of the repository in `cwd`: `gh` unless its remote is on another server.
pub fn forge_of<'a>(
    i: &Integrations,
    git: impl GitRunner + 'a,
    gh: impl Forge + 'a,
    cwd: &Path,
) -> Result<Box<dyn Forge + 'a>, String> {
    Ok(match here(i, &git, cwd) {
        Here::Github => Box::new(gh),
        Here::Gitea(c, repo) => {
            let server = i
                .server(&c)
                .map_err(|f| f.say_as(TaskSource::Gitea, &shown(&c.base)))?;
            Box::new(Gitea::new(git, server, repo))
        }
        Here::Other(remote) => Box::new(Unconnected {
            git: Box::new(git),
            http: i.http(),
            remote,
        }),
    })
}

/// The name a job's repository goes by, and who to ask about it.
pub type JobForge<'a> = (String, Box<dyn Forge + 'a>);

/// A job's repository on a connected server, and the name it goes by: its whole address, since
/// another server can have the same `owner/name`. `repo`: that address, or empty for the
/// folder's own. None when it is GitHub's to answer.
pub fn job_forge<'a>(
    i: &Integrations,
    git: impl GitRunner + 'a,
    repo: &str,
    folder: Option<&Path>,
) -> Result<Option<JobForge<'a>>, String> {
    let not_connected =
        || t!("This repository’s server isn’t connected. Connect it in Settings → Integrations.");
    let (c, name) = match folder {
        _ if is_repo(repo) => return Ok(None),
        _ if !repo.is_empty() => {
            let u = Url::parse(repo).map_err(|_| t!("Not a repository."))?;
            on_web(&i.giteas(), &u).ok_or_else(not_connected)?
        }
        None => return Ok(None),
        Some(cwd) => match here(i, &git, cwd) {
            Here::Github => return Ok(None),
            Here::Gitea(c, name) => (*c, name),
            Here::Other(_) => return Err(not_connected().into()),
        },
    };
    let server = i
        .server(&c)
        .map_err(|f| f.say_as(TaskSource::Gitea, &shown(&c.base)))?;
    let address = format!("{}/{name}", c.base);
    Ok(Some((address, Box::new(Gitea::new(git, server, name)))))
}

/// The same question for the screens' words alone. It reads files, and asks a server only about
/// an SSH remote nobody has claimed yet.
pub fn new_place(i: &Integrations, git: &dyn GitRunner, cwd: &Path) -> Place {
    match here(i, git, cwd) {
        Here::Gitea(c, _) => Place::gitea(&c),
        _ => Place::github(),
    }
}

/// A new pull request's page on `base`, comparing with the remote's default branch.
pub(super) fn compare_page(
    git: &dyn GitRunner,
    cwd: &Path,
    base: &str,
    repo: &str,
) -> Result<String, String> {
    let (branch, into) = beekumi_git::branch_and_base(git, cwd)?;
    let what = match into.filter(|b| *b != branch) {
        Some(into) => format!("{}...{}", enc(&into), enc(&branch)),
        None => enc(&branch),
    };
    Ok(format!("{base}/{repo}/compare/{what}"))
}

/// Servers a click has found to be a Gitea, by host, with their web address.
fn known() -> &'static Mutex<HashMap<String, String>> {
    static KNOWN: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let own = ("gitea.com".to_string(), "https://gitea.com".to_string());
        Mutex::new(HashMap::from([own]))
    })
}

/// A repository on a server nobody connected.
struct Unconnected<'a> {
    git: Box<dyn GitRunner + 'a>,
    http: Http,
    remote: Remote,
}

impl Unconnected<'_> {
    /// Another port of the same host can be another server.
    fn key(&self) -> String {
        match &self.remote {
            Remote::Web(u) => match u.port() {
                Some(port) => format!("{}:{port}", self.remote.host()),
                None => self.remote.host().into(),
            },
            Remote::Ssh(..) => self.remote.host().into(),
        }
    }

    fn found(&self) -> Option<String> {
        let known = known().lock().unwrap_or_else(PoisonError::into_inner);
        known.get(&self.key()).cloned()
    }

    fn state(&self) -> GhState {
        if self.found().is_some() {
            GhState::GiteaAway
        } else {
            GhState::OtherHost
        }
    }

    /// The server's web address and the repository's path there, as the remote has them.
    fn web(&self) -> Option<(String, String)> {
        match &self.remote {
            Remote::Web(u) => {
                let path = u.path().trim_matches('/');
                let (rest, name) = path.rsplit_once('/')?;
                let (under, owner) = rest.rsplit_once('/').unwrap_or(("", rest));
                let port = u.port().map_or_else(String::new, |p| format!(":{p}"));
                let base = format!("{}://{}{port}/{under}", u.scheme(), u.host_str()?);
                Some((
                    base.trim_end_matches('/').into(),
                    repo(&format!("{owner}/{name}"))?,
                ))
            }
            Remote::Ssh(host, _, path) => Some((format!("https://{host}"), repo(path)?)),
        }
    }

    /// Asks the remote's own server, without a token, whether it is a Gitea: only after the
    /// user clicked Pull request.
    fn ask(&self) -> Option<String> {
        if let Some(base) = self.found() {
            return Some(base);
        }
        let (base, _) = self.web()?;
        if !(base.starts_with("https://") || on_this_computer(&base)) {
            return None;
        }
        let r = (self.http)(&Request {
            url: &format!("{base}/api/v1/version"),
            auth: "",
            body: None,
            verb: None,
        })
        .ok()?;
        let v: Value = serde_json::from_str(&r.body).ok()?;
        let version = v["version"].as_str().and_then(Version::parse);
        // One that shows nothing to a visitor says so in its own words.
        let closed = v["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Only signed in user is allowed to call APIs"));
        let is =
            (r.status == 200 && version.is_some()) || (matches!(r.status, 401 | 403) && closed);
        is.then(|| {
            let mut known = known().lock().unwrap_or_else(PoisonError::into_inner);
            known.insert(self.key(), base.clone());
            base
        })
    }

    fn not_connected<T>(&self) -> Result<T, String> {
        Err(
            t!("This repository’s server isn’t connected. Connect it in Settings → Integrations.")
                .into(),
        )
    }
}

impl Forge for Unconnected<'_> {
    fn name(&self) -> String {
        self.key()
    }

    fn pr_draft(&self, cwd: &Path) -> Result<PrDraft, String> {
        let (branch, _) = beekumi_git::branch_and_base(&*self.git, cwd)?;
        if self.ask().is_none() {
            return Err(t!(
                "Pull requests open for GitHub, GitLab and Gitea remotes only. If {host} is a Gitea server, connect it in Settings → Integrations.",
                host = self.key()
            ));
        }
        Ok(PrDraft {
            gh: GhState::GiteaAway,
            branch,
            base: String::new(),
            bases: vec![],
            title: String::new(),
            body: String::new(),
        })
    }

    fn create_pr(&self, _: &Path, _: &PrRequest) -> Result<PrCreated, String> {
        self.not_connected()
    }

    fn new_pr_page(&self, cwd: &Path) -> Result<String, String> {
        match (self.ask(), self.web()) {
            (Some(base), Some((_, repo))) => compare_page(&*self.git, cwd, &base, &repo),
            _ => self.not_connected(),
        }
    }

    fn pr_view(&self, _: &Path) -> Result<PrLookup, String> {
        Ok(PrLookup {
            gh: self.state(),
            pr: None,
        })
    }

    fn pr_work(&self, _: &Path, _: &PrView) -> Result<PrWork, String> {
        self.not_connected()
    }

    fn pr_step(&self, _: &Path, _: &str, _: u64, _: &PrStep) -> Result<(), String> {
        self.not_connected()
    }

    fn fix_checks(
        &self,
        _: &Path,
        _: &PrView,
        _: &[PrCheck],
    ) -> Result<Result<FixMessage, GhState>, String> {
        Ok(Err(self.state()))
    }

    fn reply(&self, _: &Path, _: &str, _: &str) -> Result<bool, String> {
        self.not_connected()
    }

    fn resolve(&self, _: &Path, _: &str, _: bool) -> Result<(), String> {
        self.not_connected()
    }

    fn poll(&self, _: &Path, _: &str, _: Look, _: &str) -> Result<Polled, String> {
        self.not_connected()
    }

    fn has_write(&self, _: &Path, _: &str, _: &str) -> Result<bool, String> {
        self.not_connected()
    }

    fn failed_check_text(&self, _: &Path, _: &str, about: &str, check: &str, _: &str) -> String {
        format!("The check {check} failed on {about}. Its server isn't connected.")
    }
}
