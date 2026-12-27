//! A colour icon on screen (#295): drawn once at the device pixels it takes (size × zoom ×
//! display scale) and painted 1:1 on whole pixels. Project, file and folder icons, provider
//! logos, a person's own icons and their turning frames all come through here; one-colour icons
//! are `icons.rs`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use beekumi_core::paths::current_user_data_dir;
use beekumi_icons::{Art, Cache, Pose};
use gpui_kit::*;

use crate::page::z;

/// Frames of one turn of the pop (`chat_view/working.rs`).
pub(crate) const FRAMES: usize = 40;

/// What is drawn. Bundled icons are `'static`, so their address names them.
#[derive(Clone, Copy)]
pub(crate) struct Drawing {
    pub body: &'static str,
    /// The view box: left, top, width, height.
    pub view: [f64; 4],
}

#[derive(Clone)]
pub(crate) enum Source {
    Bundled(Drawing),
    /// A person's own icon by its id (`own:…`).
    Own(Arc<str>),
}

impl From<Drawing> for Source {
    fn from(d: Drawing) -> Self {
        Source::Bundled(d)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Named {
    Bundled(usize, usize),
    Own(Arc<str>),
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    drawing: Named,
    /// The device pixels of the icon's side.
    side: u32,
    /// For the parts drawn in `currentColor`; 0 when it has none, so themes share it.
    ink: u32,
    frame: Option<u8>,
}

/// Pixels kept, in bytes: room for every frame of some sixty turning icons.
const KEPT: usize = 24 << 20;

/// Own icons read from disk, in bytes, for the next size or frame of one.
const KEPT_OWN: usize = 8 << 20;

thread_local! {
    static DRAWN: RefCell<Cache<Key, Option<Arc<RenderImage>>>> = RefCell::new(Cache::new(KEPT));
    static ARTS: RefCell<Cache<Arc<str>, Option<Rc<Art>>>> = RefCell::new(Cache::new(KEPT_OWN));
    /// Whether an own icon can be shown: asked at every frame, so read from disk once.
    static OWN: RefCell<HashMap<Arc<str>, bool>> = RefCell::default();
}

fn own_art(id: &Arc<str>) -> Option<Rc<Art>> {
    ARTS.with(|arts| {
        let mut arts = arts.borrow_mut();
        if let Some(kept) = arts.get(id) {
            return kept;
        }
        let dir = beekumi_icons::dir(&current_user_data_dir());
        let art = beekumi_icons::load(&dir, id).map(Rc::new);
        let cost = art.as_ref().map_or(64, |a| a.bytes());
        arts.insert(id.clone(), art.clone(), cost);
        art
    })
}

/// Whether the own icon `id` is there to be drawn: not when the id is bad or its copy gone.
pub(crate) fn has_own(id: &str) -> bool {
    if !beekumi_icons::valid_id(id) {
        return false;
    }
    OWN.with(|own| {
        if let Some(known) = own.borrow().get(id) {
            return *known;
        }
        let id: Arc<str> = id.into();
        let there = own_art(&id).is_some();
        own.borrow_mut().insert(id, there);
        there
    })
}

/// An own icon was added or removed: look at the disk again.
pub(crate) fn forget_own() {
    OWN.with(|own| own.borrow_mut().clear());
    ARTS.with(|arts| *arts.borrow_mut() = Cache::new(KEPT_OWN));
}

/// The square painted for an icon of `side` pixels: a turning one needs room for its
/// corners, the same on both sides so that at rest it falls on the same pixels.
fn canvas_side(side: u32, turning: bool) -> u32 {
    if turning {
        side + 2 * side.div_ceil(4)
    } else {
        side
    }
}

fn svg(d: Drawing, ink: u32) -> String {
    let [l, t, w, h] = d.view;
    let ink = format!("#{ink:06x}");
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{w}" height="{h}" viewBox="{l} {t} {w} {h}">{}</svg>"#,
        d.body.replace("currentColor", &ink)
    )
}

fn render(source: &Source, key: &Key) -> Option<Arc<RenderImage>> {
    let pose = key.frame.map_or(Pose::STILL, |f| {
        let (scale, turn) = crate::chat_view::working::pop_at(f as f32 / FRAMES as f32);
        Pose { scale, turn }
    });
    let art = match source {
        Source::Bundled(d) => Rc::new(Art::svg(svg(*d, key.ink).as_bytes())?),
        Source::Own(id) => own_art(id)?,
    };
    let frame = art.draw(key.side, canvas_side(key.side, key.frame.is_some()), pose)?;
    Some(Arc::new(RenderImage::new(vec![frame])))
}

/// The picture for `key`, drawn only when it isn't kept.
fn drawn(source: &Source, key: Key, window: &mut Window) -> Option<Arc<RenderImage>> {
    DRAWN.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(kept) = cache.get(&key) {
            return kept;
        }
        let image = render(source, &key);
        let n = canvas_side(key.side, key.frame.is_some()) as usize;
        for old in cache
            .insert(key, image.clone(), n * n * 4)
            .into_iter()
            .flatten()
        {
            // Freed from the screen's memory once the frame that may still show it is gone.
            window.on_next_frame(move |window, cx| cx.drop_image(old, Some(window)));
        }
        image
    })
}

