//! Where each pane of the grid is (#310): a layout change (split, close, zoom, another tab, the
//! right panel) is drawn at its final boxes in the very next frame. The boxes are the flex
//! layout's own math, so the tab rows and the panes know their width before they are laid out,
//! and a dragged tab the place under it. The grid's own size is last frame's, less what the
//! window and the right panel changed since.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use beekumi_core::config::LayoutNode;
use beekumi_core::types::SplitDir;
use gpui_kit::*;

/// Each pane's (and slot's) box, relative to the grid.
pub(super) type Boxes = HashMap<String, Bounds<Pixels>>;

/// The id a layout slot ("New pane here") goes by among the panes.
pub(super) fn slot_key(slot_id: &str) -> String {
    format!("slot:{slot_id}")
}

/// Every pane's (and slot's) box in a layout laid out in `rect`, as the grid's flex rows do
/// it: each child's basis is its share of the extent, a `gap` between, and the
/// overflow (or room left) shared out as `flex-shrink: 1` / `flex-grow: 1` do.
pub(super) fn layout_boxes(
    node: &LayoutNode,
    rect: Bounds<Pixels>,
    gap: Pixels,
    out: &mut Vec<(String, Bounds<Pixels>)>,
) {
    match node {
        LayoutNode::Pane { pane_id, .. } => out.push((pane_id.clone(), rect)),
        LayoutNode::Empty { slot_id } => out.push((slot_key(slot_id), rect)),
        LayoutNode::Split {
            dir,
            sizes,
            children,
        } => {
            let row = *dir == SplitDir::Row;
            let extent = f32::from(if row {
                rect.size.width
            } else {
                rect.size.height
            });
            let n = children.len();
            if n == 0 {
                return;
            }
            let basis: Vec<f32> = children
                .iter()
                .enumerate()
                .map(|(i, _)| extent * sizes.get(i).copied().unwrap_or(0.) as f32 / 100.)
                .collect();
            let sum: f32 = basis.iter().sum();
            let free = extent - sum - (n - 1) as f32 * f32::from(gap);
            let mut at = 0f32;
            for (i, child) in children.iter().enumerate() {
                let len = if free >= 0. {
                    basis[i] + free / n as f32
                } else if sum > 0. {
                    basis[i] + free * basis[i] / sum
                } else {
                    0.
                }
                .max(0.);
                let b = if row {
                    Bounds::new(
                        point(rect.origin.x + px(at), rect.origin.y),
                        size(px(len), rect.size.height),
                    )
                } else {
                    Bounds::new(
                        point(rect.origin.x, rect.origin.y + px(at)),
                        size(rect.size.width, px(len)),
                    )
                };
                layout_boxes(child, b, gap, out);
                at += len + f32::from(gap);
            }
        }
    }
}

/// The grid as it was last drawn: its box in the window, the window's size and the width the
/// sidebar's list and the right panel took beside it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drawn {
    bounds: Bounds<Pixels>,
    window: Size<Pixels>,
    taken: Pixels,
}

impl Drawn {
    /// The grid's size in a window of `window` with `taken` of it going to what is beside it.
    fn size_in(&self, window: Size<Pixels>, taken: Pixels) -> Size<Pixels> {
        let was = self.bounds.size;
        size(
            (was.width + window.width - self.window.width + self.taken - taken).max(px(0.)),
            (was.height + window.height - self.window.height).max(px(0.)),
        )
    }
}

#[derive(Default)]
pub(super) struct GridBoxes {
    /// This frame's boxes on screen; a zoomed pane's alone.
    shown: Boxes,
    /// Other places are on screen than the frame before.
    moved: bool,
    drawn: Rc<Cell<Option<Drawn>>>,
}

