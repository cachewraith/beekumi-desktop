//! The run's timeline (#191, back after #291 with #297) and its folded line (#181): a
//! hairline down the gutter, one dot per step (grey done, red failed or denied, amber asked,
//! mint and blinking while it runs, hollow stopped), and "4 earlier steps" as a hollow node that
//! opens the run. The chat and its side chat draw it.

use super::cards::CardHost as _;
use super::steps::{RowPlan, RunHead};
use super::ChatView;
use crate::tokens::cpx;
use beekumi_chat::present::{tool_state, ToolState};
use beekumi_chat::ChatItem;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Where a step's words start, the line's x, and where the run's line starts (CSS px).
const GUTTER: f32 = 26.;
pub(super) const LINE_X: f32 = 12.;
const RUN_PAD: f32 = 20.;

/// A dot centred on the line in a row, in window px: whole device pixels, so the line and the
/// dot share one centre at any zoom and screen scale.
#[derive(Debug, PartialEq)]
pub(super) struct Spine {
    pub line_left: f32,
    pub line_w: f32,
    pub dot_left: f32,
    pub dot_top: f32,
    pub dot: f32,
    /// The dot's middle: where a run's line starts and ends.
    pub mid: f32,
}

/// `zoom` is Settings → Zoom, `scale` the screen's device pixels per window px, `height` the
/// row's and `dot` the dot's size in CSS px.
pub(super) fn spine(zoom: f32, scale: f32, height: f32, dot: f32) -> Spine {
    let k = zoom * scale;
    let line_w = k.round().max(1.);
    let line_left = (LINE_X * k - line_w / 2.).round();
    // As even or odd as the line, so both sides of the dot are the same.
    let mut size = (dot * k).round();
    if (size - line_w) % 2. != 0. {
        size += 1.;
    }
    let dot_top = ((height * k - size) / 2.).round();
    let back = |v: f32| v / scale;
    Spine {
        line_left: back(line_left),
        line_w: back(line_w),
        dot_left: back(line_left - (size - line_w) / 2.),
        dot_top: back(dot_top),
        dot: back(size),
        mid: back(dot_top + size / 2.),
    }
}

/// A step's row height at the chosen density (CSS px).
fn row_h(cx: &App) -> f32 {
    super::cards::STEP_H * crate::theme::density(cx)
}

/// A row of a run on its timeline: the gutter with the line and the step's dot. `key` keeps
/// the blinking dots of a chat and its side chat apart. `mid`, where the dot sits below the
/// row's top (CSS px) when the row isn't a step's line.
pub(super) fn on_timeline(
    key: &str,
    item: &ChatItem,
    plan: &RowPlan,
    mid: Option<f32>,
    scale: f32,
    row: AnyElement,
    cx: &App,
) -> AnyElement {
    if plan.run.is_none() {
        return row;
    }
    let theme = cx.theme();
    let (color, size, blink) = match item {
        ChatItem::Tool(t) => match tool_state(t, plan.current) {
            ToolState::Error | ToolState::Denied => (theme.danger, 5., false),
            ToolState::Waiting => (theme.warning, 5., false),
            ToolState::Running => (crate::theme::working(cx), 5., true),
            ToolState::Stopped => (theme.input, 7., false),
            ToolState::Done => (theme.muted_foreground.opacity(0.7), 5., false),
        },
        _ => (theme.input, 4., false),
    };
    let hollow = size == 7.;
    let height = mid.map_or_else(|| row_h(cx), |m| m * 2.);
    let s = spine(crate::tokens::zoom(), scale, height, size);
    let line_top = if plan.cont { 0. } else { s.mid };
    let line = div()
        .absolute()
        .left(px(s.line_left))
        .top(px(line_top))
        .w(px(s.line_w))
        .bg(theme.input)
        .map(|d| {
            if plan.end {
                d.h(px(s.mid - line_top))
            } else {
                d.bottom_0()
            }
        });
    let dot = div()
        .absolute()
        .left(px(s.dot_left))
        .top(px(s.dot_top))
        .size(px(s.dot))
        .rounded_full()
        .map(|d| {
            if hollow {
                d.border_1().border_color(color)
            } else {
                d.bg(color)
            }
        });
    let dot = if blink {
        crate::motion::looping(
            dot,
            SharedString::from(format!("blink-{key}-{}", item.id())),
            1200,
            0.,
            |t| t,
            |d, t| d.opacity(1. - 0.65 * (1. - (t * 2. - 1.).abs())),
        )
    } else {
        dot.into_any_element()
    };
    div()
        .relative()
        .pl(cpx(GUTTER))
        // A run of one row has no line, only its dot.
        .when(plan.cont || !plan.end, |d| d.child(line))
        .child(dot)
        .child(row)
        .into_any_element()
}

