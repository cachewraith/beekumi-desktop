//! A pane's start (#296): the moments between "New chat" and a CLI that can be typed in. With
//! `BEEKUMI_TERM_TIMING=1` they are printed, in milliseconds since the chat was asked for:
//!
//! `term-start: <pane> shown A sized B created C output D text E ms`
//!
//! shown: its view was made; sized: its size was known and the start began; created: the host has
//! the process; output: its first bytes; text: the first frame that drew something it wrote.
//! `term-start-steps: <pane> …` says what the time between sized and created went to.
//!
//! Until the program reads keys, what is typed waits in the [`Gate`], and a pane closed meanwhile
//! starts nothing; and a pane that has nothing to show for longer than [`PATIENCE`] says what it
//! waits for ([`Starting`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use beekumi_i18n::t;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{PaneResizer, PaneWriter};
use crate::tokens::cpx;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    Asked,
    Shown,
    Sized,
    Created,
    Output,
    Text,
}

const MOMENTS: usize = 6;

/// When each moment of a pane's start was, the first time it came.
#[derive(Default)]
pub struct Clock(Mutex<[Option<Instant>; MOMENTS]>);

impl Clock {
    pub fn mark(&self, m: Moment) {
        self.mark_at(m, Instant::now());
    }

    pub fn mark_at(&self, m: Moment, at: Instant) {
        self.0.lock().unwrap()[m as usize].get_or_insert(at);
    }

    pub fn at(&self, m: Moment) -> Option<Instant> {
        self.0.lock().unwrap()[m as usize]
    }

    /// The first frame with text was drawn: its line, once.
    pub fn drawn(&self, pane: &str) -> Option<String> {
        if self.at(Moment::Text).is_some() {
            return None;
        }
        self.mark(Moment::Text);
        let from = self.at(Moment::Asked).or(self.at(Moment::Shown))?;
        let ms = |m| match self.at(m) {
            Some(t) => format!("{:.1}", t.duration_since(from).as_secs_f64() * 1e3),
            None => "-".into(),
        };
        Some(format!(
            "term-start: {pane} shown {} sized {} created {} output {} text {} ms",
            ms(Moment::Shown),
            ms(Moment::Sized),
            ms(Moment::Created),
            ms(Moment::Output),
            ms(Moment::Text),
        ))
    }
}

/// How long each step of a start took, printed at its end (`TIMING`).
pub struct Steps {
    pane: String,
    last: Instant,
    line: String,
}

impl Steps {
    pub fn new(pane: &str) -> Option<Self> {
        super::timing().then(|| Steps {
            pane: pane.into(),
            last: Instant::now(),
            line: String::new(),
        })
    }

    pub fn done(&mut self, step: &str) {
        let now = Instant::now();
        let ms = (now - self.last).as_secs_f64() * 1e3;
        self.line += &format!(" {step} {ms:.2}");
        self.last = now;
    }
}

impl Drop for Steps {
    fn drop(&mut self) {
        eprintln!("term-start-steps: {}{} ms", self.pane, self.line);
    }
}

/// Typed before the program reads keys: at most this much is kept.
const HELD_MAX: usize = 1024 * 1024;

/// Between the pane and its process, from the start on. The host drops what comes for a pane it
/// doesn't have yet; and a program that hasn't set its terminal up yet gets keys through the
/// tty's line editing, which turns Enter into a newline, cuts a long paste off at 4,095 bytes
/// and echoes it all on the screen. So what is typed waits here, in order, until the program
/// reads keys ([`Seen`]). The terminal's own answers don't wait: the program asked.
pub struct Gate {
    state: Mutex<State>,
    idle: Condvar,
    entered: Arc<AtomicBool>,
    write: PaneWriter,
    resize: PaneResizer,
}