/// An icon in its own colours, `size` CSS px; `ink` for the parts without one. A turning
/// icon (`frame`) keeps its place and paints past it. `grayscale` for a logo at rest.
pub(crate) fn colour_icon(
    source: impl Into<Source>,
    size: f32,
    ink: Hsla,
    frame: Option<usize>,
    grayscale: bool,
) -> AnyElement {
    let source = source.into();
    let (name, ink) = match &source {
        Source::Bundled(d) if d.body.contains("currentColor") => {
            let c = Rgba::from(ink);
            let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
            let ink = b(c.r) << 16 | b(c.g) << 8 | b(c.b);
            (Named::Bundled(d.body.as_ptr() as usize, d.body.len()), ink)
        }
        Source::Bundled(d) => (Named::Bundled(d.body.as_ptr() as usize, d.body.len()), 0),
        Source::Own(id) => (Named::Own(id.clone()), 0),
    };
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let scale = window.scale_factor();
            let zoom = f32::from(window.rem_size()) / 16.;
            let side = (size * zoom * scale).round().max(1.) as u32;
            let key = Key {
                drawing: name,
                side,
                ink,
                frame: frame.map(|f| (f % FRAMES) as u8),
            };
            let Some(image) = drawn(&source, key, window) else {
                return;
            };
            let n = canvas_side(side, frame.is_some()) as f32;
            let middle = bounds.center();
            // Whole device pixels, so no pixel is mixed with its neighbour.
            let at = |v: Pixels| px((f32::from(v) * scale - n / 2.).round() / scale);
            let on = Bounds::new(
                point(at(middle.x), at(middle.y)),
                gpui_kit::size(px(n / scale), px(n / scale)),
            );
            // A failed upload leaves the place empty; the next frame tries again.
            let _ = window.paint_image(on, on, Corners::default(), image, 0, grayscale);
        },
    )
    .size(z(size))
    .flex_none()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{canvas_side, svg};
    use beekumi_icons::{Art, Pose};
    use core::prelude::v1::test;

    #[test]
    fn a_turning_icon_stays_on_the_same_pixels() {
        for side in 1..200 {
            assert_eq!(canvas_side(side, false), side);
            let n = canvas_side(side, true);
            assert!(
                (n - side).is_multiple_of(2) && n as f32 >= side as f32 * 1.5,
                "{side}: {n}"
            );
        }
    }

    /// Every bundled icon of every set shows something (#295: four were empty, their view box
    /// not read).
    #[test]
    fn no_bundled_icon_is_empty() {
        let mut seen = 0;
        for (name, drawing) in crate::shell::sidebar::bundled_drawings()
            .into_iter()
            .chain(crate::file_icons::bundled_drawings())
        {
            let art = Art::svg(svg(drawing, 0x808080).as_bytes())
                .unwrap_or_else(|| panic!("{name}: not an SVG"));
            let out = art.draw(32, 32, Pose::STILL).unwrap();
            assert!(out.buffer().pixels().any(|p| p.0[3] > 0), "{name} is empty");
            seen += 1;
        }
        assert!(seen > 700, "{seen}");
    }
}
