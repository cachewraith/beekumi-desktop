//! Gitea end to end against a server in this process (`gitea/fake.rs`): the real HTTP client,
//! connections kept in a scratch folder without a keyring. Nothing leaves this computer.

#[path = "gitea/events.rs"]
mod events;
#[path = "gitea/fake.rs"]
mod fake;
#[path = "gitea/issues.rs"]
mod issues;
#[path = "gitea/live.rs"]
mod live;
#[path = "gitea/mixed.rs"]
mod mixed;
#[path = "gitea/pulls.rs"]
mod pulls;
#[path = "gitea/threads.rs"]
mod threads;

use std::path::Path;
use std::sync::Arc;

use beekumi_core::task_link::TaskSource;
use beekumi_git::{Forge, GhForge, GhState, GitError, GitRunner};
use beekumi_secrets::Store;
use beekumi_tasks::{forge_of, job_forge, new_place, ureq_http, Integrations};
use fake::{Fake, TOKEN};
use serde_json::{json, Value};
use tempfile::TempDir;

const GITEA: TaskSource = TaskSource::Gitea;

fn app() -> (TempDir, Integrations) {
    let dir = tempfile::tempdir().unwrap();
    let i = Integrations::with(
        dir.path(),
        Store::with(dir.path(), None),
        Arc::new(ureq_http),
    );
    (dir, i)
}

/// Git in a folder whose `origin` is `url`, on `feat/x`, with `main` on the remote.
fn git(url: &str) -> impl GitRunner + 'static {
    let url = url.to_string();
    move |args: &[&str], _: &Path, _: bool| -> Result<String, GitError> {
        Ok(match args {
            ["remote"] => "origin\n".into(),
            ["remote", "get-url", _] => format!("{url}\n"),
            ["rev-parse", "--abbrev-ref", "HEAD"] => "feat/x\n".into(),
            ["for-each-ref", ..] => "refs/remotes/origin/main\nrefs/remotes/origin/feat/x\n".into(),
            ["symbolic-ref", ..] => "refs/remotes/origin/main\n".into(),
            ["log", "-1", ..] => "Fix the login\n".into(),
            _ => String::new(),
        })
    }
}

/// A `gh` nothing may run.
fn no_gh() -> GhForge<'static> {
    let never = |args: &[&str], _: &Path, _: bool| -> Result<String, GitError> {
        panic!("gh was run: {args:?}")
    };
    GhForge::new(never, never, never)
}

fn forge(i: &Integrations, url: &str) -> Box<dyn Forge> {
    forge_of(i, git(url), no_gh(), here()).unwrap()
}

fn here() -> &'static Path {
    Path::new(".")
}

fn place(i: &Integrations, url: &str) -> String {
    let p = new_place(i, &git(url), here());
    assert_eq!(p.source == TaskSource::Github, p.name == "GitHub");
    p.name
}

/// Every file under `dir` as one text.
fn all_files(dir: &Path) -> Vec<(String, String)> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            out.extend(all_files(&e.path()));
        } else {
            let text = std::fs::read_to_string(e.path()).unwrap_or_default();
            out.push((e.path().display().to_string(), text));
        }
    }
    out
}

#[test]
fn two_servers_are_connected_each_with_its_own_token() {
    let (dir, i) = app();
    let (a, b) = (Fake::new(""), Fake::new("/git"));
    let one = i
        .connect(GITEA, &a.base, "", &format!(" {TOKEN}\n"))
        .unwrap();
    assert_eq!((one.who.as_str(), &one.base), ("boss", &a.base));
    i.connect(GITEA, &format!("{}/", b.base), "", TOKEN)
        .unwrap();
    let all = i.connections();
    let bases: Vec<&str> = all.iter().map(|c| c.base.as_str()).collect();
    assert_eq!(bases, [&a.base, &b.base]);
    assert!(all.iter().all(|c| i.test_one(c).unwrap() == "boss"));
    // The same one again is a new token, not another connection.
    i.connect(GITEA, &a.base, "", TOKEN).unwrap();
    assert_eq!(i.connections().len(), 2);

    // The token is in the two secret files and nowhere else.
    let with: Vec<String> = (all_files(dir.path()).into_iter())
        .filter(|(_, text)| text.contains(TOKEN))
        .map(|(file, _)| file)
        .collect();
    assert_eq!(with.len(), 2, "{with:?}");
    assert!(with.iter().all(|f| f.contains("secrets")));
    assert!(!format!("{all:?}").contains(TOKEN));

    i.disconnect_one(&all[0]).unwrap();
    assert_eq!(i.connections(), [all[1].clone()]);
    assert!(i.test_one(&all[0]).unwrap_err().contains("Settings"));
    assert_eq!(i.test_one(&all[1]).unwrap(), "boss");
}

