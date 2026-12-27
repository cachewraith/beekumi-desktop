//! An icon to pixels: BGRA with straight alpha, which is what GPUI's `RenderImage` holds (its
//! shaders multiply by alpha themselves).

use image::imageops::{resize, FilterType};
use image::{Frame, Rgba, Rgba32FImage, RgbaImage};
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
pub struct Art(Kind);

enum Kind {
    Svg(Box<usvg::Tree>),
    Raster(RgbaImage),
}

impl Art {
    /// An SVG. Nothing outside it is read: every `href` to a file or an address is dropped.
    pub fn svg(bytes: &[u8]) -> Option<Art> {
        let mut opt = usvg::Options::default();
        opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
        usvg::Tree::from_data(bytes, &opt).ok().map(Art::tree)
    }

    pub(crate) fn tree(tree: usvg::Tree) -> Art {
        Art(Kind::Svg(Box::new(tree)))
    }

    /// A decoded picture (straight alpha).
    pub(crate) fn raster(picture: RgbaImage) -> Art {
        Art(Kind::Raster(picture))
    }

    /// The same icon with a picture already at `side` pixels, so drawing it only moves them.
    pub fn scaled(self, side: u32) -> Art {
        match self.0 {
            Kind::Raster(picture) => {
                let (w, h) = fitted(picture.width(), picture.height(), side.clamp(1, SIDE_MAX));
                Art(Kind::Raster(resized(&picture, w, h)))
            }
            other => Art(other),
        }
    }

    /// The bytes it holds in memory, roughly.
    pub fn bytes(&self) -> usize {
        match &self.0 {
            Kind::Svg(_) => 64 * 1024,
            Kind::Raster(picture) => picture.as_raw().len(),
        }
    }

    /// The icon fitted, unstretched, into a `side`×`side` square in the middle of a
    /// `canvas`×`canvas` picture, in `pose`. None for a size out of range.
    pub fn draw(&self, side: u32, canvas: u32, pose: Pose) -> Option<Frame> {
        if side == 0 || canvas < side || canvas > SIDE_MAX {
            return None;
        }
        let mut map = tiny_skia::Pixmap::new(canvas, canvas)?;
        match &self.0 {
            Kind::Svg(tree) => draw_tree(tree, side, pose, &mut map),
            Kind::Raster(picture) => draw_picture(picture, side, pose, &mut map)?,
        }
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

fn draw_tree(tree: &usvg::Tree, side: u32, pose: Pose, map: &mut tiny_skia::Pixmap) {
    let size = tree.size();
    let k = side as f32 / size.width().max(size.height()) * pose.scale;
    let middle = map.width() as f32 / 2.;
    let at = tiny_skia::Transform::from_translate(-size.width() / 2., -size.height() / 2.)
        .post_scale(k, k)
        .post_concat(tiny_skia::Transform::from_rotate(pose.turn))
        .post_translate(middle, middle);
    resvg::render(tree, at, &mut map.as_mut());
}

/// Colours premultiplied while resizing, so a see-through pixel's colour is never mixed in.
pub(crate) fn resized(picture: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let small = resize(&premultiplied(picture), w, h, FilterType::CatmullRom);
    RgbaImage::from_fn(w, h, |x, y| {
        let [r, g, b, a] = small.get_pixel(x, y).0;
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        let straight = |v: f32| byte(if a > 0. { v / a } else { 0. });
        Rgba([straight(r), straight(g), straight(b), byte(a)])
    })
}

/// The picture is resized to the pixels it takes first; turning it only moves those.
fn draw_picture(
    picture: &RgbaImage,
    side: u32,
    pose: Pose,
    map: &mut tiny_skia::Pixmap,
) -> Option<()> {
    let (w, h) = fitted(picture.width(), picture.height(), side);
    let ready;
    let small = if picture.dimensions() == (w, h) {
        picture
    } else {
        ready = resized(picture, w, h);
        &ready
    };
    let mut tile = tiny_skia::Pixmap::new(w, h)?;
    for (out, p) in tile.pixels_mut().iter_mut().zip(small.pixels()) {
        let [r, g, b, a] = p.0;
        let c = |v: u8| ((v as u16 * a as u16 + 127) / 255) as u8;
        *out = tiny_skia::PremultipliedColorU8::from_rgba(c(r), c(g), c(b), a)?;
    }
    let paint = tiny_skia::PixmapPaint {
        quality: tiny_skia::FilterQuality::Bicubic,
        ..Default::default()
    };
    let canvas = map.width();
    if pose.scale == 1. && pose.turn == 0. {
        // On whole pixels: nothing is sampled between two of them.
        let at = |v: u32| ((canvas - v) / 2) as i32;
        let still = tiny_skia::Transform::identity();
        map.draw_pixmap(at(w), at(h), tile.as_ref(), &paint, still, None);
    } else {
        let middle = canvas as f32 / 2.;
        let turned = tiny_skia::Transform::from_translate(-(w as f32) / 2., -(h as f32) / 2.)
            .post_scale(pose.scale, pose.scale)
            .post_concat(tiny_skia::Transform::from_rotate(pose.turn))
            .post_translate(middle, middle);
        map.draw_pixmap(0, 0, tile.as_ref(), &paint, turned, None);
    }
    Some(())
}

/// `w`×`h` with its longer side made `side`, unstretched.
pub(crate) fn fitted(w: u32, h: u32, side: u32) -> (u32, u32) {
    let longer = w.max(h).max(1) as u64;
    let of = |v: u32| ((v as u64 * side as u64 + longer / 2) / longer).max(1) as u32;
    (of(w), of(h))
}

fn premultiplied(picture: &RgbaImage) -> Rgba32FImage {
    Rgba32FImage::from_fn(picture.width(), picture.height(), |x, y| {
        let [r, g, b, a] = picture.get_pixel(x, y).0.map(|v| v as f32 / 255.);
        Rgba([r * a, g * a, b * a, a])
    })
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
    fn a_picture_is_fitted_without_a_dark_edge() {
        // Red beside see-through black, 8×4.
        let picture = image::RgbaImage::from_fn(8, 4, |x, _| {
            image::Rgba(if x < 3 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 0, 0]
            })
        });
        let art = Art::raster(picture);
        let out = art.draw(4, 4, Pose::STILL).unwrap();
        // 4×2 in the middle of 4×4.
        assert_eq!(out.buffer().get_pixel(0, 0).0[3], 0);
        assert_eq!(out.buffer().get_pixel(0, 3).0[3], 0);
        let edge = out.buffer().get_pixel(1, 1).0;
        assert!(edge[3] > 0 && edge[3] < 255, "{edge:?}");
        // Blue, green, red: still plain red, only thinner.
        assert_eq!(&edge[..3], &[0, 0, 255]);
        let turned = Pose {
            scale: 1.2,
            turn: 45.,
        };
        assert!(art
            .draw(4, 8, turned)
            .unwrap()
            .buffer()
            .pixels()
            .any(|p| p.0[3] > 0));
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
