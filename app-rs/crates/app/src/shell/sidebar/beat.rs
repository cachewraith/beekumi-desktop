//! The one clock of what moves in the sidebar while an agent works (#302): the turning logos,
//! the light over "Working", and the light that runs down a project's cable into the chat's
//! card. All of it is read from the time since the app started, so a redraw or a resize never
//! starts it over and cable, plug and border stay together. It ticks 25 times a second, asked
//! for only by something working that is on screen.
//!
//! A tick draws the window again, but not what is in it: it tells `Pulse`, not the shell, so
//! the shell knows a frame nothing else asked for and draws its chats from the last one.

use super::*;
use std::time::{Duration, Instant};

/// One run of the light: down the cable, then round the card.
const LIGHT_MS: u64 = 2800;
/// One turn of a logo (`ui-icon-pop`).
const TURN_MS: u64 = 1600;
/// One pass over the word (`motion::sweep`'s).
const WORD_MS: u64 = 1800;
/// Chats drawn from the last frame are drawn anew at least this often: some of what they read
/// (another account's models, the project's notes) isn't announced.
const FULL: Duration = Duration::from_secs(1);

/// What a tick tells, so that it isn't the shell.
pub(in crate::shell) struct Pulse {
    fired: bool,
}

pub(in crate::shell) struct Beat {
    pulse: Entity<Pulse>,
    /// Something other than the clock wants the shell drawn.
    asked: bool,
    full: Instant,
    _own: Subscription,
}

thread_local! {
    /// The views a tick is on its way to: one serves everything that moves in a window.
    static COMING: std::cell::RefCell<HashSet<EntityId>> = std::cell::RefCell::default();
    /// Each window's `Pulse`, by its shell.
    static PULSES: std::cell::RefCell<HashMap<EntityId, WeakEntity<Pulse>>> =
        std::cell::RefCell::default();
}

/// Since the clock was first read.
pub(super) fn elapsed() -> Duration {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed()
}

fn phase_at(elapsed: Duration, period: Duration) -> f32 {
    let period = period.as_secs_f64();
    ((elapsed.as_secs_f64() % period) / period) as f32
}

/// Where the light and the word's sweep are now (0–1 of their loop); None with motion off.
#[derive(Clone, Copy, Default)]
pub(super) struct Phase {
    pub light: Option<f32>,
    pub word: Option<f32>,
}

pub(super) fn phase() -> Phase {
    let now = elapsed();
    let of = |ms| crate::motion::ms(ms).map(|period| phase_at(now, period));
    Phase {
        light: of(LIGHT_MS),
        word: of(WORD_MS),
    }
}

/// How long until the logos' next pose; with motion off a second, for the time a card shows.
fn wait() -> Duration {
    let Some(turn) = crate::motion::ms(TURN_MS) else {
        return Duration::from_secs(1);
    };
    let step = turn.as_secs_f64() / FRAMES as f64;
    Duration::from_secs_f64((step - elapsed().as_secs_f64() % step).max(0.001))
}

/// The pose of the turning logos now (`chat_view/working.rs`), of [`FRAMES`]. None with motion
/// off.
pub(super) fn pose() -> Option<usize> {
    let turn = crate::motion::ms(TURN_MS)?;
    let at = (phase_at(elapsed(), turn) * FRAMES as f32) as usize;
    Some(at.min(FRAMES - 1))
}

