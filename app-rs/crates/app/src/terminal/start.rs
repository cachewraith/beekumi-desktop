//! A pane's start (#296): the moments between "New chat" and a CLI that can be typed in. With
//! `BEEKUMI_TERM_TIMING=1` they are printed, in milliseconds since the chat was asked for:
//!
//! `term-start: <pane> shown A sized B created C output D text E ms`
//!
//! shown: its view was made; sized: its size was known and the start began; created: the host has
//! the process; output: its first bytes; text: the first frame that drew something it wrote.
//! `term-start-steps: <pane> …` says what the time between sized and created went to.
//!
//! Until the process is there, what is typed waits in the [`Gate`]; and a pane that has nothing
//! to show for longer than [`PATIENCE`] says what it waits for ([`Starting`]).

use std::sync::{Arc, Mutex};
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

/// Typed before the process is there: at most this much is kept.
const HELD_MAX: usize = 64 * 1024;

/// Between the pane and its process: the host drops what comes for a pane it doesn't have yet,
/// so keys typed during the start wait here, in order, and so does a new size.
pub struct Gate {
    held: Mutex<Option<Held>>,
    write: PaneWriter,
    resize: PaneResizer,
}

#[derive(Default)]
struct Held {
    typed: String,
    size: Option<(u16, u16)>,
}

impl Gate {
    pub fn new(write: PaneWriter, resize: PaneResizer) -> Arc<Gate> {
        Arc::new(Gate {
            held: Mutex::new(Some(Held::default())),
            write,
            resize,
        })
    }

    pub fn write(&self, data: &str) {
        let mut held = self.held.lock().unwrap();
        match &mut *held {
            Some(h) if h.typed.len() + data.len() <= HELD_MAX => h.typed.push_str(data),
            Some(_) => {}
            None => (self.write)(data),
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let mut held = self.held.lock().unwrap();
        match &mut *held {
            Some(h) => h.size = Some((cols, rows)),
            None => (self.resize)(cols, rows),
        }
    }

    /// The process is there, started (or attached) at `size`: what waited goes to it, ahead of
    /// anything typed from now on.
    pub fn open(&self, size: (u16, u16)) {
        let mut held = self.held.lock().unwrap();
        let Some(h) = held.take() else { return };
        if let Some((cols, rows)) = h.size.filter(|s| *s != size) {
            (self.resize)(cols, rows);
        }
        if !h.typed.is_empty() {
            (self.write)(&h.typed);
        }
    }

    /// It could not start: what was typed was meant for it, not for what comes after.
    pub fn drop_held(&self) {
        *self.held.lock().unwrap() = None;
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

    #[test]
    fn what_is_typed_during_the_start_reaches_the_process_in_order() {
        let (g, log) = gate();
        g.write("he");
        g.write("llo");
        assert!(log.lock().unwrap().is_empty());
        g.open((80, 24));
        g.write("!\r");
        assert_eq!(*log.lock().unwrap(), ["hello", "!\r"]);
    }

    #[test]
    fn a_size_that_changed_during_the_start_is_sent_once() {
        let (g, log) = gate();
        g.resize(90, 30);
        g.resize(100, 30);
        g.open((80, 24));
        assert_eq!(*log.lock().unwrap(), ["100x30"]);
        let (g, log) = gate();
        g.resize(80, 24);
        g.open((80, 24));
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn what_was_typed_for_a_failed_start_is_gone_and_too_much_is_not_kept() {
        let (g, log) = gate();
        g.write("rm -rf x\r");
        g.drop_held();
        g.open((80, 24));
        assert!(log.lock().unwrap().is_empty());
        let (g, log) = gate();
        g.write("a");
        g.write(&"b".repeat(HELD_MAX));
        g.open((80, 24));
        assert_eq!(*log.lock().unwrap(), ["a"]);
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