impl GridBoxes {
    /// The boxes a layout gives in a grid of `grid`, `gap` between two panes; zoomed, the one
    /// pane has all of it and the others aren't there.
    fn of(
        layout: Option<&LayoutNode>,
        zoomed: Option<&str>,
        grid: Size<Pixels>,
        gap: Pixels,
    ) -> Boxes {
        let all = Bounds::new(Point::default(), grid);
        if let Some(z) = zoomed {
            return Boxes::from([(z.to_string(), all)]);
        }
        let mut boxes = vec![];
        if let Some(l) = layout {
            layout_boxes(l, all, gap, &mut boxes);
        }
        boxes.into_iter().collect()
    }

    /// Takes this frame's layout. Until the grid was drawn once nothing has a box.
    pub(super) fn lay(
        &mut self,
        layout: Option<&LayoutNode>,
        zoomed: Option<&str>,
        gap: Pixels,
        window: Size<Pixels>,
        taken: Pixels,
    ) {
        let shown: Boxes = (self.drawn.get())
            .map(|d| Self::of(layout, zoomed, d.size_in(window, taken), gap))
            .unwrap_or_default();
        self.moved =
            shown.len() != self.shown.len() || shown.keys().any(|k| !self.shown.contains_key(k));
        self.shown = shown;
    }

