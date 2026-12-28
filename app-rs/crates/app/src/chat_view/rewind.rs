//! Rewind (#195, #170 in the Tauri app: `RewindDialog.tsx`, `lib/rewind.ts`, the store's
//! `chatRewind`, desktop-rs `ipc/chat/checkpoints.rs`): a checkpoint of the files is taken
//! before each message goes (`refs/wraithgrid/checkpoints/<pane>/<message>`), its end marked
//! when the turn ends; "Rewind to here" on a message puts the files back, carries the
//! conversation on from there in a new session, or both. The git work runs on one worker
//! thread, in order, off the UI thread. In a folder with repositories inside (#308) all of them
//! go back together, and each is named.

use crate::tokens::cpx;
use beekumi_i18n::{mark, t, tn, tr};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use beekumi_chat::{now_ms, ChatItem, ChatThread, ItemLevel};
use beekumi_git::{
    mark_folder_end, preview_folder, rewind_folder, snapshot_folder, stays_text, FileChange,
    FolderPlan, FolderRewound, GitCli, RewindFile, Unavailable,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{ChatView, ChatViewEvent};
use crate::a11y::A11y as _;

pub const REWIND_SEED_HEADER: &str = "Earlier in this conversation (it was rewound to this point, and files may have been restored to how they were then):\n\n";

const NOT_GIT: &str =
    mark!("This folder isn\u{2019}t a git repository, so its files can\u{2019}t be rewound. The conversation can.");
const MISSING: &str = mark!(
    "There is no checkpoint for this message: it was sent before checkpoints, or too long ago."
);
const BUSY: &str = mark!("Wait for the turn to end, or stop it first.");

/// Code only: files back, conversation kept. Both: files back, conversation forked there.
/// Chat only: files kept, conversation forked there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Code,
    Both,
    Chat,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Code, Mode::Both, Mode::Chat];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Code => t!("Code only"),
            Mode::Both => t!("Code and chat"),
            Mode::Chat => t!("Chat only"),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Mode::Code => {
                t!("Put the files back as they were before this message; the conversation stays.")
            }
            Mode::Both => t!("Put the files back and carry on from this message in a new session."),
            Mode::Chat => t!("Keep the files; carry on from this message in a new session."),
        }
    }

    pub fn files(self) -> bool {
        self != Mode::Chat
    }

    pub fn chat(self) -> bool {
        self != Mode::Code
    }
}

/// "3 files" or "No files changed since this message".
pub fn files_summary(files: &[RewindFile]) -> String {
    if files.is_empty() {
        t!("No files changed since this message").into()
    } else {
        tn!(files.len(), "{n} file", "{n} files")
    }
}

/// The line across the chat where a rewound conversation goes on.
pub fn rewind_divider(mode: Mode, files: usize, time: &str) -> String {
    let what = if mode == Mode::Chat {
        t!("Rewound the chat").to_string()
    } else {
        tn!(
            files,
            "Rewound the chat and {n} file",
            "Rewound the chat and {n} files"
        )
    };
    t!("{what} · new session · {time}", what = what, time = time)
}

/// The note a code-only rewind leaves in the chat.
pub fn code_rewind_notice(text: &str, files: usize) -> String {
    let short = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let quote = if short.chars().count() > 60 {
        format!("{}…", short.chars().take(57).collect::<String>())
    } else {
        short
    };
    if files > 0 {
        tn!(
            files,
            "Rewound {n} file to before “{quote}”",
            "Rewound {n} files to before “{quote}”",
            quote = quote
        )
    } else {
        t!(
            "No files to rewind: they are as they were before “{quote}”",
            quote = quote
        )
    }
}

/// `text`, and which repositories it is about where there are several.
fn in_repos(text: String, repos: &[impl AsRef<str>]) -> String {
    if repos.is_empty() {
        return text;
    }
    let names: Vec<&str> = repos.iter().map(AsRef::as_ref).collect();
    format!("{text} \u{b7} {}", names.join(", "))
}

