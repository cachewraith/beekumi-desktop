//! A text view in a box that takes its text's width: a sent message's bubble (#304). GPUI
//! answers "how wide would you like to be" with the size of the last layout it has of a text,
//! whatever width that was wrapped at, and gpui-base keeps a paragraph's layout for the next
//! frame. So a bubble drawn in a narrow pane stayed that narrow in a wide one. Of two views of
//! one text in a frame only the first gets the kept layouts: a spare one asks for them here and
//! is never drawn, and the one that is measures its text anew.

use gpui_kit::component::text::TextView;
use gpui_kit::*;

/// The view `F` makes, as wide as its text where the box allows it.
pub(super) struct Fitted<F>(pub(super) F);

impl<F: Fn(&App) -> TextView + 'static> IntoElement for Fitted<F> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<F: Fn(&App) -> TextView + 'static> Element for Fitted<F> {
    type RequestLayoutState = AnyElement;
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
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        // Both the same: another style would have the view lay itself out again every frame.
        let mut spare = (self.0)(cx).into_any_element();
        spare.request_layout(window, cx);
        let mut view = (self.0)(cx).into_any_element();
        (view.request_layout(window, cx), view)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        view: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        view.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        view: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        view.paint(window, cx);
    }
}