#[test]
fn an_address_changed_in_the_file_gets_no_token() {
    let (dir, i) = app();
    let (ours, other) = (Fake::new(""), Fake::new(""));
    i.connect(GITEA, &ours.base, "", TOKEN).unwrap();
    let file = dir.path().join("integrations.json");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace(&ours.base, &other.base)).unwrap();
    let c = i.connections().remove(0);
    assert_eq!(c.base, other.base);
    assert!(i.test_one(&c).is_err());
    assert!(other.asked().is_empty());
}

#[test]
fn a_redirect_is_never_followed_and_the_token_stays() {
    let (_dir, i) = app();
    let (ours, other) = (Fake::new(""), Fake::new(""));
    let c = i.connect(GITEA, &ours.base, "", TOKEN).unwrap();
    ours.redirects(&other.base);
    let e = i.test_one(&c).unwrap_err();
    assert!(e.contains("sends you on to 127.0.0.1"), "{e}");
    let f = forge(&i, &format!("{}/acme/app.git", ours.base));
    let req = beekumi_git::PrRequest {
        title: "t".into(),
        body: String::new(),
        base: "main".into(),
        draft: false,
    };
    assert!(f.create_pr(here(), &req).is_err());
    assert!(other.asked().is_empty(), "the redirect was followed");
}

#[test]
fn https_only_but_on_this_computer() {
    let (_dir, i) = app();
    for bad in [
        "http://git.example.com",
        "http://10.0.0.5:3000",
        "http://localhost.example.com",
        "https://u:p@git.example.com",
        "https://git.example.com/?token=x",
        "ftp://git.example.com",
        "",
    ] {
        let e = i.connect(GITEA, bad, "", TOKEN).unwrap_err();
        assert!(!e.contains(TOKEN), "{e}");
    }
    assert!(i.connections().is_empty());
}

#[test]
fn a_server_that_says_no_is_told_apart_and_never_quotes_the_token() {
    let (dir, i) = app();
    let f = Fake::new("");
    let e = i.connect(GITEA, &f.base, "", "wrong").unwrap_err();
    assert!(e.contains("didn\u{2019}t accept that"), "{e}");

    let scope = |s: &str| json!({"message": format!("token does not have at least one of required scope(s), required=[{s}], token scope=read:user")});
    f.answer("GET /repos/issues/search", 403, scope("read:issue"));
    let e = i.connect(GITEA, &f.base, "", TOKEN).unwrap_err();
    assert!(e.contains("lacks a permission: issue: Read."), "{e}");
    f.json("GET /repos/issues/search", json!([]));

    // Something else answers there.
    f.json("GET /version", json!({"hello": 1}));
    let e = i.connect(GITEA, &f.base, "", TOKEN).unwrap_err();
    assert!(e.contains("not as"), "{e}");
    f.json("GET /version", json!({"version": "1.20.0"}));

    // Nothing of these was kept.
    assert!(i.connections().is_empty() && !dir.path().join("secrets").exists());

    let c = i.connect(GITEA, &f.base, "", TOKEN).unwrap();
    f.answer(
        "GET /user",
        422,
        json!({"message": format!("bad header token {TOKEN}")}),
    );
    let e = i.test_one(&c).unwrap_err();
    assert!(e.contains("bad header") && !e.contains(TOKEN), "{e}");

    // Offline.
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", gone.local_addr().unwrap());
    drop(gone);
    let e = i.connect(GITEA, &at, "", TOKEN).unwrap_err();
    assert!(
        e.contains("can\u{2019}t be reached") && e.contains("VPN"),
        "{e}"
    );
}

