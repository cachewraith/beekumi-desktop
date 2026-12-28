//! The app's door to project memory (`beekumi_core::memory`): load and save a folder's
//! notes in this user-data dir, and a generation every save bumps, so chats and the project
//! page see a change made elsewhere without reading the file every frame.

use beekumi_i18n::t;
use std::sync::atomic::{AtomicU64, Ordering};

use beekumi_core::memory::{self, ProjectMemory};
use beekumi_core::paths::{current_user_data_dir, home_dir};

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Bumped by every save: a view that saw an older one reads again.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn home() -> String {
    home_dir().to_string_lossy().into_owned()
}

/// A folder's memory (empty when it has none).
pub fn load(folder: &str) -> ProjectMemory {
    memory::load(&current_user_data_dir(), folder, &home())
}

/// Saves a folder's memory; the error is a sentence for the UI.
pub fn save(m: &ProjectMemory) -> Result<(), String> {
    let r = memory::save(&current_user_data_dir(), m, &home())
        .map_err(|e| t!("Could not save memory: {e}", e = e));
    GENERATION.fetch_add(1, Ordering::Relaxed);
    r
}

/// Loads, changes and saves a folder's memory in one go.
pub fn change<R>(
    folder: &str,
    f: impl FnOnce(&mut ProjectMemory) -> Result<R, String>,
) -> Result<R, String> {
    let mut m = load(folder);
    let r = f(&mut m)?;
    save(&m)?;
    Ok(r)
}

/// What a new chat is told at its start, and for claude the file holding it: the folder's notes
/// (Settings → Chat: project memory) and one line on the pictures the chat draws (#309: Diagrams
/// in answers). No file without notes: the line alone is short enough to be an argument.
pub fn for_start(folder: &str, memory: bool, diagrams: bool) -> (Option<String>, Option<String>) {
    let line = diagrams.then_some(beekumi_diagrams::TOLD);
    let m = if memory {
        load(folder)
    } else {
        ProjectMemory::new(folder)
    };
    let Some(block) = m.prompt_block() else {
        return (line.map(str::to_string), None);
    };
    let after = line.map(|l| format!("\n\n{l}")).unwrap_or_default();
    let file = memory::write_prompt_file(&current_user_data_dir(), &m, &home(), &after)
        .ok()
        .flatten()
        .map(|p| p.to_string_lossy().into_owned());
    (Some(block + &after), file)
}

/// Today, `YYYY-MM-DD`, for a new note.
pub fn today() -> String {
    beekumi_usage::model::day_key(beekumi_usage::now_ms())
}
