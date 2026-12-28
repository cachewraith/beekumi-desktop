//! Which chats an issue already has (#303), and how much of its checklist is done. An issue is
//! its tracker, its key and its place (repository, workspace, Jira): `#12` of another repository
//! is another issue.

use beekumi_core::task_link::{TaskLink, TaskSource};

use crate::Row;

/// What a chat with an issue is doing, in the order an issue shows its chats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChatState {
    NeedsYou,
    Working,
    Idle,
}

/// A chat started from an issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueChat {
    pub pane: String,
    pub title: String,
    pub link: TaskLink,
    pub state: ChatState,
}

/// The repository, workspace or Jira an issue's page is in.
fn place(source: TaskSource, url: &str) -> Option<String> {
    let two = |rest: &str, kind: usize, word: &str| {
        let parts: Vec<&str> = rest.split('/').collect();
        let place = parts.get(..kind)?;
        let ok = parts.get(kind) == Some(&word) && place.iter().all(|p| !p.is_empty());
        ok.then(|| place.join("/").to_ascii_lowercase())
    };
    match source {
        TaskSource::Github => two(url.strip_prefix("https://github.com/")?, 2, "issues"),
        TaskSource::Linear => two(url.strip_prefix("https://linear.app/")?, 1, "issue"),
        // The whole server, owner and name: a path or port of its own is part of the place.
        TaskSource::Gitea => {
            let (repo, _) = url.rsplit_once("/issues/")?;
            Some(repo.to_ascii_lowercase())
        }
        TaskSource::JiraCloud | TaskSource::JiraServer => {
            url.rsplit_once("/browse/").map(|(base, _)| base.into())
        }
    }
}

/// The repository may have been renamed or moved since: GitHub then gives the new address for the
/// name the folder's remote has, and a chat from before kept the old one.
fn same(r: &Row, link: &TaskLink) -> bool {
    if r.source != link.source || !r.key.eq_ignore_ascii_case(&link.key) {
        return false;
    }
    let Some(theirs) = place(link.source, &link.url) else {
        return false;
    };
    let asked = r.asked.as_ref().map(|a| a.to_ascii_lowercase());
    place(r.source, &r.url).is_some_and(|p| p == theirs || asked == Some(theirs))
}

/// The issue's chats: the one that needs you first, then one at work.
pub fn chats_of<'a>(r: &Row, chats: &'a [IssueChat]) -> Vec<&'a IssueChat> {
    let mut its: Vec<&IssueChat> = chats.iter().filter(|c| same(r, &c.link)).collect();
    its.sort_by_key(|c| c.state);
    its
}

/// The rows with a chat, and the others, each in the order given.
pub fn grouped(rows: Vec<Row>, chats: &[IssueChat]) -> (Vec<Row>, Vec<Row>) {
    rows.into_iter()
        .partition(|r| chats.iter().any(|c| same(r, &c.link)))
}

/// `- [x] words` as done or not; None for any other line.
fn task_item(line: &str) -> Option<bool> {
    let line = line.trim_start();
    let rest = line.strip_prefix(['-', '*', '+']).or_else(|| {
        line.trim_start_matches(|c: char| c.is_ascii_digit())
            .strip_prefix(['.', ')'])
            .filter(|_| line.starts_with(|c: char| c.is_ascii_digit()))
    })?;
    let rest = rest.strip_prefix([' ', '\t'])?.trim_start();
    let (done, words) = match rest.get(..3)? {
        "[ ]" => (false, &rest[3..]),
        "[x]" | "[X]" => (true, &rest[3..]),
        _ => return None,
    };
    (words.starts_with([' ', '\t']) && !words.trim().is_empty()).then_some(done)
}