#[derive(Default)]
struct State {
    stage: Stage,
    /// A start is under way on some thread, also one that was called off.
    working: bool,
    /// The start of the same pane before this one, which may still be under way.
    before: Option<Arc<Gate>>,
    held: VecDeque<Held>,
    held_len: usize,
    /// What waited goes on from here: an Esc was just sent.
    rest: Option<Instant>,
    size: Option<(u16, u16)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Stage {
    /// No process yet.
    #[default]
    Waiting,
    /// The process is there; its program doesn't read keys yet.
    Running,
    /// It does, and what waited is on its way.
    Flushing,
    Open,
    /// The pane is gone, or could not start: nothing goes through any more.
    Off,
}

enum Held {
    Typed(String),
    Pasted(String),
}

impl State {
    fn hold(&mut self, input: Held, len: usize) {
        if self.held_len + len <= HELD_MAX {
            self.held_len += len;
            self.held.push_back(input);
        }
    }

    fn forget(&mut self) {
        self.held.clear();
        self.held_len = 0;
    }
}

/// A start under way, until this is dropped ([`Gate::wait`]).
pub struct Working(Arc<Gate>);

impl Drop for Working {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().working = false;
        self.0.idle.notify_all();
    }
}

impl Gate {
    pub fn new(write: PaneWriter, resize: PaneResizer) -> Arc<Gate> {
        Arc::new(Gate {
            state: Mutex::default(),
            idle: Condvar::new(),
            entered: Arc::default(),
            write,
            resize,
        })
    }

    /// Whether anything was entered (Enter, Ctrl+D) once the program read keys. What waited for
    /// that doesn't count: a shell whose own profile ends it may never have read it (#301).
    pub fn entered(&self) -> Arc<AtomicBool> {
        self.entered.clone()
    }

    /// What the user types goes to the program, which reads keys.
    fn pass(&self, data: &str) {
        if data.contains(['\r', '\x04']) {
            self.entered.store(true, Ordering::Relaxed);
        }
        (self.write)(data);
    }

    pub fn write(&self, data: &str) {
        let mut s = self.state.lock().unwrap();
        match s.stage {
            Stage::Open => self.pass(data),
            // Ctrl+C at a program that is stuck before it reads keys: the tty makes it the
            // interrupt it is meant as, which drops the line typed so far too.
            Stage::Running if data == "\x03" => {
                s.forget();
                (self.write)(data);
            }
            Stage::Off => {}
            _ => s.hold(Held::Typed(data.into()), data.len()),
        }
    }

    /// `bracketed`: the program asked for pastes in brackets. A paste that waits is sent the way
    /// it asks for by then.
    pub fn paste(&self, text: &str, bracketed: bool) {
        let mut s = self.state.lock().unwrap();
        match s.stage {
            Stage::Open => self.pass(&pasted(text, bracketed)),
            Stage::Off => {}
            _ => s.hold(Held::Pasted(text.into()), text.len()),
        }
    }

    /// The terminal's answer to what the program asked.
    pub fn answer(&self, data: &str) {
        let s = self.state.lock().unwrap();
        if s.stage != Stage::Off {
            (self.write)(data);
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let mut s = self.state.lock().unwrap();
        match s.stage {
            Stage::Waiting => s.size = Some((cols, rows)),
            Stage::Off => {}
            _ => (self.resize)(cols, rows),
        }
    }

    /// `before` had the pane until now.
    pub fn after(&self, before: Option<Arc<Gate>>) {
        self.state.lock().unwrap().before = before.filter(|b| b.working());
    }

    /// A start begins on this thread, once those before it are over; None when the pane is gone.
    pub fn begin(self: &Arc<Self>) -> Option<Working> {
        let before = {
            let mut s = self.state.lock().unwrap();
            if s.stage == Stage::Off {
                return None;
            }
            s.working = true;
            s.before.clone()
        };
        let working = Working(self.clone());
        if let Some(before) = before {
            before.wait();
            self.state.lock().unwrap().before = None;
        }
        (!self.is_off()).then_some(working)
    }

    /// A start is under way: this one, or one before it that this one never got to wait for.
    pub fn working(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.working || s.before.as_ref().is_some_and(|b| b.working())
    }

    /// Until every start under way is over: the next one of the same pane must not come between
    /// a `create` and the `kill` that follows a cancel.
    fn wait(&self) {
        let before = self.state.lock().unwrap().before.clone();
        if let Some(before) = before {
            before.wait();
        }
        let s = self.state.lock().unwrap();
        drop(self.idle.wait_while(s, |s| s.working).unwrap());
    }

    /// Makes the process with `create`, at `size`, unless the pane is gone; one that went while
    /// that ran is ended with `kill`. Whether the pane has a process now.
    pub fn start(
        &self,
        size: (u16, u16),
        create: impl FnOnce() -> Result<(), String>,
        kill: impl FnOnce(),
    ) -> Result<bool, String> {
        if self.is_off() {
            return Ok(false);
        }
        if let Err(error) = create() {
            // What was typed was meant for it, not for what comes after.
            self.cancel();
            return Err(error);
        }
        let there = self.started(size);
        if !there {
            kill();
        }
        Ok(there)
    }

    /// The process is there, started (or attached) at `size`; false when the pane is gone.
    pub fn started(&self, size: (u16, u16)) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.stage == Stage::Waiting {
            s.stage = Stage::Running;
            if let Some((cols, rows)) = s.size.take().filter(|t| *t != size) {
                (self.resize)(cols, rows);
            }
        }
        s.stage != Stage::Off
    }