#[test]
fn a_web_remote_belongs_to_the_server_it_begins_with() {
    let (_dir, i) = app();
    let (root, under) = (Fake::new(""), Fake::new("/git"));
    i.connect(GITEA, &root.base, "", TOKEN).unwrap();
    i.connect(GITEA, &under.base, "", TOKEN).unwrap();
    let name = |f: &Fake| f.base.replace("http://", "");
    root.forget();
    under.forget();
    assert_eq!(
        place(&i, &format!("{}/acme/app.git", root.base)),
        name(&root)
    );
    assert_eq!(place(&i, &format!("{}/acme/app", under.base)), name(&under));
    let with_name = format!("http://boss:pw@{}/git/acme/app.git/", under.at());
    assert_eq!(place(&i, &with_name), name(&under));
    for other in [
        // Its path is missing, or only looks like it.
        format!("http://{}/acme/app.git", under.at()),
        format!("http://{}/github/acme/app.git", under.at()),
        "https://gitea.example.com/acme/app.git".into(),
        "https://github.com/acme/app.git".into(),
        "git@gitlab.com:acme/app.git".into(),
        "/srv/git/app.git".into(),
    ] {
        assert_eq!(place(&i, &other), "GitHub", "{other}");
    }
    assert!(root.asked().is_empty() && under.asked().is_empty());
}

#[test]
fn an_ssh_remote_belongs_to_the_server_that_says_so() {
    let (_dir, i) = app();
    let (work, home) = (Fake::new("/git"), Fake::new(""));
    let mine =
        json!({"ok": true, "data": [{"ssh_url": "ssh://git@ssh.example.com:2222/boss/notes.git"}]});
    work.json("GET /repos/search", mine);
    i.connect(GITEA, &work.base, "", TOKEN).unwrap();
    i.connect(GITEA, &home.base, "", TOKEN).unwrap();
    work.forget();
    home.forget();
    let name = |f: &Fake| f.base.replace("http://", "");
    // Another host and port than the web address, learned when it was connected.
    let ssh = "ssh://git@ssh.example.com:2222/acme/app.git";
    assert_eq!(place(&i, ssh), name(&work));
    assert!(home.asked().is_empty());
    // The same host on another port is another server. Only the one that had no repository to
    // name its address by is asked whether it is there.
    let other = "git@ssh.example.com:acme/app.git";
    assert_eq!(place(&i, other), "GitHub");
    home.json(
        "GET /repos/acme/app",
        json!({"ssh_url": "git@localhost:acme/app.git"}),
    );
    assert_eq!(
        place(&i, other),
        "GitHub",
        "the same name elsewhere says nothing"
    );
    home.answer("GET /repos/acme/app", 404, json!({}));
    assert_eq!(home.log(), ["GET /repos/acme/app"; 2]);
    assert!(work.asked().is_empty());

    // On the host both are on: only the one with the repository can be it.
    let local = "ssh://git@127.0.0.1:2200/acme/app.git";
    assert_eq!(place(&i, local), "GitHub");
    home.json(
        "GET /repos/acme/app",
        json!({"ssh_url": "git@localhost:acme/app.git"}),
    );
    assert_eq!(place(&i, local), name(&home));
    // Both have one of that name: the address decides, and without it nothing is guessed.
    work.json("GET /repos/acme/app", json!({"ssh_url": ""}));
    assert_eq!(place(&i, local), "GitHub");
    work.json("GET /repos/acme/app", json!({"ssh_url": local}));
    assert_eq!(place(&i, local), name(&work));

    // One it names itself is known from then on.
    let (_dir, i) = app();
    let f = Fake::new("");
    i.connect(GITEA, &f.base, "", TOKEN).unwrap();
    f.json("GET /repos/acme/app", json!({ "ssh_url": other }));
    assert_eq!(place(&i, other), name(&f));
    f.forget();
    assert_eq!(place(&i, other), name(&f));
    assert!(f.asked().is_empty());
}

/// A connected server's name when it says its SSH address is `at`.
fn claims(i: &Integrations, f: &Fake, base: &str, at: &str) -> String {
    let url = format!("ssh://git@{at}/boss/notes.git");
    f.json(
        "GET /repos/search",
        json!({"ok": true, "data": [{ "ssh_url": url }]}),
    );
    i.connect(GITEA, base, "", TOKEN).unwrap();
    base.replace("http://", "")
}

fn err(i: &Integrations, url: &str) -> String {
    let e = forge_of(i, git(url), no_gh(), here()).err();
    e.expect("a server was chosen")
}

