//! How wide a chat and its message box are in the room its pane gives them, before they are laid
//! out (`ChatView::set_room`, #310).

use super::side::{PANEL_MOST, PANEL_W};

/// The chat's own width (px; the side chat docks beside it) and its box's inside its edge (CSS
/// px, as `box_w` measures it). `lane` is the most the box takes, in px.
pub(super) fn of(room: f32, zoom: f32, lane: f32, side: bool) -> (f32, f32) {
    let panel = if side {
        (PANEL_W * zoom).min(room * PANEL_MOST)
    } else {
        0.
    };
    let chat = (room - panel).max(0.);
    // 20px each side (`px_5`), and the box's 1px edge.
    let boxed = (chat - 40. * zoom).min(lane) - 2.;
    (chat, (boxed / zoom).max(1.))
}

#[cfg(test)]
mod tests {
    use super::of;

    #[test]
    fn the_box_is_as_wide_as_its_room_or_its_lane() {
        assert_eq!(of(500., 1., 760., false), (500., 458.));
        assert_eq!(of(1400., 1., 760., false), (1400., 758.));
        assert_eq!(of(1000., 2., 1520., false), (1000., 459.));
    }

    #[test]
    fn the_side_chat_takes_its_part() {
        assert_eq!(of(1000., 1., 760., true), (640., 598.));
        assert_eq!(of(500., 1., 760., true), (200., 158.));
        // No room at all is not "not measured yet" (0).
        assert_eq!(of(10., 1., 760., false).1, 1.);
    }
}