    /// The program reads keys: what waited goes to it key by key, ahead of anything typed from
    /// now on. False while it rests after an Esc; ask again every [`LOOK`].
    pub fn open(&self, bracketed: bool, now: Instant) -> bool {
        let mut s = self.state.lock().unwrap();
        if !matches!(s.stage, Stage::Running | Stage::Flushing) {
            return true;
        }
        s.stage = Stage::Flushing;
        if s.rest.is_some_and(|t| now < t) {
            return false;
        }
        while let Some(held) = s.held.pop_front() {
            match held {
                Held::Typed(data) => {
                    (self.write)(&data);
                    if data == "\x1b" {
                        s.rest = Some(now + ESC_GAP);
                        return false;
                    }
                }
                Held::Pasted(text) => (self.write)(&pasted(&text, bracketed)),
            }
        }
        s.held_len = 0;
        s.stage = Stage::Open;
        true
    }

    /// The pane is gone, or could not start: nothing more goes through, held or new.
    pub fn cancel(&self) {
        let mut s = self.state.lock().unwrap();
        s.stage = Stage::Off;
        s.forget();
    }

    fn is_off(&self) -> bool {
        self.state.lock().unwrap().stage == Stage::Off
    }

    /// Opens if the program behind `core` reads keys by now, `created` being when it started;
    /// true once there is nothing more to wait for. Asked every [`LOOK`].
    pub fn look(&self, core: &super::TermCore, created: Instant, agent: bool) -> bool {
        if self.is_off() || core.ended().is_some() {
            return true;
        }
        let now = Instant::now();
        // Once it goes, the program's echo doesn't stop it.
        let flushing = self.state.lock().unwrap().stage == Stage::Flushing;
        (flushing || core.seen().reads_keys(created, now, agent))
            && self.open(core.bracketed(), now)
    }
}

fn pasted(text: &str, bracketed: bool) -> String {
    String::from_utf8_lossy(&crate::keys::paste_bytes(text, bracketed)).into_owned()
}

/// How often a starting program is looked at.
pub const LOOK: Duration = Duration::from_millis(15);
/// Bracketed paste comes with raw mode, but either may be first (codex asks for it just before).
const SETTLE: Duration = Duration::from_millis(30);
/// A program takes an Esc for the key only if nothing follows it at once: Esc and Enter together
/// are Alt+Enter.
const ESC_GAP: Duration = Duration::from_millis(100);

/// What a program let see of itself so far. Its terminal's modes (raw or not) can't be seen from
/// here, so what goes with them is taken for it.
#[derive(Clone, Copy, Default)]
pub struct Seen {
    /// When it first asked for bracketed paste, as claude, codex, gemini, agy, bash, zsh and
    /// fish do on setting their terminal up.
    pub bracketed: Option<Instant>,
    /// When it last wrote anything.
    pub wrote: Option<Instant>,
    /// It set up a screen or its keys, not only printed lines.
    pub screen: bool,
    csi: Csi,
}

