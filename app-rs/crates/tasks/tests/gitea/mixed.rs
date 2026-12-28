//! One folder with a repository on GitHub, one on a Gitea, one without a remote (#308): with real
//! git, each is asked where its own remote says. They are read with the careful git the app has
//! for repositories it found; what that one starts and doesn't is tested in crates/git.

use std::path::PathBuf;

use beekumi_git::{careful, repos_in, GitCli, PrRequest};
use beekumi_tasks::{issues_of, Filter, Github, Query};

use super::issues::issue;
use super::pulls::{server, SHA};
use super::*;

/// Git and `gh` as one kind of runner.
type Run<'a> = Box<dyn Fn(&[&str], &Path, bool) -> Result<String, GitError> + Send + 'a>;

const GH_PR: &str = r#"{"number":4,"state":"OPEN","headRefName":"feat/x","baseRefName":"main",
    "url":"https://github.com/acme/one/pull/4"}"#;

/// A git that knows nothing of this computer's user.
fn alone(dir: &Path) -> GitCli {
    let config = dir.join("no-config");
    std::fs::write(&config, "").unwrap();
    let env = [
        ("GIT_AUTHOR_NAME", "t"),
        ("GIT_AUTHOR_EMAIL", "t@t"),
        ("GIT_COMMITTER_NAME", "t"),
        ("GIT_COMMITTER_EMAIL", "t@t"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", config.to_str().unwrap()),
    ];
    GitCli {
        env: env.map(|(k, v)| (k.into(), v.into())).to_vec(),
        ..GitCli::default()
    }
}

/// `<folder>/<name>` on `feat/x`, all of it on `origin`, which has `main` too.
fn repo(git: &GitCli, folder: &Path, name: &str, url: Option<&str>) -> PathBuf {
    let dir = folder.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| git.run(args, &dir, true).unwrap();
    run(&["init", "-q", "-b", "feat/x"]);
    run(&["commit", "-q", "--allow-empty", "-m", "Fix the login"]);
    if let Some(url) = url {
        run(&["remote", "add", "origin", url]);
        run(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        run(&["update-ref", "refs/remotes/origin/feat/x", "HEAD"]);
        run(&["config", "branch.feat/x.remote", "origin"]);
        run(&["config", "branch.feat/x.merge", "refs/heads/feat/x"]);
    }
    dir
}

#[test]
fn every_repository_of_a_folder_is_asked_where_it_is() {
    let (_dir, i, f) = server("/git");
    let tmp = tempfile::tempdir().unwrap();
    let git = alone(tmp.path());
    let folder = tmp.path().join("work");
    let gitea = format!("{}/acme/app.git", f.base);
    repo(
        &git,
        &folder,
        "one",
        Some("https://github.com/acme/one.git"),
    );
    repo(&git, &folder, "two", Some(&gitea));
    repo(&git, &folder, "three", None);

    let gh_in: std::sync::Mutex<Vec<String>> = Default::default();
    let gh = |args: &[&str], cwd: &Path, _: bool| -> Result<String, GitError> {
        let name = cwd.file_name().unwrap().to_string_lossy().into_owned();
        gh_in.lock().unwrap().push(name);
        Ok(match args[..2] {
            ["pr", "view"] => GH_PR,
            ["pr", "create"] => "https://github.com/acme/one/pull/5\n",
            ["api", _] => {
                r#"[{"number":1,"title":"On GitHub","author":{"login":"ann"},
                "url":"https://github.com/acme/one/issues/1"}]"#
            }
            _ => "",
        }
        .into())
    };
    f.json("GET /repos/acme/app/issues", json!([issue(7, "ann")]));
    let mut made = super::pulls::pr();
    made["number"] = 8.into();
    f.answer("POST /repos/acme/app/pulls", 201, made);

    let q = Query {
        filter: Filter::Open,
        mine: false,
        text: String::new(),
        scope: None,
    };
    let req = PrRequest {
        title: "Fix the login".into(),
        body: String::new(),
        base: "main".into(),
        draft: false,
    };
    let found = repos_in(&folder);
    let names: Vec<&str> = found.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["one", "three", "two"]);
    let ask = |name: &str| {
        let at = &found.iter().find(|r| r.name == name).unwrap().dir;
        let quiet = careful(&git, at).unwrap();
        let forge = |git: &GitCli| {
            let gh = GhForge::new(git.clone(), gh, gh);
            forge_of(&i, git.clone(), gh, at).unwrap()
        };
        let git_here: Run = Box::new(|a, d, s| quiet.run(a, d, s));
        let hub = Github::here(git_here, Box::new(gh), at);
        let issues = issues_of(&i, &quiet, hub, at)
            .and_then(|(p, t)| t.list(&q).map_err(|e| e.say_as(p.source, &p.name)))
            .map(|rows| rows.iter().map(|r| (r.source, r.url.clone())).collect());
        let reads = forge(&quiet);
        Asked {
            place: new_place(&i, &quiet, at).name,
            issues,
            pr: reads.pr_view(at).map(|l| l.pr.map(|p| p.url)),
            draft: reads.pr_draft(at).map(|d| (d.gh, d.title, d.bases)),
            // Pushing is the user's click, and their own git's work.
            made: forge(&git).create_pr(at, &req).map(|c| c.url),
        }
    };

    let one = ask("one");
    let hub = "https://github.com/acme/one";
    let form = (
        GhState::Ready,
        "Fix the login".to_string(),
        vec!["main".to_string()],
    );
    assert_eq!(one.place, "GitHub");
    assert_eq!(
        one.issues,
        Ok(vec![(TaskSource::Github, format!("{hub}/issues/1"))])
    );
    assert_eq!(one.pr, Ok(Some(format!("{hub}/pull/4"))));
    assert_eq!(one.draft, Ok(form.clone()));
    assert_eq!(one.made, Ok(format!("{hub}/pull/5")));
    assert!(f.asked().is_empty(), "the Gitea heard of it");
    assert!(gh_in.lock().unwrap().iter().all(|d| d == "one"));
    gh_in.lock().unwrap().clear();

    let two = ask("two");
    let app = format!("{}/acme/app", f.base);
    assert_eq!(two.place, format!("{}/git", f.at()));
    assert_eq!(two.issues, Ok(vec![(GITEA, format!("{app}/issues/7"))]));
    assert_eq!(two.pr, Ok(Some(format!("{app}/pulls/7"))));
    assert_eq!(two.draft, Ok(form));
    assert_eq!(two.made, Ok(format!("{app}/pulls/8")));
    assert!(f.log().iter().any(|l| l.contains(SHA)), "its checks");

    f.forget();
    let three = ask("three");
    let none = "This repository has no remote.".to_string();
    assert_eq!(three.issues, Err(format!("GitHub: {none}")));
    assert_eq!(
        (three.pr, three.draft),
        (Err(none.clone()), Err(none.clone()))
    );
    assert_eq!(three.made, Err(none));
    assert!(f.asked().is_empty());
    assert!(gh_in.lock().unwrap().is_empty(), "no other one's page");

    // A server in trouble is that repository's alone.
    f.answer("GET /repos/acme/app/issues", 502, json!({}));
    assert!(ask("two").issues.unwrap_err().contains(f.at()));
    assert!(ask("one").issues.is_ok());
}

#[derive(Debug)]
struct Asked {
    place: String,
    issues: Result<Vec<(TaskSource, String)>, String>,
    pr: Result<Option<String>, String>,
    draft: Result<(GhState, String, Vec<String>), String>,
    made: Result<String, String>,
}
