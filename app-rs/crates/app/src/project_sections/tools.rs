//! The project page's Agent tools section: what the project's agents may do through Beekumi
//! itself (#281, #298), a switch each. Both are off until the user turns them on, and hold for
//! this project alone.

use beekumi_core::agent_tools::chats;
use beekumi_core::config::Config;
use beekumi_i18n::t;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{workspace, SectionEvent};
use crate::a11y::A11y as _;
use crate::page::{line, pal, tight_head, z, Tight};
use crate::switch::Switch;

pub struct ToolsSection {
    ws_id: String,
    preview: bool,
    chats: bool,
    /// The tools work on this computer only.
    here: bool,
    tight: Tight,
}

impl EventEmitter<SectionEvent> for ToolsSection {}

impl ToolsSection {
    pub fn new(config: &Config, ws_id: String, tight: Tight) -> Self {
        let mut s = ToolsSection {
            ws_id,
            preview: false,
            chats: false,
            here: false,
            tight,
        };
        s.read(config);
        s
    }

    fn read(&mut self, config: &Config) {
        if let Some(w) = workspace(config, &self.ws_id) {
            self.here = w.machine_id.is_none();
            (self.preview, self.chats) = (w.preview.agent, chats::switched(w));
        }
    }

    pub fn set_data(&mut self, config: &Config, cx: &mut Context<Self>) {
        self.read(config);
        cx.notify();
    }

    /// One row, a switch as a whole: Tab reaches it, Space and Enter turn it.
    fn row(
        &self,
        id: &'static str,
        title: &'static str,
        explain: &'static str,
        on: bool,
        change: fn(String, bool) -> SectionEvent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = pal(cx);
        div()
            .id(id)
            .child(crate::motion::press(crate::tokens::r2()))
            .role(Role::Switch)
            .aria_label(title)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .map(|d| line(d, 40., cx))
            .tab_ring(cx.theme().ring)
            .rounded(crate::tokens::r2())
            .py(z(8.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| cx.emit(change(this.ws_id.clone(), !on))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().child(title))
                    .child(
                        div()
                            .text_size(z(12.))
                            .line_height(relative(1.5))
                            .text_color(p.fa)
                            .child(explain),
                    ),
            )
            .child(
                Switch::new(SharedString::from(format!("{id}-sw")))
                    .color(crate::theme::accent(cx))
                    .accessibility_label(title)
                    .checked(on),
            )
    }
}

impl Render for ToolsSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.here {
            return div().id("ptools");
        }
        let note = t!("What this project’s agents may use").to_string();
        div()
            .id("ptools")
            .role(Role::Group)
            .aria_label(t!("Agent tools"))
            .flex()
            .flex_col()
            .child(tight_head(
                t!("Agent tools"),
                Some(note),
                None,
                self.tight.get(),
                cx,
            ))
            .child(self.row(
                "ptools-preview",
                t!("Let agents use the preview"),
                t!("They can open, read and click pages of this computer in the project’s Preview."),
                self.preview,
                SectionEvent::PreviewTools,
                cx,
            ))
            .child(self.row(
                "ptools-chats",
                t!("Let chats read each other"),
                t!("Each chat can list, read and search the project’s other chats, open or closed. It can’t write to them. Chats that already run get the tools at their next start."),
                self.chats,
                SectionEvent::ChatTools,
                cx,
            ))
    }
}