/// What to say of a rewind that not every repository finished; None: they all did.
fn unfinished(done: &FolderRewound) -> Option<String> {
    if done.failed.is_empty() {
        return None;
    }
    let failed = stays_text(&done.failed);
    let mut lines = vec![t!("The rewind is not finished.").to_string()];
    if !done.done.is_empty() {
        let repos = done.done.join(", ");
        lines.push(t!("Rewound: {repos}", repos = repos));
    }
    lines.push(t!("Not finished in {failed}", failed = failed));
    lines.push(t!("Rewind again to go on there. The conversation is as it was.").into());
    Some(lines.join("\n"))
}

fn unavailable(e: Unavailable) -> String {
    match e {
        Unavailable::NotGit => tr(NOT_GIT).into(),
        Unavailable::Missing => tr(MISSING).into(),
        Unavailable::Failed(e) => e,
    }
}

// ---- The worker ---------------------------------------------------------------------------

type Job = Box<dyn FnOnce(&GitCli) + Send>;

/// A file's path in the code font, and (`.out`) " · changed outside the agent" running on
/// after it in the UI font and `--warn`, wrapping with it (`::after`).
fn path_line(path: &str, out: bool, color: Hsla, warn: Hsla, cx: &App) -> StyledText {
    let note = format!(" {}", t!("· changed outside the agent"));
    let mono = font(crate::terminal::mono(cx));
    let ui = font(crate::fonts::ui());
    let run = |len: usize, font: Font, color: Hsla| TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut runs = vec![run(path.len(), mono, color)];
    if out {
        runs.push(run(note.len(), ui, warn));
    }
    StyledText::new(if out {
        format!("{path}{note}")
    } else {
        path.to_string()
    })
    .with_runs(runs)
}

/// One thread for all checkpoint work, so a message's checkpoint is taken before the next one's
/// and a rewind never races a snapshot.
fn worker() -> &'static Mutex<mpsc::Sender<Job>> {
    static W: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    W.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("wg-checkpoints".into())
            .spawn(move || {
                let git = GitCli {
                    slow_timeout: Duration::from_secs(60),
                    ..GitCli::default()
                };
                for job in rx {
                    job(&git);
                }
            })
            .expect("checkpoint thread");
        Mutex::new(tx)
    })
}

/// Runs `f` on the worker, its answer not awaited.
pub fn run_later(f: impl FnOnce(&GitCli) + Send + 'static) {
    let _ = worker().lock().unwrap().send(Box::new(f));
}

/// Runs `f` on the worker; its answer when done.
pub fn queue<T: Send + 'static>(
    f: impl FnOnce(&GitCli) -> T + Send + 'static,
) -> futures::channel::oneshot::Receiver<T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    let job: Job = Box::new(move |git| {
        let _ = tx.send(f(git));
    });
    let _ = worker().lock().unwrap().send(job);
    rx
}

// ---- The dialog ---------------------------------------------------------------------------

/// The open "Rewind to here" dialog.
pub(super) struct RewindBox {
    pub item: String,
    pub text: String,
    pub mode: Mode,
    /// None while read; the checkpoint's plan, or why there is none.
    pub preview: Option<Result<FolderPlan, String>>,
    pub busy: bool,
    pub error: Option<String>,
    /// The dialog's keyboard: it takes focus when it opens, Esc closes it.
    pub focus: FocusHandle,
}

impl ChatView {
    /// Before a message goes: a checkpoint of the files, keyed by its id. Awaited before
    /// sending, so the agent never changes a file first.
    pub(super) fn checkpoint(&self, id: &str) -> futures::channel::oneshot::Receiver<()> {
        let (cwd, pane, turn) = (self.setup.cwd.clone(), self.pane_id.clone(), id.to_string());
        queue(move |git| {
            let _ = snapshot_folder(git, &cwd, &pane, &turn);
        })
    }

    /// A turn ended: what changed after this belongs to no turn of the agent.
    pub(super) fn turn_ended(&self) {
        let Some(turn) = self.last_user_id() else {
            return;
        };
        let (cwd, pane) = (self.setup.cwd.clone(), self.pane_id.clone());
        run_later(move |git| {
            let _ = mark_folder_end(git, &cwd, &pane, &turn);
        });
    }

    fn last_user_id(&self) -> Option<String> {
        self.thread.items.iter().rev().find_map(|it| match it {
            ChatItem::User { id, .. } => Some(id.clone()),
            _ => None,
        })
    }