/// Where in a control sequence (`ESC [ … final`) the output is; reads may split one.
#[derive(Clone, Copy, Default)]
enum Csi {
    #[default]
    Text,
    Esc,
    /// With the mark of a private one (`?`, `>`, `=`, `<`), if it has one.
    Params(Option<u8>),
}

impl Seen {
    /// Takes what the program wrote.
    pub fn read(&mut self, data: &str, now: Instant) {
        self.wrote = Some(now);
        if self.screen {
            return;
        }
        for &b in data.as_bytes() {
            self.csi = match (self.csi, b) {
                (_, 0x1b) => Csi::Esc,
                (Csi::Esc, b'[') => Csi::Params(None),
                (Csi::Params(None), b'<'..=b'?') => Csi::Params(Some(b)),
                (Csi::Params(mark), 0x20..=0x3f) => Csi::Params(mark),
                (Csi::Params(mark), end) => {
                    // A private mode (alternate screen, hidden cursor, mouse), a keyboard
                    // protocol, or the cursor put somewhere; colours are only a line's.
                    self.screen |= match mark {
                        Some(b'?') => matches!(end, b'h' | b'l' | b'u'),
                        Some(_) => matches!(end, b'm' | b'u'),
                        None => matches!(end, b'H' | b'f'),
                    };
                    Csi::Text
                }
                _ => Csi::Text,
            };
        }
    }

    /// Whether it can be typed in: it asked for bracketed paste; or it wrote something and then
    /// nothing for a while; or that takes too long (a program that says nothing, or never stops).
    /// An agent CLI may print a line long before its screen, so its quiet counts only once it has
    /// set one up; a shell's prompt is all it prints.
    pub fn reads_keys(&self, created: Instant, now: Instant, agent: bool) -> bool {
        let (quiet, limit) = match agent {
            true => (Duration::from_millis(1000), Duration::from_secs(10)),
            false => (Duration::from_millis(200), Duration::from_secs(2)),
        };
        let past = |t: Instant, d| now.saturating_duration_since(t) >= d;
        self.bracketed.is_some_and(|t| past(t, SETTLE))
            || ((self.screen || !agent) && self.wrote.is_some_and(|t| past(t, quiet)))
            || past(created, limit)
    }
}

/// A CLI that shows its screen within this time gets no starting state: it would only flash.
pub const PATIENCE: Duration = Duration::from_millis(150);
/// The starting state comes and goes over this (`crate::motion`).
const FADE_MS: u64 = 160;
/// A program that wrote only invisible things for this long wants its empty screen.
const BLANK_MAX: Duration = Duration::from_secs(5);

/// What a pane shows until its program does: the CLI's logo and "Starting Claude…".
pub struct Starting {
    /// The CLI's id and name, for its logo; None for a shell.
    pub cli: Option<(&'static str, &'static str)>,
    /// The machine it starts on, if not this one.
    pub machine: Option<String>,
    /// When its screen came.
    ready: Option<Instant>,
}

impl Starting {
    pub fn new(cli: Option<(&'static str, &'static str)>, machine: Option<String>) -> Self {
        Starting {
            cli,
            machine,
            ready: None,
        }
    }

    /// Looks whether the program shows something by now; false once this state is over.
    pub fn go_on(&mut self, core: &super::TermCore) -> bool {
        // An error or an exit has its own bar.
        if core.ended().is_some() {
            return false;
        }
        let blank = core.clock.at(Moment::Output);
        if core.has_text() || blank.is_some_and(|t| t.elapsed() > BLANK_MAX) {
            self.ready.get_or_insert_with(Instant::now);
        }
        let fade = crate::motion::ms(FADE_MS).unwrap_or_default();
        self.ready.is_none_or(|t| t.elapsed() < fade)
    }

