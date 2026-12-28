//! Where the panel's folder has its pull requests and issues, for the words on screen (#307):
//! "Open on GitHub", or on the Gitea server it is on. Asked off the UI thread, since it runs
//! git; until the answer is there, or when it changes, nothing is named.

use beekumi_i18n::t;
use gpui_kit::*;

use beekumi_core::task_link::TaskSource;
use beekumi_tasks::Place;

use super::ChangesPanel;

/// The answer, and the question it belongs to. An answer stays while the same folder is asked
/// again, so Refresh doesn't make the words blink.
#[derive(Default)]
pub(super) struct Where {
    key: String,
    place: Option<Place>,
}

/// How often Settings → Integrations changed the connections.
pub(super) fn connected(cx: &App) -> u64 {
    cx.try_global::<super::tasks::Connected>()
        .map_or(0, |c| c.0)
}

/// The label of what opens `place`'s page.
fn open_label(place: Option<&Place>) -> SharedString {
    match place {
        None => t!("Open in browser").into(),
        Some(p) if p.source == TaskSource::Github => t!("Open on GitHub").into(),
        Some(p) => t!("Open on {label}", label = p.name).into(),
    }
}

impl ChangesPanel {
    pub(super) fn ensure_place(&mut self, cx: &mut Context<Self>) {
        // Each repository has a place of its own, the folder around them none.
        if self.repos.all() {
            return;
        }
        let key = format!("{}:{}:{}", self.cwd.display(), self.nonce, connected(cx));
        if self.review.place.key == key {
            return;
        }
        self.review.place.key = key.clone();
        let (cwd, reader) = (self.cwd.clone(), self.reader());
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(
                    async move { Some(crate::forge::place(&reader.git().ok()?, &cwd)) },
                )
                .await;
            // Its git can't be run with care: what is asked next says why.
            let found = found.unwrap_or(Place {
                name: "GitHub".into(),
                source: TaskSource::Github,
            });
            let _ = this.update(cx, |this, cx| {
                let at = &mut this.review.place;
                if at.key == key && at.place.as_ref() != Some(&found) {
                    at.place = Some(found);
                    this.ensure_loads(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn place(&self) -> Option<&Place> {
        self.review.place.place.as_ref()
    }

    /// GitHub, or the server's address.
    pub(super) fn place_name(&self) -> &str {
        self.place().map_or("GitHub", |p| &p.name)
    }

    /// The server when it isn't GitHub.
    pub(super) fn gitea(&self) -> Option<&str> {
        let p = self.place()?;
        (p.source == TaskSource::Gitea).then_some(&p.name)
    }

    pub(super) fn open_label(&self) -> SharedString {
        open_label(self.place())
    }

    pub(super) fn asking(&self) -> String {
        match (self.place(), self.gitea()) {
            (None, _) => t!("Asking\u{2026}").into(),
            (_, Some(name)) => t!("Asking {name}…", name = name),
            _ => t!("Asking GitHub\u{2026}").into(),
        }
    }

    pub(super) fn asking_work(&self) -> String {
        match self.gitea() {
            Some(name) => t!("Asking {name} about threads and merging…", name = name),
            None => t!("Asking GitHub about threads and merging\u{2026}").into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{open_label, Place, TaskSource};

    #[test]
    fn a_button_names_where_it_goes() {
        let at = |name: &str, source| Place {
            name: name.into(),
            source,
        };
        assert_eq!(open_label(None), "Open in browser");
        let hub = at("GitHub", TaskSource::Github);
        assert_eq!(open_label(Some(&hub)), "Open on GitHub");
        let own = at("git.acme.test/git", TaskSource::Gitea);
        assert_eq!(open_label(Some(&own)), "Open on git.acme.test/git");
    }
}
