//! A pane's start (#296): the moments between "New chat" and a CLI that can be typed in. With
//! `BEEKUMI_TERM_TIMING=1` they are printed, in milliseconds since the chat was asked for:
//!
//! `term-start: <pane> shown A sized B created C output D text E ms`
//!
//! shown: its view was made; sized: its size was known and the start began; created: the host has
//! the process; output: its first bytes; text: the first frame that drew something it wrote.
//! `term-start-steps: <pane> …` says what the time between sized and created went to.

use std::sync::Mutex;
use std::time::Instant;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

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
}
