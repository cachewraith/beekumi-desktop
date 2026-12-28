//! An SVG as pixels, a PNG or a file of its own. Nothing is loaded while it is read: pictures in
//! it have no source to come from ([`crate::check`] refuses them, and here nothing answers).

use std::sync::Arc;

use resvg::tiny_skia::{Color, Pixmap, Transform};
use resvg::usvg::{self, Group, ImageHrefResolver, Node, Tree};

use crate::fonts::{self, Fonts};
use crate::{Drawn, Look, Refusal, Rgb, Want};

/// The largest a picture may be at its own size, in CSS px.
const SIDE_MAX: f32 = 12_000.;
/// The most pixels: a side a graphics card takes in one piece, and 64 MB of them.
const PIXELS_SIDE: f32 = 8192.;
const PIXELS: f32 = 16_000_000.;
/// The most a screen reader is given.
const WORDS_MAX: usize = 600;

pub(crate) fn draw(
    svg: &str,
    look: &Look,
    want: Want,
    fonts: &Arc<Fonts>,
) -> Result<Drawn, Refusal> {
    let options = usvg::Options {
        resources_dir: None,
        font_family: fonts::UI.into(),
        font_resolver: fonts.resolver(),
        fontdb: fonts.bundled(),
        image_href_resolver: ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = Tree::from_str(svg, &options).map_err(|_| Refusal::Wrong)?;
    let (width, height) = (tree.size().width(), tree.size().height());
    if width > SIDE_MAX || height > SIDE_MAX {
        return Err(Refusal::TooBig);
    }
    let mut said = Said::default();
    said.read(tree.root());
    let mut drawn = Drawn {
        width,
        height,
        smallest: said.smallest.unwrap_or(0.),
        words: said.words,
        ..Default::default()
    };
    let scale = match want {
        Want::Svg => {
            drawn.bytes = on_canvas(svg, look.canvas)?.into_bytes();
            return Ok(drawn);
        }
        Want::Pixels(scale) | Want::Png(scale) => scale,
    };
    let scale = scale
        .clamp(0.05, 8.)
        .min(PIXELS_SIDE / width.max(height))
        .min((PIXELS / (width * height)).sqrt());
    let side = |v: f32| ((v * scale).ceil() as u32).max(1);
    let mut pixmap = Pixmap::new(side(width), side(height)).ok_or(Refusal::TooBig)?;
    if let Want::Png(_) = want {
        let [_, r, g, b] = look.canvas.0.to_be_bytes();
        pixmap.fill(Color::from_rgba8(r, g, b, 255));
    }
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    drawn.pixels = (pixmap.width(), pixmap.height());
    drawn.bytes = if let Want::Png(_) = want {
        pixmap.encode_png().map_err(|_| Refusal::Wrong)?
    } else {
        // As GPUI wants them: blue first, and not multiplied by their alpha.
        let straight = pixmap.pixels().iter().flat_map(|p| {
            let p = p.demultiply();
            [p.blue(), p.green(), p.red(), p.alpha()]
        });
        straight.collect()
    };
    Ok(drawn)
}

/// The SVG with the canvas painted under it: a file of light words must not be opened on white.
fn on_canvas(svg: &str, canvas: Rgb) -> Result<String, Refusal> {
    let doc = usvg::roxmltree::Document::parse(svg).map_err(|_| Refusal::Wrong)?;
    let root = doc.root_element();
    let first = root.first_child().ok_or(Refusal::Wrong)?.range().start;
    let number = |v: Option<&str>| v.and_then(|v| v.trim().trim_end_matches("px").parse().ok());
    let sides: Vec<f32> = root
        .attribute("viewBox")
        .map(|v| {
            v.split([' ', ','])
                .filter(|v| !v.is_empty())
                .filter_map(|v| number(Some(v)))
                .collect()
        })
        .unwrap_or_default();
    let [x, y, w, h] = sides[..] else {
        return Err(Refusal::Wrong);
    };
    let (before, after) = svg.split_at(first);
    Ok(format!(
        r#"{before}<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{canvas}"/>{after}"#
    ))
}

/// The words in a picture and how small they get.
#[derive(Default)]
struct Said {
    smallest: Option<f32>,
    words: String,
}

impl Said {
    fn read(&mut self, group: &Group) {
        for node in group.children() {
            match node {
                Node::Group(g) => self.read(g),
                Node::Text(t) => {
                    let scale = t.abs_transform().get_scale().1;
                    for chunk in t.chunks() {
                        let text = chunk.text().trim();
                        if text.is_empty() {
                            continue;
                        }
                        for span in chunk.spans() {
                            let size = span.font_size().get() * scale;
                            self.smallest = Some(self.smallest.map_or(size, |s| s.min(size)));
                        }
                        if self.words.len() + text.len() < WORDS_MAX {
                            if !self.words.is_empty() {
                                self.words.push_str(", ");
                            }
                            self.words.push_str(text);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