/// How many of the checklists' items are done, and how many there are; None without any. What
/// stands in a code block is no checklist.
pub fn checklist<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<(usize, usize)> {
    let (mut done, mut all) = (0, 0);
    for text in texts {
        let mut fence: Option<&str> = None;
        for line in text.lines() {
            let start = line.trim_start();
            let mark = ["```", "~~~"].into_iter().find(|m| start.starts_with(m));
            match (fence, mark) {
                (None, Some(m)) => fence = Some(m),
                (Some(open), Some(m)) if open == m => fence = None,
                (None, None) => {
                    if let Some(yes) = task_item(line) {
                        all += 1;
                        done += usize::from(yes);
                    }
                }
                _ => {}
            }
        }
    }
    (all > 0).then_some((done, all))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Stage, Status};

    fn row(source: TaskSource, key: &str, url: &str) -> Row {
        Row {
            source,
            key: key.into(),
            title: "x".into(),
            status: Status {
                name: "Open".into(),
                stage: Stage::Todo,
            },
            who: String::new(),
            own: false,
            asked: None,
            labels: vec![],
            comments: None,
            updated: None,
            url: url.into(),
        }
    }

    fn chat(pane: &str, state: ChatState, of: &Row) -> IssueChat {
        IssueChat {
            pane: pane.into(),
            title: pane.into(),
            link: of.link().unwrap(),
            state,
        }
    }

    #[test]
    fn a_chat_belongs_to_its_issue_in_its_own_place() {
        use TaskSource::*;
        let has = |r: &Row, of: &Row| !chats_of(r, &[chat("a", ChatState::Idle, of)]).is_empty();
        let gh = |repo: &str, n: u32| {
            let url = format!("https://github.com/{repo}/issues/{n}");
            row(Github, &format!("#{n}"), &url)
        };
        assert!(has(&gh("acme/app", 12), &gh("Acme/App", 12)));
        assert!(!has(&gh("acme/app", 12), &gh("acme/other", 12)));
        assert!(!has(&gh("acme/app", 12), &gh("acme/app", 1)));
        let lin = |ws: &str, slug: &str| {
            let url = format!("https://linear.app/{ws}/issue/ENG-1/{slug}");
            row(Linear, "ENG-1", &url)
        };
        // Its title, and so its address, changed since.
        assert!(has(&lin("acme", "new-title"), &lin("acme", "old")));
        assert!(!has(&lin("acme", "x"), &lin("zeta", "x")));
        let jira = |s, base: &str| row(s, "ENG-1", &format!("{base}/browse/ENG-1"));
        let (a, b) = ("https://a.atlassian.net", "https://jira.b.test/jira");
        assert!(has(&jira(JiraServer, b), &jira(JiraServer, b)));
        assert!(!has(&jira(JiraCloud, a), &jira(JiraCloud, b)));
        assert!(!has(&jira(JiraCloud, a), &jira(JiraServer, a)));
        assert!(!has(&jira(JiraCloud, a), &lin("acme", "x")));
        // Without an address nothing says it is the same one.
        assert!(!has(&row(Github, "#12", ""), &gh("acme/app", 12)));
    }

    #[test]
    fn a_renamed_repository_keeps_its_chats() {
        let gh = |repo: &str, n: u32, asked: Option<&str>| Row {
            asked: asked.map(String::from),
            ..row(
                TaskSource::Github,
                &format!("#{n}"),
                &format!("https://github.com/{repo}/issues/{n}"),
            )
        };
        let has = |r: &Row, of: &Row| !chats_of(r, &[chat("a", ChatState::Idle, of)]).is_empty();
        // The remote still says old/app; GitHub answers new/app.
        let now = gh("new/app", 12, Some("Old/App"));
        assert!(has(&now, &gh("old/app", 12, None)));
        assert!(has(&now, &gh("new/app", 12, None)));
        assert!(!has(&now, &gh("old/app", 13, None)));
        // Another repository, also one this folder's remote was on before.
        assert!(!has(&now, &gh("old/other", 12, None)));
        let here = gh("acme/app", 12, Some("acme/app"));
        assert!(!has(&here, &gh("acme/other", 12, None)));
        assert!(!has(&gh("acme/other", 12, Some("acme/other")), &here));
        // The old name alone, without the repository's page, is not enough.
        let bare = Row {
            url: String::new(),
            ..now
        };
        assert!(!has(&bare, &gh("old/app", 12, None)));
    }

    #[test]
    fn the_chat_that_needs_you_comes_first() {
        let r = row(TaskSource::Github, "#1", "https://github.com/a/b/issues/1");
        let other = row(TaskSource::Github, "#2", "https://github.com/a/b/issues/2");
        let chats = [
            chat("idle", ChatState::Idle, &r),
            chat("else", ChatState::NeedsYou, &other),
            chat("work", ChatState::Working, &r),
            chat("need", ChatState::NeedsYou, &r),
            chat("work2", ChatState::Working, &r),
        ];
        let order: Vec<&str> = chats_of(&r, &chats)
            .iter()
            .map(|c| c.pane.as_str())
            .collect();
        assert_eq!(order, ["need", "work", "work2", "idle"]);
    }

    #[test]
    fn issues_with_a_chat_are_a_group_of_their_own() {
        let at = |n: u32| {
            let url = format!("https://github.com/a/b/issues/{n}");
            row(TaskSource::Github, &format!("#{n}"), &url)
        };
        let keys = |rows: &[Row]| rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
        let rows = vec![at(5), at(4), at(3), at(2)];
        let chats = [
            chat("a", ChatState::Idle, &at(2)),
            chat("b", ChatState::Working, &at(4)),
        ];
        let (with, rest) = grouped(rows.clone(), &chats);
        assert_eq!(keys(&with), ["#4", "#2"]);
        assert_eq!(keys(&rest), ["#5", "#3"]);
        assert!(grouped(rows, &[]).0.is_empty());
    }

    #[test]
    fn counts_the_boxes_of_a_checklist() {
        let body = "Do:\n- [x] one\n  * [ ] two\n1. [X] three\n+ [ ] four\n\n```\n- [ ] code\n~~~\n- [x] code\n```\n- [ ] five";
        assert_eq!(checklist([body]), Some((2, 5)));
        assert_eq!(checklist([body, "- [x] more"]), Some((3, 6)));
        for none in [
            "",
            "- one\n- two",
            "[x] no list",
            "-[x] tight",
            "- [x]tight",
            "- [ ] ",
            "- [y] odd",
            "> - [x] quoted",
            "1 [x] no",
            "- [\u{1780}] odd",
        ] {
            assert_eq!(checklist([none]), None, "{none}");
        }
    }
}