    /// The layer over the pane's screen (`bg`), `since` being when the pane was first shown.
    pub fn layer(&self, since: Instant, bg: Hsla, cx: &App) -> Option<AnyElement> {
        let ready = self.ready.map(|t| t.saturating_duration_since(since));
        let opacity = shown(since.elapsed(), ready, crate::motion::ms(FADE_MS))?;
        let text = self.text();
        let theme = cx.theme();
        let (fa, tx) = (crate::theme::faint(cx), theme.foreground);
        Some(
            div()
                .id("term-starting")
                .role(Role::Status)
                .aria_label(text.clone())
                .absolute()
                .inset_0()
                .bg(bg)
                .opacity(opacity)
                .flex()
                .items_center()
                .justify_center()
                .gap(cpx(9.))
                .font_family(crate::fonts::ui())
                .text_size(cpx(13.))
                .when_some(self.cli, |d, (cli, name)| {
                    d.child(crate::chat_view::working::working_logo(
                        cli,
                        name,
                        "term-starting-logo".into(),
                        cx,
                    ))
                })
                .child(crate::motion::shimmer(
                    div(),
                    "term-starting-text",
                    text,
                    fa,
                    tx,
                ))
                .child(crate::motion::keep_ticking_while(
                    opacity < 1. || self.ready.is_some(),
                ))
                .into_any_element(),
        )
    }

    fn text(&self) -> String {
        match (self.cli, &self.machine) {
            (Some((_, name)), Some(machine)) => {
                t!(
                    "Starting {name} on {machine}…",
                    name = name,
                    machine = machine
                )
            }
            (Some((_, name)), None) => t!("Starting {name}…", name = name),
            (None, _) => t!("Starting the terminal…").to_string(),
        }
    }
}

/// How strong the starting state is `waited` after the pane was shown, its screen having come at
/// `ready`: None before `PATIENCE` and for a CLI that was faster, then fading in, and out again.
fn shown(waited: Duration, ready: Option<Duration>, fade: Option<Duration>) -> Option<f32> {
    let run = |t: Duration| match fade {
        Some(f) => (t.as_secs_f32() / f.as_secs_f32()).min(1.),
        None => 1.,
    };
    let came = ready.unwrap_or(waited).checked_sub(PATIENCE).map(run)?;
    match ready {
        None => Some(came),
        Some(r) => Some(came * (1. - run(waited.saturating_sub(r)))).filter(|o| *o > 0.),
    }
}

