//! When each agent went to work, and which finished with nobody looking (#302): the time on a
//! sidebar card and its Done. The app's, not a window's, so every window says the same; written
//! down as a status changes and not as it is drawn, so a minimized window or the tray misses
//! nothing.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use beekumi_chat::ChatStatus;
use gpui_kit::*;

use super::app_state::AppState;
use super::Shell;

#[derive(Default)]
pub(super) struct Turns {
    /// Each pane's last status, as the sidebar names it.
    last: HashMap<String, &'static str>,
    since: HashMap<String, Instant>,
    done: HashSet<String>,
}

impl Turns {
    /// `pane` is `to` now; `seen`: it can be seen in the window in front.
    fn went(&mut self, pane: &str, to: &'static str, seen: bool, now: Instant) {
        let from = self.last.insert(pane.to_string(), to);
        if from == Some(to) {
            return;
        }
        match (from, to) {
            (Some("idle"), "running") => {
                self.since.insert(pane.to_string(), now);
            }
            // It goes on after an answer it waited for.
            (Some("running" | "approval"), "running" | "approval") => {}
            // Not at work, or already was when first seen: no time is better than a wrong one.
            _ => {
                self.since.remove(pane);
            }
        }
        if to == "idle" && !seen && matches!(from, Some("running" | "background")) {
            self.done.insert(pane.to_string());
        } else {
            self.done.remove(pane);
        }
    }

    /// Done goes from what is `seen` now; whether any did.
    fn look(&mut self, seen: impl Fn(&str) -> bool) -> bool {
        let before = self.done.len();
        self.done.retain(|p| !seen(p));
        self.done.len() != before
    }

    /// The pane is another view's from now on, which says its own state.
    pub(super) fn forget(&mut self, pane: &str) {
        self.last.remove(pane);
        self.since.remove(pane);
        self.done.remove(pane);
    }
}

pub(super) fn chat_word(s: ChatStatus) -> &'static str {
    match s {
        ChatStatus::Running => "running",
        ChatStatus::Background => "background",
        ChatStatus::Approval => "approval",
        ChatStatus::Idle => "idle",
    }
}

/// The host's word for a terminal's state as the sidebar's.
fn host_word(s: &str) -> &'static str {
    match s {
        "running" => "running",
        "blocked" => "approval",
        "exited" => "exited",
        _ => "idle",
    }
}

impl AppState {
    /// Writes `pane`'s status down; whether it changed.
    fn went(&self, pane: &str, to: &'static str) -> bool {
        if self.turns.read().last.get(pane) == Some(&to) {
            return false;
        }
        let seen = self.in_sight(pane);
        self.turns.write().went(pane, to, seen, Instant::now());
        true
    }

    /// What the host says of the terminals; a chat says its own.
    pub(super) fn terminals_went(&self, states: &HashMap<String, String>) {
        for (pane, state) in states {
            if !self.chats.contains_key(pane) {
                self.went(pane, host_word(state));
            }
        }
    }

    /// When the agent in this terminal went to work, if that was seen.
    pub(super) fn at_work_since(&self, pane: &str) -> Option<Instant> {
        self.turns.read().since.get(pane).copied()
    }

    /// It finished and nobody has looked at it since.
    pub(super) fn is_done(&self, pane: &str) -> bool {
        self.turns.read().done.contains(pane)
    }

    fn in_sight(&self, pane: &str) -> bool {
        // No window has an empty id: any of them.
        self.other_in_front("", Some(pane))
    }
}

impl Shell {
    /// Follows a chat's status, also without a window or a frame. Its own events don't say
    /// when a message sent starts a turn.
    pub(super) fn follow_turns(
        &self,
        view: &Entity<crate::chat_view::ChatView>,
        pane: String,
        cx: &mut Context<Self>,
    ) -> Subscription {
        self.went(&pane, chat_word(view.read(cx).status()));
        cx.observe(view, move |this, view, cx| {
            if this.went(&pane, chat_word(view.read(cx).status())) {
                cx.notify();
            }
        })
    }

    /// Done goes from the chats the window in front shows, in every window.
    pub(super) fn see_done(&mut self, cx: &mut Context<Self>) -> bool {
        let any = (self.turns.read().done.iter()).any(|p| self.in_sight(p));
        if any {
            let app = self.app.clone();
            self.turns.write().look(|p| app.in_sight(p));
            app.redraw_others(&cx.entity(), cx);
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use std::time::Duration;

    #[test]
    fn a_turn_is_timed_from_its_own_start() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut t = Turns::default();
        // Already at work when first seen: no time.
        t.went("a", "running", false, at(0));
        assert_eq!(t.since.get("a"), None);
        t.went("a", "idle", false, at(5));
        // No frame in between: only the changes.
        t.went("a", "running", false, at(10));
        t.went("a", "approval", false, at(20));
        t.went("a", "running", false, at(30));
        assert_eq!(t.since["a"], at(10), "an answer doesn't start it over");
        t.went("a", "idle", false, at(40));
        assert_eq!(t.since.get("a"), None);
        t.went("a", "running", false, at(50));
        assert_eq!(t.since["a"], at(50), "the second turn has its own");
        t.went("a", "running", false, at(60));
        assert_eq!(t.since["a"], at(50));
        t.forget("a");
        t.went("a", "running", false, at(70));
        assert_eq!(t.since.get("a"), None);
    }

    #[test]
    fn done_is_one_for_all_windows() {
        // Two windows: in front or not, and the panes each shows.
        let sees = |windows: &[(bool, &str)], pane: &str| {
            windows
                .iter()
                .any(|(front, shows)| *front && *shows == pane)
        };
        let now = Instant::now();
        let mut t = Turns::default();
        let run = |t: &mut Turns, windows: &[(bool, &str)]| {
            t.went("x", "running", sees(windows, "x"), now);
            t.went("x", "idle", sees(windows, "x"), now);
        };
        // A shows it and is in front: B, which lists it too, has nothing to say.
        run(&mut t, &[(true, "x"), (false, "y")]);
        assert!(!t.done.contains("x"));
        // B is in front: Done, until A comes forward with it.
        run(&mut t, &[(false, "x"), (true, "y")]);
        assert!(t.done.contains("x"));
        assert!(!t.look(|p| sees(&[(false, "x"), (true, "y")], p)));
        assert!(t.done.contains("x"));
        assert!(t.look(|p| sees(&[(true, "x"), (false, "y")], p)));
        assert!(!t.done.contains("x"));
        // No window at all (the tray); a new turn takes it back too.
        run(&mut t, &[]);
        assert!(t.done.contains("x"));
        t.went("x", "running", false, now);
        assert!(!t.done.contains("x"));
    }

    #[test]
    fn only_the_end_of_work_is_done() {
        let now = Instant::now();
        for (from, done) in [
            ("running", true),
            ("background", true),
            ("approval", false),
            ("exited", false),
        ] {
            let mut t = Turns::default();
            t.went("x", from, false, now);
            t.went("x", "idle", false, now);
            assert_eq!(t.done.contains("x"), done, "{from}");
        }
        let mut t = Turns::default();
        t.went("x", "idle", false, now);
        assert!(!t.done.contains("x"), "the app started");
        t.went("x", "running", false, now);
        t.went("x", "exited", false, now);
        assert!(!t.done.contains("x"));
        assert_eq!(host_word("blocked"), "approval");
    }
}