    /// "Rewind to here" on a message: the dialog, its checkpoint read meanwhile.
    pub(super) fn open_rewind(
        &mut self,
        item: String,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Code only to start with, as in 2.16 (`useState<RewindMode>('code')`).
        self.rw = Some(RewindBox {
            item: item.clone(),
            text,
            mode: Mode::Code,
            preview: None,
            busy: false,
            error: None,
            focus,
        });
        self.read_rewind(item, cx);
    }

    /// Reads the open dialog's checkpoint.
    fn read_rewind(&self, item: String, cx: &mut Context<Self>) {
        let (cwd, pane) = (self.setup.cwd.clone(), self.pane_id.clone());
        let read = queue(move |git| preview_folder(git, &cwd, &pane, &item).map_err(unavailable));
        cx.spawn(async move |this, cx| {
            if let Ok(plan) = read.await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(rw) = this.rw.as_mut() {
                        // Without a checkpoint only the conversation can go back.
                        if plan.is_err() {
                            rw.mode = Mode::Chat;
                        }
                        rw.preview = Some(plan);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// What the chosen mode can't do now, or None.
    fn rewind_blocked(&self, rw: &RewindBox) -> Option<String> {
        if self.thread.busy {
            return Some(tr(BUSY).into());
        }
        if !rw.mode.files() {
            return None;
        }
        match &rw.preview {
            None => Some(t!("Reading the checkpoint…").into()),
            Some(Err(e)) => Some(e.clone()),
            Some(Ok(_)) => None,
        }
    }

    /// The Rewind button (`chatRewind`).
    fn do_rewind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rw) = self.rw.as_mut() else {
            return;
        };
        if rw.busy {
            return;
        }
        rw.busy = true;
        rw.error = None;
        let (mode, item, text) = (rw.mode, rw.item.clone(), rw.text.clone());
        let plan = rw.preview.clone().and_then(Result::ok);
        if !self
            .thread
            .items
            .iter()
            .any(|it| matches!(it, ChatItem::User { id, .. } if *id == item))
        {
            rw.busy = false;
            rw.error = Some(t!("That message is no longer in this chat.").into());
            return cx.notify();
        }
        cx.notify();
        let (cwd, pane) = (self.setup.cwd.clone(), self.pane_id.clone());
        let last = self.last_user_id();
        let plan = plan.filter(|_| mode.files());
        let files = plan.map(|plan| {
            let item = item.clone();
            queue(move |git| {
                rewind_folder(git, &cwd, &pane, &item, &plan, last.as_deref()).map_err(unavailable)
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = match files {
                Some(job) => match job.await {
                    Ok(Ok(done)) => done,
                    Ok(Err(e)) => {
                        let _ = this.update(cx, |this, cx| {
                            if let Some(rw) = this.rw.as_mut() {
                                rw.busy = false;
                                rw.error = Some(e);
                            }
                            cx.notify();
                        });
                        return;
                    }
                    Err(_) => return,
                },
                None => FolderRewound::default(),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                // Some went back and some did not: that stays in the chat too, however the
                // dialog is closed, and the conversation doesn't go anywhere.
                if let Some(why) = unfinished(&done) {
                    // No error of the turn: those hold back the waiting messages.
                    this.add_notice(ItemLevel::Info, &why, cx);
                    if let Some(rw) = this.rw.as_mut() {
                        rw.busy = false;
                        rw.error = Some(why);
                        rw.preview = None;
                        this.read_rewind(item, cx);
                    }
                    return cx.notify();
                }
                this.rw = None;
                if mode == Mode::Code {
                    let note = code_rewind_notice(&text, done.files.len());
                    this.add_notice(ItemLevel::Info, &in_repos(note, &done.done), cx);
                } else {
                    this.rewind_chat(&item, &text, mode, &done, window, cx);
                }
            });
        })
        .detach();
    }

    /// The conversation goes back to before `item` (`rewindThread`): later items leave, a new
    /// session starts that hears the earlier ones first, and the message is back in the box.
    fn rewind_chat(
        &mut self,
        item: &str,
        text: &str,
        mode: Mode,
        done: &FolderRewound,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.thread.items.iter().position(|it| it.id() == item) else {
            return;
        };
        self.end_cli();
        self.halt.cancel();
        self.waiting.hold();
        let seed = super::fork::seed(&self.thread.items[..at], REWIND_SEED_HEADER);
        let mut thread = ChatThread {
            items: self.thread.items[..at].to_vec(),
            seq: self.thread.seq,
            model: self.thread.model.clone(),
            models: self.thread.models.clone(),
            image_paths: self.thread.image_paths.clone(),
            ..ChatThread::default()
        };
        thread.restored = self.thread.restored.min(at);
        let time = beekumi_usage::format::local_hhmm(now_ms());
        let line = rewind_divider(mode, done.files.len(), &time);
        thread.add_notice(ItemLevel::Divider, &in_repos(line, &done.done));
        self.thread = thread;
        self.seed = (!seed.is_empty()).then_some(seed);
        self.setup.session_id = None;
        self.access = Default::default();
        self.exit = None;
        self.error = None;
        self.markdown.clear();
        self.turn_files.clear();
        self.set_box(text.to_string(), None, window, cx);
        // Its images back with it, from where they were saved (#206).
        self.reattach_saved(item, cx);
        cx.emit(ChatViewEvent::Rewound);
        self.schedule_save(cx);
        self.start_or_report(cx);
        cx.notify();
    }

    /// The dialog over the chat.
    pub(super) fn rewind_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rw = self.rw.as_ref()?;
        let theme = cx.theme().clone();
        let (mu, fg) = (theme.muted_foreground, theme.foreground);
        let blocked = self.rewind_blocked(rw);
        let files: Vec<RewindFile> = match &rw.preview {
            Some(Ok(p)) => p.plan.files.clone(),
            _ => vec![],
        };
        let outside: Vec<String> = match &rw.preview {
            Some(Ok(p)) => p.plan.outside.clone(),
            _ => vec![],
        };
        let head_moved = matches!(&rw.preview, Some(Ok(p)) if p.plan.head_moved);
        let no_files = matches!(&rw.preview, Some(Err(_)));
        let (acc, fa) = (crate::theme::accent(cx), crate::theme::faint(cx));
        // `--fill` / `--fill2`.
        let (fill, fill2) = (
            theme.foreground.opacity(0.06),
            theme.foreground.opacity(0.105),
        );
        // `--dadd` / `--ddel` (Settings → Diff colors) for what a file does.
        let ink = crate::theme::diff_ink(cx);
        let modes = Mode::ALL.map(|m| {
            let on = rw.mode == m;
            let off = m.files() && no_files;
            // `.rw-mode input`: a radio, accent when picked.
            let radio = div()
                .flex_none()
                .mt(cpx(3.))
                .size(cpx(14.))
                .rounded_full()
                .border_1()
                .border_color(if on { acc } else { theme.input })
                .flex()
                .items_center()
                .justify_center()
                .when(on, |d| d.child(div().size(cpx(6.)).rounded_full().bg(acc)));
            // `.rw-mode` (parts.css): 7px 12px, radius 10, no edge; hover `--fill`, picked
            // `--fill2`; the radio then the label (13px 600 `--tx`) over its hint (12px `--fa`),
            // 10px apart; one that can't be used at half strength.
            div()
                .id(SharedString::from(format!("rw-mode-{}", m.label())))
                .child(crate::motion::press(crate::tokens::r3()))
                .role(Role::RadioButton)
                .aria_label(m.label())
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .px(cpx(12.))
                .py(cpx(7.))
                .rounded(crate::tokens::r3())
                .when(on, |d| d.bg(fill2))
                .flex()
                .gap(cpx(10.))
                .when(off, |d| d.opacity(0.5))
                .when(!off, |d| {
                    d.cursor_pointer()
                        .when(!on, |d| {
                            d.child(crate::motion::glow(None, fill, crate::tokens::r3()))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(rw) = this.rw.as_mut() {
                                rw.mode = m;
                                cx.notify();
                            }
                        }))
                })
                .child(radio)
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(cpx(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child(m.label()),
                        )
                        .child(div().text_size(cpx(12.)).text_color(fa).child(m.hint())),
                )
        });
        // `.rw-files`: one box, a `--line` edge, radius 10.
        let note_in_box = |text: String| {
            div()
                .px(cpx(12.))
                .py(cpx(10.))
                .text_size(cpx(13.))
                .text_color(mu)
                .child(text)
                .into_any_element()
        };
        let file_area = (rw.mode.files() || no_files).then(|| match &rw.preview {
            None => note_in_box(t!("Reading the checkpoint…").into()),
            Some(Err(e)) => note_in_box(e.clone()),
            Some(Ok(plan)) => {
                let at = {
                    use chrono::TimeZone;
                    chrono::Local
                        .timestamp_opt(plan.plan.at, 0)
                        .single()
                        .map(|t| {
                            t.format(if super::prefs::get().clock == "12h" {
                                "%-I:%M:%S %p"
                            } else {
                                "%H:%M:%S"
                            })
                            .to_string()
                        })
                        .unwrap_or_default()
                };
                div()
                    .flex()
                    .flex_col()
                    // `.rw-files-hd`: 8px 12px, 11.5px `--fa`, the count left, the time right.
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .px(cpx(12.))
                            .py(cpx(8.))
                            .text_size(cpx(12.))
                            .text_color(fa)
                            .gap(cpx(10.))
                            .child(
                                div()
                                    .min_w_0()
                                    .child(in_repos(files_summary(&files), &plan.changes())),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(crate::terminal::mono(cx))
                                    .child(t!("checkpoint {at}", at = at)),
                            ),
                    )
                    // `.rw-files ul`: under a hairline, 4px 0, 150px at most; each file 3px 12px,
                    // 12px `--mu`, its change in an 11px 58px column (`--dadd` / `--ddel` /
                    // `--fa`), " · changed outside the agent" after it in `--warn`.
                    .when(!files.is_empty(), |d| {
                        d.child(
                            div()
                                .id("rw-files")
                                .max_h(cpx(150.))
                                .overflow_y_scroll()
                                .py(cpx(4.))
                                .border_t_1()
                                .border_color(theme.border)
                                .flex()
                                .flex_col()
                                .children(files.iter().map(|f| {
                                    let out = outside.contains(&f.path);
                                    let (word, color) = match f.change {
                                        FileChange::Add => (t!("restored"), ink.add),
                                        FileChange::Modify => (t!("reverted"), fa),
                                        FileChange::Delete => (t!("deleted"), ink.del),
                                    };
                                    div()
                                        .flex()
                                        .items_baseline()
                                        .gap(cpx(10.))
                                        .px(cpx(12.))
                                        .py(cpx(3.))
                                        .text_size(cpx(12.))
                                        .text_color(mu)
                                        .child(
                                            div()
                                                .flex_none()
                                                .w(cpx(58.))
                                                .text_size(cpx(12.))
                                                .text_color(color)
                                                .child(word),
                                        )
                                        .child(div().min_w_0().child(path_line(
                                            &f.path,
                                            out,
                                            mu,
                                            theme.warning,
                                            cx,
                                        )))
                                })),
                        )
                    })
                    .into_any_element()
            }
        });
        // `.rw-warn`: 8px 12px, radius 8, `--warn` at 12% under `--tx`, 12.5px.
        let warn = |text: String| {
            div()
                .px(cpx(12.))
                .py(cpx(8.))
                .rounded(crate::tokens::r2())
                .bg(theme.warning.opacity(0.12))
                .text_size(cpx(13.))
                .text_color(fg)
                .child(text)
        };
        let outside_warn = (rw.mode.files() && !outside.is_empty()).then(|| {
            warn(if outside.len() == 1 {
                t!("One file was changed outside the agent since this message: rewinding loses that change.").into()
            } else {
                t!("{outside} files were changed outside the agent since this message: rewinding loses those changes.", outside = outside.len())
            })
        });
        let head_warn = (rw.mode.files() && head_moved).then(|| {
            let text = t!("The branch has moved since (a commit or a branch switch). Files go back; commits and the branch stay as they are.");
            let moved = rw.preview.iter().flatten().flat_map(|p| &p.moved);
            warn(in_repos(text.into(), &moved.collect::<Vec<_>>()))
        });
        // With repositories inside the folder: which stay, and that nothing else goes back.
        let inside = (rw.preview.iter().flatten()).find(|p| rw.mode.files() && !p.parts.is_empty());
        let stays_warn = inside.filter(|p| !p.stays.is_empty()).map(|p| {
            let stays = stays_text(&p.stays);
            warn(t!("These stay as they are.\n{stays}", stays = stays))
        });
        let inside_note = inside.map(|_| {
            div().text_size(cpx(12.)).text_color(fa).child(t!(
                "Only files in the repositories go back, not those directly in the folder."
            ))
        });
        let chat_note = rw.mode.chat().then(|| {
            div().text_size(cpx(13.)).text_color(mu).child(
                t!("Later messages leave the chat; this one goes back into the box to edit and send, in a new session that gets the conversation so far."),
            )
        });
        let danger = rw.mode.files() && !files.is_empty();
        let can = !rw.busy && blocked.is_none();
        let (secondary, danger_c, primary, on_primary) = (
            theme.secondary,
            theme.danger,
            theme.primary,
            theme.primary_foreground,
        );
        let button = move |id: &'static str, label: &'static str, solid: bool| {
            div()
                .id(id)
                .a11y_button(label)
                .h(cpx(32.))
                .px(cpx(14.))
                .flex()
                .items_center()
                .rounded(crate::tokens::r2())
                .text_size(cpx(13.))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when(solid, |d| {
                    d.bg(if danger { danger_c } else { primary })
                        .text_color(if danger { white() } else { on_primary })
                })
                .when(!solid, |d| {
                    d.text_color(mu)
                        .child(crate::motion::glow(None, secondary, crate::tokens::r2()))
                        .hover(|d| d.text_color(fg))
                })
                .child(label)
        };
        let card = div()
            .id("rewind-dialog")
            .a11y_dialog(t!("Rewind to here"))
            .track_focus(&rw.focus)
            .occlude()
            // `.dlg.rewind-dlg`: 500px, the edge shadow, no border.
            .w(cpx(500.))
            .max_w(relative(0.94))
            .max_h(relative(0.9))
            .overflow_y_scroll()
            .p(cpx(20.))
            .flex()
            .flex_col()
            // `.rewind-dlg .dlg-bd`: 10px apart.
            .gap(cpx(10.))
            .rounded(crate::tokens::r3())
            .bg(theme.popover)
            .shadow(crate::page::pop_shadow(cx))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && this.rw.as_ref().is_some_and(|r| !r.busy) {
                    this.rw = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // `.dlg-hd h2`: 17px 600.
            .child(
                div()
                    .text_size(cpx(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("Rewind to here")),
            )
            .child(
                // `.rw-msg`: a quiet quote, 2px `--line2` edge, `--hover` fill, 12.5px `--mu`,
                // 54px high at most, fading out from 60% of its height (`mask-image`: the
                // dialog's own colour comes up over it).
                div()
                    .relative()
                    .py(cpx(8.))
                    .px(cpx(12.))
                    .border_l_2()
                    .border_color(theme.input)
                    .rounded(crate::tokens::r1())
                    .bg(theme.secondary)
                    .max_h(cpx(54.))
                    .overflow_hidden()
                    .text_size(cpx(13.))
                    .text_color(mu)
                    .child(if rw.text.trim().is_empty() {
                        t!("(no text)").to_string()
                    } else {
                        rw.text.trim().to_string()
                    })
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(relative(0.4))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(theme.popover.opacity(0.), 0.),
                                linear_color_stop(theme.popover, 1.),
                            )),
                    ),
            )
            .child(
                div()
                    .id("rw-modes")
                    .role(Role::RadioGroup)
                    .aria_label(t!("What to rewind"))
                    .flex()
                    .flex_col()
                    .gap(cpx(6.))
                    .children(modes),
            )
            // `.rw-files` (parts.css): no edge, radius 10, on `--fill`.
            .children(file_area.map(|f| {
                div()
                    .rounded(crate::tokens::r3())
                    .bg(fill)
                    .overflow_hidden()
                    .child(f)
            }))
            .children(outside_warn)
            .children(head_warn)
            .children(stays_warn)
            .children(inside_note)
            .children(chat_note)
            .children(
                rw.error
                    .clone()
                    .map(|e| div().text_size(cpx(13.)).text_color(theme.danger).child(e)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(cpx(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(cpx(12.))
                            .text_color(fa)
                            .children(self.thread.busy.then_some(tr(BUSY))),
                    )
                    .child(
                        button("rw-cancel", t!("Cancel"), false).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.rw = None;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        button(
                            "rw-go",
                            if rw.busy {
                                t!("Rewinding…")
                            } else {
                                t!("Rewind")
                            },
                            true,
                        )
                        .when(!can, |d| d.opacity(0.45).cursor_default())
                        // `title={blocked}`: why it can't go now.
                        .when_some(blocked.clone(), |d, why| {
                            let why = SharedString::from(why);
                            d.tooltip(move |window, cx| {
                                crate::tooltip::tip(why.clone()).build(window, cx)
                            })
                        })
                        .when(can, |d| {
                            d.on_click(
                                cx.listener(|this, _, window, cx| this.do_rewind(window, cx)),
                            )
                        }),
                    ),
            );
        // The scrim itself fades (a wrapper would take the overlay out of the chat's box).
        Some(crate::motion::animate(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(cpx(64.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.rw = None;
                        cx.notify();
                    }),
                )
                .child(crate::motion::rise_in(card, "rewind-in", 220, 6.)),
            "rewind-scrim",
            180,
            crate::motion::ui_ease(),
            |d, t| d.bg(hsla(0., 0., 0., 0.35 * t)),
        ))
    }
}

