//! A dialog that closes (#300): the action is done and the keyboard is back at the click, and the
//! dialog fades out over its last few frames. It is an entity (a sign-in runs a program), so it
//! is let go by a timer and not by the next frame, which a hidden window never draws. Out of
//! reach meanwhile (`motion::inert`), and what it says after it closed isn't heard
//! ([`Shell::is_open`]).

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Modal, Shell};
use crate::motion::{Level, Pop, DIALOG};
use crate::tokens::cpx;

/// Where a dialog is: over the dimmed window, or at a point of it (the branch picker).
type Place = Option<Option<Point<Pixels>>>;

/// The open dialog's way in, and the one on its way out.
pub(super) struct Dialogs {
    /// The dialog drawn last, how far it is in, and where.
    shown: Option<(EntityId, Level)>,
    scrim: Level,
    going: Option<Going>,
    /// On what is drawn, to know whether the keyboard is still in the one that leaves.
    focus: Option<FocusHandle>,
}

struct Going {
    view: AnyView,
    place: Place,
    level: Level,
    /// Not drawn yet since it closed.
    fresh: bool,
    _let_go: Task<()>,
}

impl Default for Dialogs {
    fn default() -> Self {
        Dialogs {
            shown: None,
            scrim: Level::still(false),
            going: None,
            focus: None,
        }
    }
}

impl Modal {
    fn view(&self) -> AnyView {
        match self {
            Modal::NewPane(d) => d.clone().into(),
            Modal::Palette(d) => d.clone().into(),
            Modal::Folder(d) => d.clone().into(),
            Modal::Race(d) => d.clone().into(),
            Modal::Projects(d) => d.clone().into(),
            Modal::ChatSearch(d) => d.clone().into(),
            Modal::Quit(d) => d.clone().into(),
            Modal::NewProject(d) => d.clone().into(),
            Modal::Project(d) => d.clone().into(),
            Modal::Choice(d) => d.clone().into(),
            Modal::Branches(d, _) => d.clone().into(),
            Modal::RemoveWorktree(d) => d.clone().into(),
            Modal::Shortcuts(d) => d.clone().into(),
            Modal::Login(d) => d.clone().into(),
            Modal::Switch(d) => d.clone().into(),
            Modal::Account(d) => d.clone(),
        }
    }

    /// The branch picker is a popover, not a dialog over a dimmed window.
    fn place(&self) -> Place {
        match self {
            Modal::Branches(_, at) => Some(*at),
            _ => None,
        }
    }
}