/// Whether a pane's program gets an answer to "what are your colours?" and "how large are you in
/// pixels?". Not a shell: an answer that comes when the program that asked is gone would stand
/// at the prompt as typed text. Not `agy`: it shows the answer in its message box. And not on
/// Windows itself, where an older ConPTY hands an answer on as keys.
pub fn answers_looks(cli: Option<beekumi_core::agent_cli::AgentCli>, on_windows: bool) -> bool {
    cli.is_some_and(|c| c != beekumi_core::agent_cli::AgentCli::Agy) && !on_windows
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_moment_is_its_first_time_and_the_line_comes_once() {
        let c = Clock::default();
        let t = Instant::now();
        c.mark_at(Moment::Asked, t);
        c.mark_at(Moment::Shown, t + Duration::from_millis(3));
        c.mark_at(Moment::Shown, t + Duration::from_millis(9));
        c.mark_at(Moment::Sized, t + Duration::from_millis(5));
        let line = c.drawn("p1").unwrap();
        assert!(
            line.starts_with("term-start: p1 shown 3.0 sized 5.0 created - output - text "),
            "{line}"
        );
        assert_eq!(c.drawn("p1"), None);
    }

    type Log = Arc<Mutex<Vec<String>>>;

    fn gate() -> (Arc<Gate>, Log) {
        let log = Log::default();
        let (w, r) = (log.clone(), log.clone());
        let gate = Gate::new(
            Arc::new(move |d: &str| w.lock().unwrap().push(d.into())),
            Arc::new(move |c, n| r.lock().unwrap().push(format!("{c}x{n}"))),
        );
        (gate, log)
    }

    fn sent(log: &Log) -> Vec<String> {
        log.lock().unwrap().clone()
    }

    #[test]
    fn what_is_typed_waits_until_the_program_reads_keys_and_comes_in_order() {
        let (g, log) = gate();
        g.write("he");
        assert_eq!(g.start((80, 24), || Ok(()), || panic!("wanted")), Ok(true));
        g.write("llo\r");
        // An answer the program asked for goes ahead; a size does too.
        g.answer("\x1b[?6c");
        g.resize(100, 30);
        assert_eq!(sent(&log), ["\x1b[?6c", "100x30"]);
        assert!(g.open(false, Instant::now()));
        g.write("!");
        assert_eq!(sent(&log)[2..], ["he", "llo\r", "!"]);
    }

    #[test]
    fn a_held_paste_is_sent_the_way_the_program_asks_for_by_then() {
        for (bracketed, want) in [(true, "\x1b[200~one\ntwo\x1b[201~"), (false, "one\rtwo")] {
            let (g, log) = gate();
            g.write("a");
            g.paste("one\ntwo", false);
            g.write("\r");
            g.started((80, 24));
            g.open(bracketed, Instant::now());
            assert_eq!(sent(&log), ["a", want, "\r"]);
        }
    }

    /// Esc and Enter in one go would be claude's Shift+Enter, Esc and h Alt+H.
    #[test]
    fn a_held_esc_stays_a_key_of_its_own_and_later_keys_stay_behind_it() {
        let (g, log) = gate();
        for key in ["a", "\x1b", "\r", "\x1b"] {
            g.write(key);
        }
        g.started((80, 24));
        let t = Instant::now();
        assert!(!g.open(false, t));
        assert_eq!(sent(&log), ["a", "\x1b"]);
        // Typed meanwhile, also Ctrl+C: the program reads keys now, in order.
        g.write("h");
        g.write("\x03");
        assert!(!g.open(false, t + ESC_GAP / 2));
        assert_eq!(sent(&log).len(), 2);
        assert!(!g.open(false, t + ESC_GAP));
        assert_eq!(sent(&log)[2..], ["\r", "\x1b"]);
        assert!(g.open(false, t + ESC_GAP * 2));
        g.write("i");
        assert_eq!(sent(&log)[4..], ["h", "\x03", "i"]);
    }

    #[test]
    fn ctrl_c_interrupts_a_program_that_does_not_read_keys_yet() {
        let (g, log) = gate();
        g.write("hello");
        g.started((80, 24));
        g.write("\x03");
        g.open(false, Instant::now());
        assert_eq!(sent(&log), ["\x03"]);
    }

    #[test]
    fn a_size_that_changed_during_the_start_is_sent_once() {
        let (g, log) = gate();
        g.resize(90, 30);
        g.resize(100, 30);
        g.started((80, 24));
        assert_eq!(sent(&log), ["100x30"]);
        let (g, log) = gate();
        g.resize(80, 24);
        g.started((80, 24));
        assert!(sent(&log).is_empty());
    }

    #[test]
    fn too_much_is_not_kept_and_a_failed_start_gets_nothing() {
        let (g, log) = gate();
        g.write("a");
        g.write(&"b".repeat(HELD_MAX));
        g.started((80, 24));
        g.open(false, Instant::now());
        assert_eq!(sent(&log), ["a"]);
        let (g, log) = gate();
        g.write("rm -rf x\r");
        let failed = g.start(
            (80, 24),
            || Err("no claude".into()),
            || panic!("nothing there"),
        );
        assert_eq!(failed, Err("no claude".into()));
        g.started((80, 24));
        g.open(false, Instant::now());
        g.write("y");
        assert!(sent(&log).is_empty());
    }

    #[test]
    fn a_pane_closed_before_its_process_is_made_starts_none() {
        let (g, log) = gate();
        g.write("hello\r");
        g.cancel();
        assert!(g.begin().is_none());
        let made = g.start((80, 24), || panic!("closed"), || panic!("nothing there"));
        assert_eq!(made, Ok(false));
        assert!(sent(&log).is_empty());
    }

    #[test]
    fn a_pane_closed_while_its_process_is_made_ends_it_and_no_key_reaches_it() {
        let (g, log) = gate();
        g.write("hello\r");
        let killed = std::cell::Cell::new(false);
        let create = || {
            g.cancel();
            Ok(())
        };
        assert_eq!(g.start((80, 24), create, || killed.set(true)), Ok(false));
        assert!(killed.get());
        g.open(false, Instant::now());
        g.write("more");
        g.paste("more", true);
        g.answer("\x1b[?6c");
        g.resize(9, 9);
        assert!(sent(&log).is_empty());
    }

    #[test]
    fn a_restart_waits_until_the_start_before_it_is_cleared_away() {
        let (old, _) = gate();
        let order = Log::default();
        let working = old.begin().unwrap();
        old.cancel();
        // Restarted twice at once: the second start never began, the third waits all the same.
        let (second, _) = gate();
        second.after(Some(old.clone()));
        second.cancel();
        assert!(second.working() && second.begin().is_none());
        let (third, _) = gate();
        third.after(Some(second.clone()));
        let next = {
            let order = order.clone();
            std::thread::spawn(move || {
                let _working = third.begin().unwrap();
                order.lock().unwrap().push("new create".into());
            })
        };
        std::thread::sleep(Duration::from_millis(30));
        let put = |s: &str| order.lock().unwrap().push(s.into());
        let made = old.start((80, 24), || Ok(()), || ());
        assert_eq!(made, Ok(false));
        put("old kill");
        drop(working);
        next.join().unwrap();
        assert_eq!(sent(&order), ["old kill", "new create"]);
        assert!(!second.working());
    }

    #[test]
    fn a_program_reads_keys_once_it_asked_for_pastes_or_went_quiet_or_took_too_long() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let nothing = Seen::default();
        assert!(!nothing.reads_keys(t, ms(9_999), true));
        assert!(nothing.reads_keys(t, ms(10_000), true));
        assert!(nothing.reads_keys(t, ms(2_000), false));
        // "Loading…" is no screen, however long nothing follows; at a shell it is all there is.
        let mut printed = Seen::default();
        printed.read("\x1b[1mLoading…\x1b[0m\r\x1b[K", ms(100));
        assert!(!printed.reads_keys(t, ms(9_000), true));
        assert!(!printed.reads_keys(t, ms(250), false));
        assert!(printed.reads_keys(t, ms(300), false));
        printed.read("\x1b[?2", ms(2_000));
        printed.read("5l", ms(2_100));
        assert!(!printed.reads_keys(t, ms(3_000), true));
        assert!(printed.reads_keys(t, ms(3_100), true));
        let up = Seen {
            bracketed: Some(ms(400)),
            wrote: Some(ms(410)),
            ..nothing
        };
        assert!(!up.reads_keys(t, ms(420), true));
        assert!(up.reads_keys(t, ms(430), true));
    }

    #[test]
    fn a_screen_is_told_from_printed_lines() {
        let screen = |data: &str| {
            let mut s = Seen::default();
            s.read(data, Instant::now());
            s.screen
        };
        for set_up in [
            "\x1b[?1049h",
            "\x1b[?25l",
            "\x1b[>1u",
            "\x1b[>4;2m",
            "\x1b[2;1H",
            "\x1b[H",
        ] {
            assert!(screen(set_up), "{set_up:?}");
        }
        for line in [
            "[?25l H",
            "\x1b[31mred\x1b[0m H",
            "\r\x1b[2K50%",
            "\x1b]0;[H\x07",
            "\x1b[c",
        ] {
            assert!(!screen(line), "{line:?}");
        }
    }

    /// The stand-in CLI on a real pty: it prints a line, and sets raw mode only 1.5 s later.
    #[cfg(unix)]
    #[test]
    fn keys_typed_before_raw_mode_reach_a_cli_as_they_were_typed() {
        use std::io::{Read as _, Write as _};
        use std::os::fd::FromRawFd as _;
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty fills in the two descriptors, each owned by one File below.
        let (master, slave) = unsafe {
            let none = std::ptr::null_mut();
            assert_eq!(
                libc::openpty(&mut master, &mut slave, none, none as _, none as _),
                0
            );
            (
                std::fs::File::from_raw_fd(master),
                std::fs::File::from_raw_fd(slave),
            )
        };
        let dir = std::env::temp_dir().join(format!("bk-gate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let got = dir.join("got");
        let fake = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../tests/fixtures/fake-cli-start.py"
        );
        let out = std::sync::Arc::new(Mutex::new(master.try_clone().unwrap()));
        let gate = Gate::new(
            Arc::new(move |d: &str| out.lock().unwrap().write_all(d.as_bytes()).unwrap()),
            Arc::new(|_, _| {}),
        );
        let core = {
            let gate = gate.clone();
            crate::terminal::TermCore::new(Arc::new(move |d: &str| gate.answer(d)), true)
        };
        let paste = "x".repeat(20_000);
        gate.write("hello\r");
        let mut child = std::process::Command::new("python3")
            .arg(fake)
            .env("FAKE_RAW_LATE", "1.5")
            .env("FAKE_GOT", &got)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave)
            .spawn()
            .unwrap();
        gate.started((80, 24));
        gate.paste(&paste, false);
        let screen = {
            let core = core.clone();
            let mut from = master;
            std::thread::spawn(move || {
                let mut buf = [0; 8192];
                let mut all = String::new();
                while let Ok(n @ 1..) = from.read(&mut buf) {
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    core.feed(&text, false);
                    all += &text;
                }
                all
            })
        };
        let start = Instant::now();
        while !gate.look(&core, start, true) {
            std::thread::sleep(LOOK);
        }
        gate.write("\x04");
        assert!(child.wait().unwrap().success());
        let screen = screen.join().unwrap();
        let got = std::fs::read_to_string(&got).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // Its three questions are answered at once; what was typed is all there, after them.
        let typed = got.find("hello").map_or("", |at| &got[at..]);
        assert!(got.starts_with("\x1b]11;rgb:"), "{got:.40}");
        let want = format!("hello\r\x1b[200~{paste}\x1b[201~\x04");
        assert!(typed == want, "{} bytes: {typed:.40?}…", typed.len());
        // The tty echoed nothing of it before the CLI had its screen.
        let before = screen.split("\x1b[?2004h").next().unwrap();
        assert_eq!(before, "Loading…\r\n");
    }

    #[test]
    fn the_starting_state_waits_fades_in_and_out() {
        let ms = Duration::from_millis;
        let fade = Some(ms(100));
        assert_eq!(shown(ms(0), None, fade), None);
        assert_eq!(shown(ms(149), None, fade), None);
        assert_eq!(shown(ms(200), None, fade), Some(0.5));
        assert_eq!(shown(ms(900), None, fade), Some(1.));
        // Faster than the wait: never seen.
        assert_eq!(shown(ms(160), Some(ms(120)), fade), None);
        // Its screen came: gone over the fade, from as far as it had come.
        assert_eq!(shown(ms(950), Some(ms(900)), fade), Some(0.5));
        assert_eq!(shown(ms(200), Some(ms(200)), fade), Some(0.5));
        assert_eq!(shown(ms(1000), Some(ms(900)), fade), None);
        // Animations off: there, and gone.
        assert_eq!(shown(ms(150), None, None), Some(1.));
        assert_eq!(shown(ms(900), Some(ms(900)), None), None);
    }

    #[test]
    fn only_agent_clis_that_read_the_answer_get_one() {
        use beekumi_core::agent_cli::AgentCli;
        assert!(answers_looks(Some(AgentCli::Claude), false));
        assert!(answers_looks(Some(AgentCli::Codex), false));
        assert!(!answers_looks(Some(AgentCli::Agy), false));
        assert!(!answers_looks(None, false));
        assert!(!answers_looks(Some(AgentCli::Claude), true));
    }

    #[test]
    fn a_start_that_fails_ends_the_starting_state_and_a_blank_program_does_too() {
        let core = crate::terminal::TermCore::new(Arc::new(|_: &str| {}), false);
        let mut s = Starting::new(Some(("claude", "Claude")), None);
        assert!(s.go_on(&core), "nothing yet");
        core.end("claude is not installed.".into());
        assert!(!s.go_on(&core));
        // Only invisible output, long ago: its empty screen is what it wants.
        let core = crate::terminal::TermCore::new(Arc::new(|_: &str| {}), false);
        let long_ago = Instant::now() - BLANK_MAX - Duration::from_secs(1);
        core.clock.mark_at(Moment::Output, long_ago);
        let mut s = Starting::new(None, Some("box".into()));
        s.go_on(&core);
        assert!(s.ready.is_some());
        assert_eq!(s.text(), "Starting the terminal…");
    }
}