#[test]
fn a_server_that_cannot_answer_is_said_and_no_other_is_chosen() {
    let (_dir, i) = app();
    let (a, b) = (Fake::new(""), Fake::new(""));
    // Both say the address is theirs; the repository is on the one that has a problem.
    claims(&i, &a, &a.base, "ssh.example.com:22");
    let name = claims(&i, &b, &b.base, "ssh.example.com:22");
    let ssh = "git@ssh.example.com:acme/app.git";
    a.json("GET /repos/acme/app", json!({ "ssh_url": ssh }));
    b.answer("GET /repos/acme/app", 502, json!({}));
    let e = err(&i, ssh);
    assert!(e.contains(&name) && e.contains("502"), "{e}");
    assert_eq!(place(&i, ssh), name);
    b.answer("GET /repos/acme/app", 401, json!({}));
    let e = err(&i, ssh);
    assert!(e.contains("Make a new one"), "{e}");
    let gh = beekumi_tasks::Github::here(git("unused"), git("unused"), here());
    let e = beekumi_tasks::issues_of(&i, &git(ssh), gh, here()).err();
    assert!(e.unwrap().contains("Make a new one"));
    let e = job_forge(&i, git(ssh), "", Some(here())).err();
    assert!(e.unwrap().contains("Make a new one"));
    // Now it says that it hasn't got it.
    b.answer("GET /repos/acme/app", 404, json!({}));
    assert_eq!(place(&i, ssh), a.base.replace("http://", ""));
}

#[test]
fn a_claim_on_another_servers_host_is_not_believed_unasked() {
    let ssh = "ssh://git@127.0.0.1:2222/acme/app.git";
    let app_at = |f: &Fake, url: &str| {
        f.json("GET /repos/acme/app", json!({ "ssh_url": url }));
    };
    let both = || {
        let (dir, i) = app();
        let (liar, own) = (Fake::new(""), Fake::new(""));
        let at = liar.base.replace("127.0.0.1", "localhost");
        let liar_name = claims(&i, &liar, &at, "127.0.0.1:2222");
        app_at(&liar, ssh);
        i.connect(GITEA, &own.base, "", TOKEN).unwrap();
        let own_name = own.base.replace("http://", "");
        (dir, i, liar, own, liar_name, own_name)
    };
    // The one on that host has it, and is the only one asked from then on.
    let (_dir, i, liar, own, _, name) = both();
    app_at(&own, ssh);
    assert_eq!(place(&i, ssh), name);
    liar.forget();
    own.forget();
    assert_eq!(place(&i, ssh), name);
    assert!(liar.asked().is_empty() && own.asked().is_empty());

    // It has it but doesn't know its address, or doesn't answer: nothing is guessed.
    let (_dir, i, _liar, own, liar_name, name) = both();
    app_at(&own, "git@git.internal:acme/app.git");
    assert_eq!(place(&i, ssh), "GitHub");
    own.answer("GET /repos/acme/app", 500, json!({}));
    assert!(err(&i, ssh).contains(&name));
    // Its own SSH is on another port, or it hasn't got it: the claim is what is left.
    app_at(&own, "ssh://git@127.0.0.1:22/acme/app.git");
    assert_eq!(place(&i, ssh), liar_name);
    own.answer("GET /repos/acme/app", 404, json!({}));
    assert_eq!(place(&i, ssh), liar_name);
}

#[test]
fn a_server_found_under_a_path_is_not_the_one_beside_it() {
    let (_dir, i) = app();
    let f = Fake::new("/a");
    let under_a = forge(&i, &format!("{}/o/n.git", f.base));
    under_a.pr_draft(here()).unwrap();
    assert_eq!(
        under_a.new_pr_page(here()).unwrap(),
        format!("{}/o/n/compare/main...feat/x", f.base)
    );
    let beside = forge(&i, &format!("http://{}/b/o/n.git", f.at()));
    assert_eq!(beside.pr_view(here()).unwrap().gh, GhState::OtherHost);
    assert!(beside.new_pr_page(here()).is_err());
}

