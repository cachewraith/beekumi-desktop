//! The icon picker's part for a person's own icons (#295): adding one from a file, and removing
//! one. Reading and keeping the file is `beekumi-icons`.

use beekumi_core::paths::current_user_data_dir;
use beekumi_i18n::t;
use beekumi_icons::ImportError;

use super::*;
use crate::colour_icon::forget_own;

pub(super) fn kept() -> Vec<String> {
    beekumi_icons::list(&beekumi_icons::dir(&current_user_data_dir()))
}

/// Why a file was not taken, in the person's words.
fn said(e: ImportError) -> SharedString {
    let mb = |bytes: u64| bytes / (1024 * 1024);
    match e {
        ImportError::Unreadable => t!("That file can't be read.").into(),
        ImportError::FileTooBig => t!(
            "That file is too big for an icon: at most {most} MB, and {svg} MB for an SVG.",
            most = mb(beekumi_icons::FILE_MAX),
            svg = mb(beekumi_icons::SVG_MAX)
        )
        .into(),
        ImportError::PictureTooBig => t!(
            "That picture is too big for an icon: at most {side} × {side} pixels.",
            side = beekumi_icons::SIDE_MAX
        )
        .into(),
        ImportError::NotAnIcon => {
            t!("That can't be shown as an icon. Use SVG, PNG, JPG, WebP or ICO.").into()
        }
        ImportError::TooComplex => {
            t!("That SVG is too complex to use as an icon. Save it as a PNG and add that.").into()
        }
        ImportError::NotKept => t!("A copy of that file couldn't be saved.").into(),
    }
}

/// The footer's "Add from computer…".
pub(super) fn add_button(p: &Pal, hover: Hsla, cx: &mut Context<Shell>) -> Stateful<Div> {
    let tx = p.tx;
    div()
        .id("pip-add")
        .tab_ring(p.acct)
        .a11y_button(t!("Add from computer…"))
        .relative()
        .flex_none()
        .h(z(30.))
        .px(z(10.))
        .flex()
        .items_center()
        .rounded(crate::tokens::r2())
        .cursor_pointer()
        .text_color(p.mu)
        .child(crate::motion::glow(None, hover, crate::tokens::r2()))
        .hover(move |d| d.text_color(tx))
        .child(t!("Add from computer…"))
        .on_click(cx.listener(|this, _, window, cx| this.add_own_icon(window, cx)))
}

/// The small cross on the corner of an own icon's cell, shown while the cell is pointed at.
pub(super) fn remove_button(id: &str, p: &Pal, cx: &mut Context<Shell>) -> Stateful<Div> {
    let gone = id.to_string();
    let tip = t!("Remove from your icons").to_string();
    div()
        .id(SharedString::from(format!("pip-remove-{id}")))
        .a11y_button(t!("Remove from your icons"))
        .absolute()
        .top(z(1.))
        .right(z(1.))
        .size(z(16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::tokens::r2())
        .bg(p.panel)
        .cursor_pointer()
        .opacity(0.)
        .group_hover("pip-cell", |s| s.opacity(1.))
        .tooltip(move |window, cx| crate::tooltip::tip(tip.clone()).build(window, cx))
        .child(crate::motion::press(crate::tokens::r2()))
        .child(glyph(Glyph::Close, 12., p.mu, p.panel))
        .on_click(cx.listener(move |this, _, _, cx| {
            // Not also a pick of the icon under it.
            cx.stop_propagation();
            this.remove_own_icon(gone.clone(), cx);
        }))
}

impl Shell {
    fn add_own_icon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.sidebar.picker.as_ref().map(|pk| pk.ws.clone()) else {
            return;
        };
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("Choose an icon").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = pick.await else {
                return;
            };
            let Some(file) = paths.into_iter().next() else {
                return;
            };
            let dir = beekumi_icons::dir(&current_user_data_dir());
            let done = cx
                .background_spawn(async move {
                    let program = std::env::current_exe().map_err(|_| ImportError::NotAnIcon)?;
                    beekumi_icons::import(&dir, &file, &program)
                })
                .await;
            let _ = this.update(cx, |this, cx| this.own_icon_added(ws, done, cx));
        })
        .detach();
    }

    /// The new icon goes to the project it was added for; a refusal is said in the picker.
    fn own_icon_added(
        &mut self,
        ws: String,
        done: Result<String, ImportError>,
        cx: &mut Context<Self>,
    ) {
        match done {
            Ok(id) => {
                forget_own(&id);
                self.sidebar.picker.take_if(|pk| pk.ws == ws);
                self.update(cx, |c| {
                    if let Some(w) = c.workspaces.iter_mut().find(|w| w.id == ws) {
                        w.icon = id;
                    }
                });
            }
            Err(e) => {
                if let Some(pk) = self.sidebar.picker.as_mut() {
                    pk.notice = Some(said(e));
                }
            }
        }
        cx.notify();
    }

    /// Deletes the copy; a project that used it shows the plain folder again.
    pub(super) fn remove_own_icon(&mut self, id: String, cx: &mut Context<Self>) {
        beekumi_icons::remove(&beekumi_icons::dir(&current_user_data_dir()), &id);
        forget_own(&id);
        if let Some(pk) = self.sidebar.picker.as_mut() {
            pk.own = kept();
            pk.cursor = 0;
        }
        self.update(cx, |c| {
            for w in c.workspaces.iter_mut().filter(|w| w.icon == id) {
                w.icon.clear();
            }
        });
        cx.notify();
    }
}