/// Checkpoints of chats gone for good, and of all chats older than Settings' "Keep rewind
/// checkpoints for" (`checkpointKeepDays`: 0 keeps them).
pub fn prune(dirs: Vec<PathBuf>, keep_days: i64) {
    if keep_days <= 0 {
        return;
    }
    let before = now_ms() / 1000 - keep_days * 86_400;
    run_later(move |git| {
        for d in dirs {
            let _ = beekumi_git::prune_folder_before(git, &d, before);
        }
    });
}

/// A chat deleted for good: its checkpoints go too.
pub fn forget(cwd: PathBuf, pane: String) {
    run_later(move |git| {
        let _ = beekumi_git::delete_folder_checkpoints(git, &cwd, &pane);
    });
}

#[cfg(test)]
mod tests {
    use super::{code_rewind_notice, files_summary, in_repos, rewind_divider, unfinished, Mode};
    use beekumi_git::{FileChange, FolderRewound, RewindFile, Stays};

    #[test]
    fn words_as_in_rewind_ts() {
        assert_eq!(files_summary(&[]), "No files changed since this message");
        let f = RewindFile {
            path: "a.ts".into(),
            change: FileChange::Modify,
        };
        assert_eq!(files_summary(&[f.clone(), f]), "2 files");
        assert_eq!(
            rewind_divider(Mode::Chat, 3, "14:05"),
            "Rewound the chat · new session · 14:05"
        );
        assert_eq!(
            rewind_divider(Mode::Both, 1, "14:05"),
            "Rewound the chat and 1 file · new session · 14:05"
        );
        assert_eq!(
            code_rewind_notice("fix  the\nbuild", 2),
            "Rewound 2 files to before “fix the build”"
        );
        assert!(code_rewind_notice(&"x".repeat(80), 0)
            .starts_with("No files to rewind: they are as they were before “xxxx"));
        assert!(Mode::Code.files() && !Mode::Code.chat());
        assert!(!Mode::Chat.files() && Mode::Chat.chat());
    }

    #[test]
    fn a_rewind_names_its_repositories_and_what_it_left_undone() {
        assert_eq!(in_repos("2 files".into(), &[""; 0]), "2 files");
        assert_eq!(
            in_repos("2 files".into(), &["api", "web"]),
            "2 files \u{b7} api, web"
        );
        let mut done = FolderRewound {
            done: vec!["api".into()],
            ..FolderRewound::default()
        };
        assert_eq!(unfinished(&done), None);
        done.failed.push(Stays {
            name: "web".into(),
            why: "Permission denied".into(),
        });
        assert_eq!(
            unfinished(&done).unwrap(),
            "The rewind is not finished.\nRewound: api\nNot finished in web: Permission denied\n\
             Rewind again to go on there. The conversation is as it was."
        );
        done.done.clear();
        assert!(!unfinished(&done).unwrap().contains("Rewound:"));
    }

    #[test]
    fn the_worker_runs_jobs_in_order() {
        let a = super::queue(|_| 1);
        let b = super::queue(|_| 2);
        assert_eq!(futures::executor::block_on(a), Ok(1));
        assert_eq!(futures::executor::block_on(b), Ok(2));
    }
}