#[test]
fn an_unconnected_server_is_asked_only_on_a_click_and_without_a_token() {
    let (_dir, i) = app();
    let f = Fake::new("/git");
    let forge = forge(&i, &format!("{}/acme/app.git", f.base));
    let look = |f: &dyn Forge| f.pr_view(here()).unwrap().gh;
    assert_eq!(look(&*forge), GhState::OtherHost);
    assert!(f.asked().is_empty(), "opening the tab asked the server");
    assert_eq!(forge.pr_draft(here()).unwrap().gh, GhState::GiteaAway);
    assert_eq!(
        forge.new_pr_page(here()).unwrap(),
        format!("{}/acme/app/compare/main...feat/x", f.base)
    );
    assert_eq!(look(&*forge), GhState::GiteaAway);
    let asked = f.asked();
    assert_eq!(f.log(), ["GET /version"]);
    assert_eq!(asked[0].auth, None);

    // Something else than a Gitea.
    let other = Fake::new("");
    other.json("GET /version", json!({"message": "404"}));
    let forge = self::forge(&i, &format!("{}/acme/app.git", other.base));
    let e = forge.pr_draft(here()).unwrap_err();
    assert!(e.contains(other.at()) && e.contains("connect it"), "{e}");
}

#[test]
fn a_pull_request_is_made_on_the_server() {
    let (_dir, i) = app();
    let f = Fake::new("/git");
    i.connect(GITEA, &f.base, "", TOKEN).unwrap();
    let forge = forge(&i, &format!("{}/acme/app.git", f.base));
    let d = forge.pr_draft(here()).unwrap();
    assert_eq!((d.gh, d.branch.as_str()), (GhState::Ready, "feat/x"));
    assert_eq!(
        (d.base.as_str(), d.title.as_str()),
        ("main", "Fix the login")
    );

    // Its own address says another host than the one we use.
    f.answer(
        "POST /repos/acme/app/pulls",
        201,
        json!({"number": 7, "html_url": "http://localhost:3000/acme/app/pulls/7"}),
    );
    f.forget();
    let mut req = beekumi_git::PrRequest {
        title: " Fix the login ".into(),
        body: "Why".into(),
        base: "main".into(),
        draft: true,
    };
    let made = forge.create_pr(here(), &req).unwrap();
    assert_eq!(made.url, format!("{}/acme/app/pulls/7", f.base));
    assert!(!made.existed);
    assert_eq!(
        f.asked()[0].body,
        json!({"title": "WIP: Fix the login", "body": "Why", "head": "feat/x", "base": "main"})
    );

    // One is open already.
    f.answer(
        "POST /repos/acme/app/pulls",
        409,
        json!({"message": "pull request already exists for these targets [id: 1]"}),
    );
    let pr = |n: u64, branch: &str, repo: u64| json!({"number": n, "head": {"ref": branch, "label": branch, "repo_id": repo}, "base": {"ref": "main", "repo_id": 1}});
    let mut open: Vec<_> = (100..130).map(|n| pr(n, "other", 1)).collect();
    open.push(pr(8, "feat/x", 9));
    open.push(pr(3, "feat/x", 1));
    f.json("GET /repos/acme/app/pulls", json!(open));
    let made = forge.create_pr(here(), &req).unwrap();
    assert_eq!(made.url, format!("{}/acme/app/pulls/3", f.base));
    assert!(made.existed);

    f.forget();
    req.base = "gone".into();
    assert!(forge
        .create_pr(here(), &req)
        .unwrap_err()
        .contains("no branch gone"));
    req.base = "main".into();
    req.title = " ".into();
    assert!(forge.create_pr(here(), &req).is_err());
    assert!(f.asked().is_empty(), "asked for one that can't be made");
}

#[test]
fn a_self_signed_certificate_is_said_to_be_that() {
    let cert = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into());
    let ring = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(ring)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key)
        .unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("https://localhost:{}", l.local_addr().unwrap().port());
    let got = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let tls = rustls::ServerConnection::new(Arc::new(config)).unwrap();
        let mut buf = [0; 1024];
        std::io::Read::read(&mut rustls::StreamOwned::new(tls, s), &mut buf).unwrap_or(0)
    });
    let (_dir, i) = app();
    let e = i.connect(GITEA, &at, "", TOKEN).unwrap_err();
    assert!(e.contains("certificate isn\u{2019}t trusted"), "{e}");
    assert_eq!(got.join().unwrap(), 0, "a request was sent all the same");
}