impl Shell {
    /// Closes the open dialog, if any: gone for everything but the eye.
    pub(super) fn leave_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        cx.notify();
        // Only its looks stay: a sign-in still running ends now.
        if let Modal::Login(login) = &modal {
            login.update(cx, |l, _| l.cancel());
        }
        let view = modal.view();
        let shown = self.dialogs.shown.take();
        let Some((_, mut level)) = shown.filter(|(id, _)| *id == view.entity_id()) else {
            return;
        };
        level.turn(false, DIALOG);
        let Some(all) = crate::motion::ms(DIALOG.go) else {
            return;
        };
        let let_go = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(all).await;
            let _ = this.update(cx, |this, cx| {
                this.dialogs.going = None;
                cx.notify();
            });
        });
        self.dialogs.going = Some(Going {
            view,
            place: modal.place(),
            level,
            fresh: true,
            _let_go: let_go,
        });
    }

    /// Whether `dialog` is the open one: work it started may end just after it closed.
    pub(super) fn is_open(&self, dialog: EntityId) -> bool {
        (self.modal.as_ref()).is_some_and(|m| m.view().entity_id() == dialog)
    }

    /// The open dialog, the one that leaves, and the dimmed layer both share. `quit`: only the
    /// question before quitting (signed out, no other dialog shows).
    pub(super) fn dialog_layers(
        &mut self,
        quit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let focus = (self.dialogs.focus)
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let open = (self.modal.as_ref())
            .filter(|m| !quit || matches!(m, Modal::Quit(_)))
            .map(|m| (m.view(), m.place()));
        let mut layers = vec![];
        let dimmed = open.as_ref().is_some_and(|(_, place)| place.is_none());
        self.dialogs.scrim.turn(dimmed, DIALOG);
        let (dim, dimming) = self.dialogs.scrim.now(DIALOG);
        if dim > 0. {
            layers.push(
                div()
                    .absolute()
                    .inset_0()
                    .bg(hsla(0., 0., 0., 0.45 * dim))
                    .child(crate::motion::keep_ticking_while(dimming))
                    .into_any_element(),
            );
        }
        if let Some(going) = &mut self.dialogs.going {
            let fresh = std::mem::take(&mut going.fresh);
            let (level, moving) = going.level.now(DIALOG);
            let (view, place) = (going.view.clone(), going.place);
            if fresh && focus.contains_focused(window, cx) {
                window.blur(cx);
            }
            if moving {
                let pop = Pop::at(level, moving, true);
                layers.push(match place {
                    Some(at) => self.branch_popover(view, at, pop, window, cx),
                    None => modal_card(view, pop).into_any_element(),
                });
            }
        }
        if let Some((view, place)) = open {
            let id = view.entity_id();
            let level = match self.dialogs.shown {
                Some((was, level)) if was == id => level,
                _ => {
                    let mut level = Level::still(false);
                    level.turn(true, DIALOG);
                    level
                }
            };
            self.dialogs.shown = Some((id, level));
            let (level, moving) = level.now(DIALOG);
            let pop = Pop::at(level, moving, false);
            let el = match place {
                Some(at) => self.branch_popover(view, at, pop, window, cx),
                None => modal_card(view, pop)
                    .occlude()
                    // The keyboard goes where closing puts it, not to what is under the click.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.prevent_default();
                            this.close_modal(window, cx)
                        }),
                    )
                    .into_any_element(),
            };
            layers.push(
                div()
                    .absolute()
                    .inset_0()
                    .track_focus(&focus)
                    .child(el)
                    .into_any_element(),
            );
        } else {
            self.dialogs.shown = None;
        }
        layers
    }

    /// The branch picker as a popover (`.cm.bp`, `BranchPicker.tsx`): over a clear scrim, at
    /// the button or menu it came from and kept 8px inside the window; from the palette,
    /// centred 80px from the top.
    fn branch_popover(
        &self,
        picker: AnyView,
        at: Option<Point<Pixels>>,
        pop: Pop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let size = window.viewport_size();
        // `.cm.bp` is 360px; the list keeps 360px of height free below `at`.
        let w = cpx(360.);
        let edge = cpx(8.);
        let pos = match at {
            Some(at) => point(
                at.x.min(size.width - w - edge).max(edge),
                at.y.min(size.height - cpx(360.) - edge).max(edge),
            ),
            None => point(((size.width - w) / 2.).max(edge), cpx(80.)),
        };
        div()
            .when(!pop.going(), |d| {
                d.child(
                    deferred(
                        anchored().position(point(px(0.), px(0.))).child(
                            div()
                                .id("branch-scrim")
                                .occlude()
                                .w(size.width)
                                .h(size.height)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| this.close_modal(window, cx)),
                                ),
                        ),
                    )
                    .with_priority(2),
                )
            })
            .child(
                deferred(
                    anchored()
                        .position(pos)
                        .snap_to_window_with_margin(edge)
                        .child(
                            pop.wrap(picker)
                                .id(SharedString::from("branch-pop"))
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                        ),
                )
                .with_priority(3),
            )
            .into_any_element()
    }
}

/// How far a dialog moves as it comes and goes (`pol-pop`, CSS px).
const RISE: f32 = 6.;

/// A dialog in its place over the window, as far as it is in.
fn modal_card(view: AnyView, pop: Pop) -> Stateful<Div> {
    div()
        .id("overlay")
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .pt(cpx(64.))
        .child(
            pop.wrap(view)
                .relative()
                .top(cpx(RISE * (1. - pop.level())))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        )
}
