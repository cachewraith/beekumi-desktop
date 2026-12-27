//! The agent tools (#281) at a CLI's start: every pane's process gets its key, and when its
//! project has a tool set on, the arguments that give its CLI the `beekumi mcp` server
//! (`core::agent_tools::register`). Read at each start, so a restarted chat, or one continued
//! under another account or CLI, has them as its project says now.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

use beekumi_chat::ChatLaunch;
use beekumi_core::agent_cli::AgentCli;
use beekumi_core::agent_tools::chats::{by_project, Peer};
use beekumi_core::agent_tools::{access, chats, key, register, KEY_VAR, PANE_VAR};
use beekumi_core::chats::shown_id;
use beekumi_core::config::{pane_owner, Config, Pane, Workspace};
use beekumi_core::paths::current_user_data_dir;

/// Panes whose project has a tool set on, as last saved.
static ON: RwLock<Option<HashSet<String>>> = RwLock::new(None);

/// The projects' chats, by project id, and the projects where they may read each other (#298):
/// what a message box offers and a step names. Whether a chat may read is asked of the config at
/// each call, not here.
struct Projects {
    chats: HashMap<String, Vec<Peer>>,
    reading: HashSet<String>,
}
static PROJECTS: RwLock<Option<Projects>> = RwLock::new(None);

pub fn keep(config: &Config) {
    let on = config
        .workspaces
        .iter()
        .flat_map(|w| w.panes.iter().map(move |p| (w, p)))
        .filter(|(w, p)| !access::sets_on(w).is_empty() || computer_on(config, w, p))
        .flat_map(|(_, p)| [p.id.clone(), shown_id(config, p)])
        .collect();
    *ON.write().unwrap() = Some(on);
    let reads = |w: &&Workspace| access::sets_on(w).contains(&chats::SET.id);
    *PROJECTS.write().unwrap() = Some(Projects {
        chats: by_project(config),
        reading: (config.workspaces.iter().filter(reads))
            .map(|w| w.id.clone())
            .collect(),
    });
}

/// The chat `id` names in the project.
pub fn chat_in(project: &str, id: &str) -> Option<Peer> {
    let all = PROJECTS.read().unwrap();
    chats::find(all.as_ref()?.chats.get(project)?, id).cloned()
}

/// The other chats `pane` may read: none while its project's switch is off.
pub fn readable_from(project: &str, pane: &str) -> Vec<Peer> {
    let all = PROJECTS.read().unwrap();
    let on = all.as_ref().filter(|a| a.reading.contains(project));
    let of = |p: &&Peer| p.readable() && !p.answers_to(pane_owner(pane));
    let list = on.and_then(|a| a.chats.get(project)).into_iter().flatten();
    list.filter(of).cloned().collect()
}

/// Computer use (#289) is switched on, for a chat here, on a system it works on.
pub fn computer_on(config: &Config, project: &Workspace, pane: &Pane) -> bool {
    access::computer_on(config, project, pane) && beekumi_computer::support::here().is_ok()
}

fn is_on(pane_id: &str) -> bool {
    let on = ON.read().unwrap();
    on.as_ref().is_some_and(|s| s.contains(pane_owner(pane_id)))
}

/// The secret the panes' keys come from; None when it can't be kept (then no pane has a key).
pub fn secret() -> Option<&'static [u8; 32]> {
    static SECRET: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    SECRET
        .get_or_init(|| {
            key::secret(&current_user_data_dir())
                .inspect_err(|e| eprintln!("[beekumi] agent tools: {e}"))
                .ok()
        })
        .as_ref()
}

/// What a pane's process starts with: its key, and its CLI's arguments for the MCP server
/// (none for a shell, a CLI that has no such argument, or a project with the tools off).
pub fn for_start(cli: Option<AgentCli>, pane_id: &str) -> (Option<String>, Vec<String>) {
    let key = secret().map(|s| key::pane_key(s, pane_id));
    let args = cli
        .filter(|_| key.is_some() && is_on(pane_id))
        .and_then(|cli| {
            let exe = server_exe();
            let file = register::config_file(&current_user_data_dir(), &exe).ok()?;
            Some(register::args(cli, &exe, &file))
        })
        .unwrap_or_default();
    (key, args)
}

fn server_exe() -> PathBuf {
    register::server_exe(
        &std::env::current_exe().unwrap_or_default(),
        std::env::var("APPIMAGE").ok().as_deref(),
    )
}

/// The same for a chat (or a side chat): its pane is the one its environment names.
pub fn attach(launch: &mut ChatLaunch, cli: AgentCli) {
    let Some(pane) = launch.env.get(PANE_VAR).cloned() else {
        return;
    };
    let (key, args) = for_start(Some(cli), &pane);
    launch.args.extend(args);
    give_key(&mut launch.env, key);
}

pub fn give_key(env: &mut BTreeMap<String, String>, key: Option<String>) {
    if let Some(key) = key {
        env.insert(KEY_VAR.into(), key);
    }
}