impl ChatView {
    /// The folded run as one line: what it did, what failed, a chevron; it opens the run.
    pub(super) fn run_line(
        &self,
        ix: usize,
        h: &RunHead,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let id = self.thread.items[ix].id().to_string();
        let key = format!("run:{id}");
        let fa = crate::theme::faint(cx);
        let (fill, tx) = (theme.foreground.opacity(0.06), theme.foreground);
        // `.ct-sum`: "label, <em>N failed</em>" on one ellipsized line, the whole of it as the
        // title; `--tx` while hovered or open.
        let tip: SharedString = if h.failed.is_empty() {
            h.label.clone().into()
        } else {
            format!("{}, {}", h.label, h.failed).into()
        };
        let sum = {
            let text = tip.clone();
            let red = (
                h.label.len() + 2..text.len(),
                HighlightStyle {
                    color: Some(theme.danger),
                    ..Default::default()
                },
            );
            div().min_w_0().truncate().child(if h.failed.is_empty() {
                StyledText::new(text)
            } else {
                StyledText::new(text).with_highlights(vec![red])
            })
        };
        let node = spine(crate::tokens::zoom(), scale, row_h(cx), 7.);
        div()
            .id(SharedString::from(format!("runl-{id}")))
            .role(Role::Button)
            .aria_label(h.label.clone())
            .aria_expanded(h.open)
            .relative()
            .h(cpx(row_h(cx)))
            .pl(cpx(RUN_PAD))
            .pr(cpx(super::cards::STEP_PAD))
            .flex()
            .items_center()
            .gap(cpx(8.))
            .rounded(crate::tokens::radius(crate::tokens::R2))
            .text_size(cpx(13.))
            .text_color(if h.open {
                theme.foreground
            } else {
                theme.muted_foreground
            })
            .cursor_pointer()
            .child(crate::motion::glow(
                None,
                fill,
                crate::tokens::radius(crate::tokens::R2),
            ))
            .hover(|d| d.text_color(tx))
            .tooltip(move |window, cx| crate::tooltip::tip(tip.clone()).build(window, cx))
            .when(h.down, |d| {
                let top = node.dot_top + node.dot;
                d.child(
                    div()
                        .absolute()
                        .left(px(node.line_left))
                        .top(px(top))
                        .bottom_0()
                        .w(px(node.line_w))
                        .bg(theme.input),
                )
            })
            .child(
                div()
                    .absolute()
                    .left(px(node.dot_left))
                    .top(px(node.dot_top))
                    .size(px(node.dot))
                    .rounded_full()
                    .border_1()
                    .border_color(theme.input),
            )
            .child(super::ic::chevron(
                format!("{}-runchev-{ix}", self.pane_id),
                h.open,
                12.,
                fa,
            ))
            .child(sum)
            // `.ct-time` (`RunLine.tsx`): the run's total time once done, from 2s; 12px `--fa`
            // with tabular figures, 12px after the line (the row's 8px gap + 4px).
            .when(h.ms > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .ml(cpx(4.))
                        .text_size(cpx(12.))
                        .text_color(fa)
                        .font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
                        .child(beekumi_chat::present::format_duration(h.ms as f64)),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_opened(&key, cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::spine;
    // `gpui_kit::*` has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn at_100_percent_the_dot_is_2_19s() {
        let s = spine(1., 1., 30., 5.);
        assert_eq!((s.line_left, s.line_w, s.dot), (12., 1., 5.));
        assert_eq!((s.dot_left, s.dot_top), (10., 13.));
        assert_eq!(spine(1., 1., 26., 7.).dot_top, 10.);
    }

    #[test]
    fn line_and_dot_share_a_centre_on_whole_device_pixels() {
        for zoom in [0.8, 1., 1.1, 1.25, 1.5, 2.] {
            for scale in [1., 1.25, 1.5, 1.75, 2.] {
                for height in [22.1, 26., 29.9] {
                    for dot in [4., 5., 7.] {
                        let s = spine(zoom, scale, height, dot);
                        let device = |v: f32| v * scale;
                        for v in [s.line_left, s.line_w, s.dot_left, s.dot_top, s.dot] {
                            assert!((device(v) - device(v).round()).abs() < 1e-3, "{s:?}");
                        }
                        let line = s.line_left + s.line_w / 2.;
                        assert!((s.dot_left + s.dot / 2. - line).abs() < 1e-3, "{s:?}");
                        // Within a device pixel of the row's middle.
                        assert!(device((s.mid - height * zoom / 2.).abs()) <= 1., "{s:?}");
                    }
                }
            }
        }
    }
}
