//! The top bar's Git button for a folder that is no repository but has some directly inside
//! (#308): how many of them have changes, and a menu that opens the right panel on one. They
//! were found, not opened: they are asked with [`beekumi_git::careful`], which keeps their own
//! config from starting anything, less often than a pane's own folder.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use beekumi_core::paths::{home_dir, resolve_user_path};
use beekumi_git::{careful, few_at_once, git_status, repos_in, GitCli, GitStatus};
use beekumi_i18n::{t, tn};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::icons::{small, z, Glyph};
use super::sidebar::pal;
use super::tabs::Choice;
use super::{bounds_probe, Shell};
use crate::a11y::A11y as _;

/// Longer than this and a repository counts as unchanged: the button waits for all of them.
const LIMIT: Duration = Duration::from_secs(8);

/// A repository in a folder, by its name; a status with no `repo` when it can't be read.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Inside {
    pub name: String,
    pub status: GitStatus,
}

/// The repositories directly in `folder`, by name.
fn inside(folder: &str) -> Vec<Inside> {
    let dir = resolve_user_path(folder, &home_dir());
    if dir.join(".git").exists() {
        return vec![];
    }
    let git = GitCli {
        timeout: LIMIT,
        ..GitCli::default()
    };
    let all = Mutex::new(vec![]);
    few_at_once(repos_in(&dir), |at| {
        let status = careful(&git, &at.dir).map(|git| git_status(&git, &at.dir));
        if let Ok(mut all) = all.lock() {
            all.push(Inside {
                name: at.name,
                status: status.unwrap_or_default(),
            });
        }
    });
    let mut all = all.into_inner().unwrap_or_default();
    all.sort_by_key(|r: &Inside| r.name.to_lowercase());
    all
}

/// A row of the menu: what it says, what is beside it, and whether it is ticked.
type Row = (String, Option<String>, bool);

/// Its rows: all of them, then each with its branch and how much is changed, those with
/// changes first; and the name each row picks.
fn rows(list: &[Inside]) -> (Vec<Option<String>>, Vec<Row>) {
    let mut names = vec![None];
    let mut items = vec![(t!("All repositories").to_string(), None, false)];
    let (with, without): (Vec<_>, Vec<_>) = list.iter().partition(|r| r.status.changed > 0);
    for r in with.into_iter().chain(without) {
        let branch = r.status.branch.as_deref().unwrap_or(t!("detached"));
        let sub = match r.status.changed {
            _ if !r.status.repo => t!("can\u{2019}t be read").to_string(),
            0 => branch.to_string(),
            n => format!("{} \u{b7} {branch}", t!("{n} changed", n = n)),
        };
        items.push((r.name.clone(), Some(sub), false));
        names.push(Some(r.name.clone()));
    }
    (names, items)
}

