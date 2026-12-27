//! An icon to pixels: BGRA with straight alpha, which is what GPUI's `RenderImage` holds (its
//! shaders multiply by alpha themselves).

use image::{Frame, RgbaImage};
use resvg::{tiny_skia, usvg};

/// The side of the largest drawing made, in device pixels.
const SIDE_MAX: u32 = 1024;

/// How a turning icon stands: its scale and its turn in degrees about the centre.
#[derive(Clone, Copy)]
pub struct Pose {
    pub scale: f32,
    pub turn: f32,
}

impl Pose {
    pub const STILL: Pose = Pose {
        scale: 1.,
        turn: 0.,
    };
}

/// An icon ready to be drawn at any size.
pub struct Art(usvg::Tree);

impl Art {
    /// An SVG. Nothing outside it is read: every `href` to a file or an address is dropped.
    pub fn svg(bytes: &[u8]) -> Option<Art> {
        let mut opt = usvg::Options::default();
        opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
        usvg::Tree::from_data(bytes, &opt).ok().map(Art)
    }

    /// The icon fitted, unstretched, into a `side`×`side` square in the middle of a
    /// `canvas`×`canvas` picture, in `pose`. None for a size out of range.
    pub fn draw(&self, side: u32, canvas: u32, pose: Pose) -> Option<Frame> {
        if side == 0 || canvas < side || canvas > SIDE_MAX {
            return None;
        }
        let mut map = tiny_skia::Pixmap::new(canvas, canvas)?;
        let size = self.0.size();
        let k = side as f32 / size.width().max(size.height()) * pose.scale;
        let middle = canvas as f32 / 2.;
        let at = tiny_skia::Transform::from_translate(-size.width() / 2., -size.height() / 2.)
            .post_scale(k, k)
            .post_concat(tiny_skia::Transform::from_rotate(pose.turn))
            .post_translate(middle, middle);
        resvg::render(&self.0, at, &mut map.as_mut());
        let bgra = map
            .pixels()
            .iter()
            .flat_map(|p| {
                let c = p.demultiply();
                [c.blue(), c.green(), c.red(), c.alpha()]
            })
            .collect();
        RgbaImage::from_raw(canvas, canvas, bgra).map(Frame::new)
    }
}

#[cfg(test)]
mod tests {
    use super::{Art, Pose};

    fn svg(view: &str, body: &str) -> Art {
        Art::svg(
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view}">{body}</svg>"#)
                .as_bytes(),
        )
        .unwrap()
    }

    fn pixel(art: &Art, side: u32, canvas: u32, x: u32, y: u32) -> [u8; 4] {
        art.draw(side, canvas, Pose::STILL)
            .unwrap()
            .buffer()
            .get_pixel(x, y)
            .0
    }

    #[test]
    fn bgra_with_straight_alpha_at_the_exact_size() {
        let half = svg(
            "0 0 4 4",
            r##"<rect width="4" height="4" fill="#ff8000" opacity="0.5"/>"##,
        );
        let out = half.draw(7, 7, Pose::STILL).unwrap();
        assert_eq!(out.buffer().dimensions(), (7, 7));
        // Blue, green, red, alpha: the colour is not darkened by the alpha.
        let [b, g, r, a] = pixel(&half, 7, 7, 3, 3);
        assert!(b == 0 && (127..=129).contains(&g) && r == 255 && (127..=128).contains(&a));
    }

    #[test]
    fn a_wide_icon_is_fitted_and_centred() {
        let wide = svg("0 0 8 4", r#"<rect width="8" height="4"/>"#);
        assert_eq!(pixel(&wide, 8, 8, 4, 1)[3], 0);
        assert_eq!(pixel(&wide, 8, 8, 0, 2)[3], 255);
        assert_eq!(pixel(&wide, 8, 8, 7, 5)[3], 255);
        assert_eq!(pixel(&wide, 8, 8, 4, 6)[3], 0);
    }

    #[test]
    fn a_view_box_that_does_not_start_at_zero() {
        let off = svg(
            "-10 -10 4 4",
            r#"<rect x="-10" y="-10" width="4" height="4"/>"#,
        );
        assert_eq!(pixel(&off, 8, 8, 0, 0)[3], 255);
        assert_eq!(pixel(&off, 8, 8, 7, 7)[3], 255);
    }

    #[test]
    fn a_turning_icon_has_room_around_it() {
        let full = svg("0 0 4 4", r#"<rect width="4" height="4"/>"#);
        assert_eq!(pixel(&full, 8, 12, 1, 1)[3], 0);
        assert_eq!(pixel(&full, 8, 12, 2, 2)[3], 255);
        let turned = full
            .draw(
                8,
                12,
                Pose {
                    scale: 1.,
                    turn: 45.,
                },
            )
            .unwrap();
        // The corner of the square has moved to the middle of the top edge.
        assert!(turned.buffer().get_pixel(6, 1).0[3] > 0);
        assert_eq!(turned.buffer().get_pixel(2, 2).0[3], 0);
    }

    #[test]
    fn sizes_out_of_range_and_broken_files_draw_nothing() {
        let full = svg("0 0 4 4", r#"<rect width="4" height="4"/>"#);
        for (side, canvas) in [(0, 0), (8, 4), (8, 100_000)] {
            assert!(full.draw(side, canvas, Pose::STILL).is_none());
        }
        assert!(Art::svg(b"not an svg").is_none());
    }
}