/// Asks for the next frame, only while what it sits on is at work and on screen (a closed list, a
/// scrolled-away row or another page draw nothing). A window already animating draws the
/// moving things on its own frames.
pub(super) fn tick(look: cable::Look) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            if !due(look, bounds, window.content_mask().bounds) {
                return;
            }
            let holder = window.current_view();
            if !COMING.with_borrow_mut(|c| c.insert(holder)) {
                return;
            }
            // From now, not from when this frame began, or a slow frame would miss the next one.
            let wait = wait();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(wait).await;
                COMING.with_borrow_mut(|c| c.remove(&holder));
                cx.update(|cx| {
                    let pulse = PULSES.with_borrow(|p| p.get(&holder).and_then(|p| p.upgrade()));
                    match pulse {
                        Some(pulse) => pulse.update(cx, |p, cx| {
                            p.fired = true;
                            cx.notify();
                        }),
                        // Only what holds the icon: a `refresh` would draw every pane again
                        // too (#296).
                        None => cx.notify(holder),
                    }
                });
            })
            .detach();
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Whether what does `look` at `bounds` moves: at work, and in the part of the window that can be
/// `seen`. Nothing else keeps the clock going, or has the light drawn.
pub(super) fn due(look: cable::Look, bounds: Bounds<Pixels>, seen: Bounds<Pixels>) -> bool {
    look.moves() && seen.intersects(&bounds)
}

/// Whether a frame may take its chats from the last one: only the clock asked for it, and they
/// were drawn anew not long ago.
fn only_the_clock(fired: bool, asked: bool, since_full: Duration) -> bool {
    fired && !asked && since_full < FULL
}

impl Shell {
    /// Once per frame, first: whether only the clock asked for it.
    pub(in crate::shell) fn beat_frame(&mut self, cx: &mut Context<Self>) -> bool {
        let beat = self.sidebar.beat.get_or_insert_with(|| {
            let pulse = cx.new(|_| Pulse { fired: false });
            PULSES.with_borrow_mut(|p| {
                p.retain(|_, pulse| pulse.upgrade().is_some());
                p.insert(cx.entity_id(), pulse.downgrade())
            });
            Beat {
                pulse,
                asked: true,
                full: Instant::now(),
                _own: cx.observe_self(|this, _| {
                    if let Some(beat) = &mut this.sidebar.beat {
                        beat.asked = true;
                    }
                }),
            }
        });
        let fired = beat
            .pulse
            .update(cx, |p, _| std::mem::replace(&mut p.fired, false));
        let asked = std::mem::replace(&mut beat.asked, false);
        let alone = only_the_clock(fired, asked, beat.full.elapsed());
        if !alone {
            beat.full = Instant::now();
        }
        alone
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_phase_is_the_time_not_the_frames() {
        let at = |ms| phase_at(Duration::from_millis(ms), Duration::from_millis(LIGHT_MS));
        assert_eq!(at(0), 0.);
        assert!((at(700) - 0.25).abs() < 1e-5);
        // A redraw in between changes nothing, and the loop closes.
        assert_eq!(at(700), at(700 + LIGHT_MS));
        assert!(at(LIGHT_MS - 1) > 0.99);
    }

    #[test]
    fn nothing_ticks_without_a_working_card_on_screen() {
        use cable::Look::*;
        let at = |y: f32| Bounds::new(point(px(60.), px(y)), size(px(250.), px(54.)));
        let seen = Bounds::new(point(px(44.), px(80.)), size(px(280.), px(600.)));
        let ticks = |cards: &[(cable::Look, f32)]| cards.iter().any(|(l, y)| due(*l, at(*y), seen));
        assert!(!ticks(&[]));
        assert!(!ticks(&[
            (Rest, 100.),
            (Background, 156.),
            (NeedsYou, 212.),
            (Failed, 268.)
        ]));
        assert!(!ticks(&[(Working, 700.), (Working, 10.)]), "scrolled away");
        assert!(ticks(&[(Rest, 100.), (Working, 156.)]));
        assert!(ticks(&[(Working, 660.)]), "its top shows");
    }

    #[test]
    fn chats_are_drawn_from_the_last_frame_only_on_the_clocks_own() {
        let soon = Duration::from_millis(40);
        assert!(only_the_clock(true, false, soon));
        assert!(!only_the_clock(true, true, soon), "the shell changed too");
        assert!(!only_the_clock(false, false, soon), "someone else's frame");
        assert!(!only_the_clock(true, false, FULL), "it has been a while");
    }
}