    /// An invisible layer under the grid that keeps its box; one more frame when it isn't the
    /// one this frame was laid out for (a bar came over the grid, the sidebar folds).
    pub(super) fn measure(&self, window: Size<Pixels>, taken: Pixels) -> impl IntoElement {
        let drawn = self.drawn.clone();
        canvas(
            move |bounds, w, cx| {
                let now = Drawn {
                    bounds,
                    window,
                    taken,
                };
                let was = drawn.replace(Some(now));
                let meant = was.map(|d| d.size_in(window, taken));
                if meant.is_none_or(|m| !near(m, bounds.size)) {
                    crate::page::redraw_soon(w, cx);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// A pane opened, closed, zoomed or gave its place to another tab in this frame.
    pub(super) fn moved(&self) -> bool {
        self.moved
    }

    /// Where the grid is in the window.
    pub(super) fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.drawn.get().map(|d| d.bounds)
    }

    /// The box this frame gives a pane or a slot.
    pub(super) fn get(&self, key: &str) -> Option<Bounds<Pixels>> {
        self.shown.get(key).copied()
    }

    /// The place drawn at a point of the grid, and its box.
    pub(super) fn over(&self, at: Point<Pixels>) -> Option<(String, Bounds<Pixels>)> {
        (self.shown.iter())
            .find(|(_, b)| b.contains(&at))
            .map(|(id, b)| (id.clone(), *b))
    }
}

/// The same to the pixel.
fn near(a: Size<Pixels>, b: Size<Pixels>) -> bool {
    let off = |a: Pixels, b: Pixels| f32::from(a - b).abs() >= 1.;
    !off(a.width, b.width) && !off(a.height, b.height)
}

#[cfg(test)]
mod tests {
    use super::{layout_boxes, Drawn, GridBoxes};
    use beekumi_core::config::LayoutNode;
    use beekumi_core::types::SplitDir;
    use gpui_kit::{point, px, size, Bounds, Pixels, Point, Size};

    fn pane(id: &str) -> LayoutNode {
        LayoutNode::Pane {
            pane_id: id.into(),
            tabs: vec![],
        }
    }

    #[test]
    fn boxes_follow_the_flex_rows() {
        let l = LayoutNode::Split {
            dir: SplitDir::Row,
            sizes: vec![50., 50.],
            children: vec![pane("a"), pane("b")],
        };
        let mut out = vec![];
        layout_boxes(
            &l,
            Bounds::new(Point::default(), size(px(1001.), px(500.))),
            px(1.),
            &mut out,
        );
        let a = out[0].1;
        let b = out[1].1;
        // 1001px less the 1px hairline, shared by share.
        assert_eq!(f32::from(a.size.width), 500.);
        assert_eq!(f32::from(b.origin.x), 501.);
        assert_eq!(f32::from(b.size.width), 500.);
        assert_eq!(f32::from(b.size.height), 500.);
    }

    /// A CLI starts at its box's size: a column too many would make it draw twice (#296).
    #[test]
    fn cards_leave_their_gap_between_the_boxes() {
        let l = LayoutNode::Split {
            dir: SplitDir::Row,
            sizes: vec![25., 25., 50.],
            children: vec![pane("a"), pane("b"), pane("c")],
        };
        let boxes = GridBoxes::of(Some(&l), None, size(px(816.), px(500.)), px(8.));
        let at = |id: &str| {
            let b = boxes[id];
            (f32::from(b.origin.x), f32::from(b.size.width))
        };
        assert_eq!(at("a"), (0., 200.));
        assert_eq!(at("b"), (208., 200.));
        assert_eq!(at("c"), (416., 400.));
    }

    /// A grid drawn once at 1001x500 in a window of 1200x600, with no panel.
    fn drawn() -> GridBoxes {
        let g = GridBoxes::default();
        g.drawn.set(Some(Drawn {
            bounds: Bounds::new(point(px(180.), px(40.)), size(px(1001.), px(500.))),
            window: WINDOW,
            taken: px(0.),
        }));
        g
    }

    const WINDOW: Size<Pixels> = Size {
        width: px(1200.),
        height: px(600.),
    };

    fn at(g: &GridBoxes, id: &str) -> Option<(f32, f32, f32)> {
        let b = g.get(id)?;
        let (x, size) = (b.origin.x, b.size);
        Some((f32::from(x), f32::from(size.width), f32::from(size.height)))
    }

    fn two() -> LayoutNode {
        LayoutNode::Split {
            dir: SplitDir::Row,
            sizes: vec![50., 50.],
            children: vec![pane("a"), pane("b")],
        }
    }

    #[test]
    fn a_layout_change_gives_the_final_boxes_at_once() {
        let mut g = drawn();
        let none = px(0.);
        g.lay(Some(&pane("a")), None, px(1.), WINDOW, none);
        assert_eq!(at(&g, "a"), Some((0., 1001., 500.)));
        // Split, zoom and back, close: no frame between.
        g.lay(Some(&two()), None, px(1.), WINDOW, none);
        assert!(g.moved());
        assert_eq!(at(&g, "a"), Some((0., 500., 500.)));
        assert_eq!(at(&g, "b"), Some((501., 500., 500.)));
        // The same places again, wider or not: nothing came or went.
        g.lay(Some(&two()), None, px(1.), WINDOW, px(100.));
        assert!(!g.moved());
        g.lay(Some(&two()), Some("b"), px(1.), WINDOW, none);
        assert_eq!(at(&g, "b"), Some((0., 1001., 500.)));
        assert_eq!(at(&g, "a"), None);
        assert_eq!(g.over(point(px(10.), px(10.))).unwrap().0, "b");
        g.lay(Some(&two()), None, px(1.), WINDOW, none);
        assert_eq!(g.over(point(px(10.), px(10.))).unwrap().0, "a");
        g.lay(Some(&pane("b")), None, px(1.), WINDOW, none);
        assert_eq!(at(&g, "b"), Some((0., 1001., 500.)));
        assert_eq!(at(&g, "a"), None);
    }

    /// The panes know their width in the frame that opens the panel, not one later.
    #[test]
    fn the_panel_and_the_window_change_the_boxes_in_the_same_frame() {
        let mut g = drawn();
        g.lay(Some(&two()), None, px(1.), WINDOW, px(400.));
        assert_eq!(at(&g, "b"), Some((301., 300., 500.)));
        let bigger = size(px(1300.), px(700.));
        g.lay(Some(&two()), None, px(1.), bigger, px(0.));
        assert_eq!(at(&g, "a"), Some((0., 550., 600.)));
        // Never drawn: nothing to go by.
        let mut new = GridBoxes::default();
        new.lay(Some(&two()), None, px(1.), WINDOW, px(0.));
        assert_eq!(at(&new, "a"), None);
    }
}