impl Shell {
    /// Reads the repositories in those of `folders` that are none themselves.
    pub(super) fn read_inside(&mut self, folders: &[String], cx: &mut Context<Self>) {
        let away = |f: &String| {
            (self.config().workspaces.iter())
                .any(|w| w.machine_id.is_some() && w.panes.iter().any(|p| p.cwd == *f))
        };
        let mut ask: Vec<String> = (folders.iter())
            .filter(|f| self.git_heads.get(f).is_none_or(|g| !g.repo) && !away(f))
            .cloned()
            .collect();
        ask.sort();
        ask.dedup();
        if ask.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    (ask.into_iter())
                        .map(|f| {
                            let list = inside(&f);
                            (f, list)
                        })
                        .collect::<HashMap<_, _>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                for (folder, list) in read {
                    if this.git_inside.get(&folder).as_ref() != Some(&list) {
                        this.git_inside.insert(folder, list);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// `3 repositories · 2`: how many are in the focused pane's folder, and how many of them
    /// have changes. With one, its name and how many files.
    pub(super) fn inside_button(
        &mut self,
        line: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ws = self.config().active();
        let focused = self.focused.as_ref()?;
        let pane = ws.panes.iter().find(|p| &p.id == focused)?;
        let list = self.git_inside.get(&pane.cwd).filter(|l| !l.is_empty())?;
        let pane = pane.id.clone();
        let p = pal(cx);
        let with = list.iter().filter(|r| r.status.changed > 0).count();
        let (label, count, tip) = match &list[..] {
            [only] => {
                let n = only.status.changed;
                let branch = only.status.branch.as_deref().unwrap_or(t!("detached"));
                let tip = format!("{} \u{b7} {branch}", t!("{n} changed", n = n));
                (only.name.clone(), n, tip)
            }
            _ => {
                let all = tn!(list.len(), "{n} repository", "{n} repositories");
                let tip = match with {
                    0 => t!("None of them has changes").to_string(),
                    n => tn!(
                        n,
                        "{n} repository with changes",
                        "{n} repositories with changes"
                    ),
                };
                (all, with, tip)
            }
        };
        let bounds = self.git_bounds.clone();
        let r = crate::tokens::radius(crate::tokens::R2);
        Some(
            div()
                .id("git-button")
                .a11y_button(format!("Git: {label}, {tip}"))
                .occlude()
                .relative()
                .flex_shrink(1.)
                .min_w(px(0.))
                .max_w(z(260.))
                .h(z(if line { 20. } else { 26. }))
                .px(z(if line { 7. } else { 9. }))
                .flex()
                .items_center()
                .gap(z(6.))
                .rounded(r)
                .text_size(z(if line { 12. } else { 13. }))
                .text_color(p.mu)
                .cursor_pointer()
                .child(crate::motion::glow(None, p.tx.opacity(0.06), r))
                .hover(|d| d.text_color(p.tx))
                .tooltip(move |window, cx| crate::tooltip::tip(tip.clone()).build(window, cx))
                .child(bounds_probe(self.git_bounds.clone()))
                .child(small(Glyph::Branch, p.mu, p.bg))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .when(line, |d| d.font_family(crate::fonts::mono()))
                        .child(label),
                )
                .when(count > 0, |d| {
                    let count = format!("\u{b7} {count}");
                    d.child(div().flex_none().text_color(p.warn).child(count))
                })
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    let (names, items) = rows(&list);
                    // One alone needs no choice.
                    if let [only] = &list[..] {
                        return this.show_repo(&pane, Some(only.name.clone()), window, cx);
                    }
                    let at = bounds.borrow().map_or(e.position(), |b| b.bottom_left());
                    let me = cx.entity().downgrade();
                    let pane = pane.clone();
                    let choice = Choice {
                        label: t!("Repository"),
                        items,
                        run: Box::new(move |i, window, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.show_repo(&pane, names[i].clone(), window, cx)
                            });
                        }),
                    };
                    this.offer(choice, at, e.is_keyboard(), cx);
                }))
                .into_any_element(),
        )
    }

    /// The right panel's Changes on one of the repositories, or on all.
    fn show_repo(
        &mut self,
        pane: &str,
        repo: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keep_repo(pane, repo, cx);
        if let Some(panel) = self.show_changes(pane, window, cx) {
            panel.update(cx, |p, cx| p.set_tab(crate::changes::Tab::Changes, cx));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn one(name: &str, changed: usize, branch: Option<&str>) -> Inside {
        Inside {
            name: name.into(),
            status: GitStatus {
                repo: true,
                branch: branch.map(String::from),
                changed,
                ..GitStatus::default()
            },
        }
    }

    #[test]
    fn the_menu_has_those_with_changes_first() {
        let mut broken = one("old", 0, None);
        broken.status = GitStatus::default();
        let (names, items) = rows(&[
            one("api", 0, Some("main")),
            broken,
            one("web", 2, Some("fix/a")),
        ]);
        assert_eq!(
            names,
            [
                None,
                Some("web".into()),
                Some("api".into()),
                Some("old".into())
            ]
        );
        let subs: Vec<_> = items.iter().map(|i| i.1.as_deref()).collect();
        assert_eq!(
            subs,
            [
                None,
                Some("2 changed \u{b7} fix/a"),
                Some("main"),
                Some("can\u{2019}t be read")
            ]
        );
    }

    #[test]
    fn a_folder_that_is_a_repository_has_none_inside() {
        let dir = std::env::temp_dir().join(format!("bk-inside-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("api/.git")).unwrap();
        assert_eq!(inside(&dir.to_string_lossy()).len(), 1);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        assert_eq!(inside(&dir.to_string_lossy()).len(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
