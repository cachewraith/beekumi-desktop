//! What the window knows of a chat when another chat of its project, or the command line, reads it
//! (#298, #283). Looking is all this does: no view is made for a chat that has none, so no CLI
//! starts, and nothing is marked read.

use std::collections::HashMap;

use beekumi_chat::said::lean;
use beekumi_chat::{peers, ChatItem};
use beekumi_core::agent_tools::{access, chats, ToolReply};
use beekumi_core::config::Config;
use beekumi_core::paths::{current_user_data_dir, home_dir};
use gpui_kit::*;

use super::Shell;

const CLOSED: &str = "Refused: this pane is closed in Beekumi.";

struct InWindow<'a> {
    shell: &'a Shell,
    /// Its saved last turns, by pane.
    active: HashMap<&'a str, i64>,
    cx: &'a App,
}

impl peers::Now for InWindow<'_> {
    fn state(&self, pane: &str) -> &'static str {
        match self.shell.pane_status(pane) {
            Some("running" | "starting") => "working",
            Some("approval" | "login") => "waiting",
            _ => "idle",
        }
    }

    fn used_at(&self, pane: &str) -> Option<i64> {
        self.active.get(pane).copied()
    }

    fn items(&self, pane: &str, steps: bool) -> Option<Vec<ChatItem>> {
        self.shell.open_items(pane, steps, self.cx)
    }

    fn writing(&self, pane: &str) -> Option<String> {
        let view = self.shell.chats.get(pane)?.read(self.cx);
        match view.items().last() {
            Some(ChatItem::Assistant { id, .. }) if view.is_busy() => Some(id.clone()),
            _ => None,
        }
    }
}

/// How an agent's shell calls this program, as a team's brief says it.
pub(crate) fn own_command() -> &'static str {
    static COMMAND: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    COMMAND.get_or_init(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        let path = std::env::var_os("PATH");
        super::coordinator::command_name(path.as_deref(), &exe, cfg!(windows))
    })
}

/// The pane may use the chats tools, as `config` is now.
fn allowed<'a>(config: &'a Config, pane: &str) -> Result<access::Caller<'a>, String> {
    let caller = access::caller(config, pane).ok_or(CLOSED)?;
    match access::refused(&access::sets_on(caller.project), chats::SET.id) {
        Some(why) => Err(why),
        None => Ok(caller),
    }
}

impl Shell {
    /// What an open chat said, to be read on another thread; None for one not shown since the
    /// app started.
    pub(super) fn open_items(&self, pane: &str, steps: bool, cx: &App) -> Option<Vec<ChatItem>> {
        let view = self.chats.get(pane)?;
        Some(lean(view.read(cx).items(), steps))
    }

    /// A `chats` tool call of `pane`, read off the UI thread.
    pub(super) fn chats_call(
        &self,
        pane: &str,
        action: chats::Action,
        cx: &mut Context<Self>,
    ) -> Result<Task<ToolReply>, String> {
        let caller = allowed(self.config(), pane)?;
        let project = caller.project.id.clone();
        let mine = caller.project.panes.iter();
        let now = InWindow {
            shell: self,
            active: mine
                .filter_map(|p| Some((p.id.as_str(), self.chat_active_at(p)?)))
                .collect(),
            cx,
        };
        let job = peers::ask(self.config(), &caller, action, &now, &home_dir());
        let read =
            cx.background_spawn(async move { job.run(&current_user_data_dir().join("chats")) });
        let pane = pane.to_string();
        Ok(cx.spawn(async move |this, cx| {
            let reply = read.await;
            // Switched off, closed or moved to another project while it was read: it gets nothing.
            let still = this.update(cx, |this, _| {
                let caller = allowed(this.config(), &pane)?;
                match caller.project.id == project {
                    true => Ok(()),
                    false => Err(CLOSED.to_string()),
                }
            });
            match still.unwrap_or_else(|_| Err(CLOSED.into())) {
                Ok(()) => reply,
                Err(why) => ToolReply::fail(why),
            }
        }))
    }

    /// "Read chat …" clicked, or a chat's chip: the chat `id` names for `pane`, when it is one
    /// of the same project's. A closed one comes back from History.
    pub(super) fn open_peer(
        &mut self,
        pane: &str,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = access::caller(self.config(), pane).and_then(|caller| {
            let peers = chats::peers(self.config(), &caller);
            let peer = chats::find(&peers, id)?;
            Some((caller.project.id.clone(), peer.views[0].clone()))
        });
        if let Some((ws, chat)) = found {
            self.reveal_chat(&ws, &chat, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::allowed;
    use beekumi_core::agent_tools::chats::switch;
    use beekumi_core::config::{parse_config, CONFIG_VERSION};
    use core::prelude::v1::test;
    use serde_json::json;

    #[test]
    fn a_call_is_refused_unless_its_own_project_has_the_switch_on() {
        let pane = |id: &str| json!({ "id": id, "title": id, "cwd": "/p", "accountId": null, "args": [], "shell": false, "resume": false, "view": "chat" });
        let ws = |id: &str, on: bool, chat: &str| json!({ "id": id, "name": id, "layout": null, "folder": "/p", "chatsRead": on, "panes": [pane(chat)] });
        let mut c = parse_config(
            &json!({ "version": CONFIG_VERSION, "accounts": [], "activeWorkspace": "a",
                "workspaces": [ws("a", true, "p-1"), ws("b", false, "p-2")] }),
            true,
        )
        .unwrap();
        let why = |c: &_, id: &str| allowed(c, id).map(|_| ()).err();
        assert_eq!(why(&c, "p-1"), None);
        // Its side chat stands for it.
        assert_eq!(why(&c, "p-1-side"), None);
        let off = why(&c, "p-2").unwrap();
        assert!(off.contains("Let chats read each other"), "{off}");
        assert!(why(&c, "p-3").unwrap().contains("closed"));
        // At once, also for a chat that already runs.
        switch(&mut c.workspaces[0], false);
        assert!(why(&c, "p-1").is_some());
        switch(&mut c.workspaces[0], true);
        c.workspaces[0].machine_id = Some("m".into());
        assert!(why(&c, "p-1").is_some());
    }
}
