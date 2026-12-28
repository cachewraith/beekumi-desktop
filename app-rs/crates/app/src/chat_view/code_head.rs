//! The room a code block's head has (#305). gpui-base puts a block's actions in a slot 8px in
//! from its top-right corner, as wide as what is in it, and says nothing of the block's width.
//! But it offers the slot all the room up to the block's left edge, and [`BlockWidth`] takes it: the head fits its own
//! block, also one in a quote or a list, which is narrower than the message.

use gpui_kit::*;

/// As wide as it may be, and no height.
pub(super) struct BlockWidth;

impl IntoElement for BlockWidth {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for BlockWidth {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let id = window.request_measured_layout(Style::default(), |known, available, _, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(w) => w,
                _ => px(0.),
            });
            size(width, px(0.))
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}
