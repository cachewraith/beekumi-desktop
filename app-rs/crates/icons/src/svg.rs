//! An SVG from outside (#295), drawn once, at import. A few kilobytes can ask for gigabytes of
//! memory or minutes of drawing, so what it would cost is added up before the XML is parsed,
//! before usvg expands it and before resvg draws it, and one over a limit is refused. Only the
//! picture drawn here is kept: no file from outside is parsed again.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use image::{ImageFormat, RgbaImage};
use resvg::{tiny_skia, usvg};
use usvg::roxmltree;

use crate::own::{dimensions, ImportError, KEPT_SIDE, SIDE_MAX, SVG_MAX};

/// Bytes all entity references together may stand for, and how deep they may nest.
const ENTITY_BYTES: u64 = 256 * 1024;
const ENTITY_DEPTH: u8 = 4;
/// Elements in the file, and how deep they (and what they refer to) may nest.
const XML_NODES: u32 = 50_000;
const XML_DEPTH: u8 = 64;
/// What the file may expand to when every reference is followed: an element is 1, and so are
/// 32 bytes of its attributes.
const EXPANDED: u64 = 500_000;
const STYLE_BYTES: usize = 64 * 1024;
/// Pixels resvg may go through for one drawing, which takes about a second.
const WORK: f64 = 300e6;
/// The widest tile of a pattern, squared.
const TILE: f64 = 2048. * 2048.;
/// Patterns, masks and clips inside one another, and see-through layers (each a picture in
/// memory) inside one another.
const NESTED: u8 = 4;
const LAYERS: u8 = 8;

/// The picture kept of an SVG: once as it is, or with `currentColor` black and again white,
/// from which any ink can be mixed.
pub(crate) fn render(bytes: &[u8]) -> Result<(RgbaImage, Option<RgbaImage>), ImportError> {
    if bytes.len() as u64 > SVG_MAX {
        return Err(ImportError::FileTooBig);
    }
    // Gzipped (usvg would unpack it, to any size) is not UTF-8 either.
    let text = std::str::from_utf8(bytes).map_err(|_| ImportError::NotAnIcon)?;
    let text = text.trim_start_matches('\u{feff}');
    if !text.contains("currentColor") {
        return Ok((draw(text)?, None));
    }
    let black = draw(&text.replace("currentColor", "#000000"))?;
    let white = draw(&text.replace("currentColor", "#ffffff"))?;
    Ok((black, Some(white)))
}

fn draw(text: &str) -> Result<RgbaImage, ImportError> {
    let tree = parse(text)?;
    let size = tree.size();
    let longer = size.width().max(size.height());
    let k = KEPT_SIDE as f32 / longer;
    let mut cost = Cost { work: 0., nodes: 0 };
    cost.group(tree.root(), k, 0, 0)?;
    let side = |v: f32| ((v * k).round() as u32).clamp(1, KEPT_SIDE);
    let (w, h) = (side(size.width()), side(size.height()));
    let mut map = tiny_skia::Pixmap::new(w, h).ok_or(ImportError::NotAnIcon)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(k, k),
        &mut map.as_mut(),
    );
    let rgba = map
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    RgbaImage::from_raw(w, h, rgba).ok_or(ImportError::NotAnIcon)
}

/// The computer's fonts, for the rare icon with letters in it; read once.
fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

/// It reads no file and no address; a picture inside it must be a PNG, JPEG or WebP whose
/// pixels, with those before it, stay under the limit.
fn parse(text: &str) -> Result<usvg::Tree, ImportError> {
    if !entities_fit(text) {
        return Err(ImportError::TooComplex);
    }
    let xml = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: XML_NODES,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(text, xml).map_err(|e| match e {
        roxmltree::Error::NodesLimitReached => ImportError::TooComplex,
        _ => ImportError::NotAnIcon,
    })?;
    if !expansion_fits(&doc) {
        return Err(ImportError::TooComplex);
    }
    let pixels = Arc::new(AtomicU64::new(0));
    let refused = Arc::new(AtomicU64::new(0));
    let mut opt = usvg::Options::default();
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let (seen, over) = (pixels, refused.clone());
    opt.image_href_resolver.resolve_data = Box::new(move |_, data, _| {
        let kind = image::guess_format(&data).ok()?;
        let (w, h) = dimensions(&data)?;
        let area = w as u64 * h as u64;
        let before = seen.fetch_add(area, Ordering::Relaxed);
        if before.saturating_add(area) > (SIDE_MAX as u64).pow(2) {
            over.store(1, Ordering::Relaxed);
            return None;
        }
        match kind {
            ImageFormat::Png => Some(usvg::ImageKind::PNG(data)),
            ImageFormat::Jpeg => Some(usvg::ImageKind::JPEG(data)),
            ImageFormat::WebP => Some(usvg::ImageKind::WEBP(data)),
            _ => None,
        }
    });
    if text.contains("<text") {
        opt.fontdb = fonts();
    }
    let tree = usvg::Tree::from_xmltree(&doc, &opt).map_err(|_| ImportError::NotAnIcon)?;
    if refused.load(Ordering::Relaxed) != 0 {
        return Err(ImportError::PictureTooBig);
    }
    Ok(tree)
}

/// XML entities (Illustrator declares a few for its namespaces) may stand for only so much:
/// a short file can otherwise repeat one into gigabytes. Counted before anything expands them.
fn entities_fit(text: &str) -> bool {
    let mut declared: HashMap<&str, &str> = HashMap::new();
    for after in text.split("<!ENTITY").skip(1) {
        let after = after.trim_start();
        let Some((name, rest)) = after.split_once(char::is_whitespace) else {
            return false;
        };
        let rest = rest.trim_start();
        // An outside one is never read.
        if rest.starts_with("SYSTEM") || rest.starts_with("PUBLIC") {
            continue;
        }
        let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            return false;
        };
        let Some((value, _)) = rest[1..].split_once(quote) else {
            return false;
        };
        // A character reference could spell a reference this count would not see.
        if name == "%" || value.contains("&#") || declared.len() >= 64 {
            return false;
        }
        let kept = declared.entry(name).or_insert(value);
        if value.len() > kept.len() {
            *kept = value;
        }
    }
    if declared.is_empty() {
        return true;
    }
    let mut known = HashMap::new();
    referred(text, &declared, &mut known, 0).is_some()
}

/// The bytes the entity references in `text` stand for; None over a limit.
fn referred<'a>(
    text: &'a str,
    declared: &HashMap<&'a str, &'a str>,
    known: &mut HashMap<&'a str, u64>,
    depth: u8,
) -> Option<u64> {
    let mut total = 0u64;
    for after in text.split('&').skip(1) {
        let Some(end) = after.find(|c: char| c == ';' || c == '&' || c.is_whitespace()) else {
            continue;
        };
        let name = &after[..end];
        let Some(&value) = declared.get(name) else {
            continue;
        };
        let size = match known.get(name) {
            Some(size) => *size,
            None => {
                if depth >= ENTITY_DEPTH {
                    return None;
                }
                let size = value.len() as u64 + referred(value, declared, known, depth + 1)?;
                known.insert(name, size);
                size
            }
        };
        total += size;
        if total > ENTITY_BYTES {
            return None;
        }
    }
    Some(total)
}

/// What an element costs: `base` units for itself and all under it, plus one `count`th of any
/// reference it inherits from above.
#[derive(Clone, Copy)]
struct Size {
    base: u64,
    count: u64,
}

type Ids<'a, 'i> = HashMap<&'a str, Vec<roxmltree::Node<'a, 'i>>>;

/// The ids `value` refers to with `url(#…)`.
fn urls(value: &str) -> impl Iterator<Item = &str> {
    value.split("url(").skip(1).filter_map(|after| {
        let inside = after.split(')').next()?;
        inside.trim().trim_matches(['"', '\'']).strip_prefix('#')
    })
}

struct Expansion<'a, 'i> {
    ids: Ids<'a, 'i>,
    /// None while the element is being added up: met again, it refers to itself.
    known: HashMap<roxmltree::NodeId, Option<Size>>,
}

impl<'a, 'i> Expansion<'a, 'i> {
    fn all(&mut self, id: &str, depth: u8) -> Option<Size> {
        let mut sum = Size { base: 0, count: 0 };
        for node in self.ids.get(id).cloned().unwrap_or_default() {
            let size = self.of(node, depth)?;
            sum.base = sum.base.saturating_add(size.base);
            sum.count = sum.count.saturating_add(size.count);
        }
        Some(sum)
    }

    fn of(&mut self, node: roxmltree::Node<'a, 'i>, depth: u8) -> Option<Size> {
        match self.known.get(&node.id()) {
            Some(size) => return *size,
            None if depth > XML_DEPTH => return None,
            None => self.known.insert(node.id(), None),
        };
        let name = node.tag_name().name();
        if name == "marker" || name == "filter" {
            // A marker is repeated at every point of a path; a filter allocates what it likes.
            return None;
        }
        // `own`: what this element refers to, which everything under it may use again.
        let (mut own, mut used, mut bytes) = (0u64, None, 0u64);
        for attr in node.attributes() {
            bytes += attr.value().len() as u64;
            for id in urls(attr.value()) {
                own = own.saturating_add(self.all(id, depth + 1)?.base);
            }
            if attr.name() == "href" {
                if let Some(id) = attr.value().trim().strip_prefix('#') {
                    if name == "use" {
                        used = Some(self.all(id, depth + 1)?);
                    } else {
                        own = own.saturating_add(self.all(id, depth + 1)?.base);
                    }
                }
            }
        }
        let text: u64 = node
            .children()
            .filter(|c| c.is_text())
            .map(|c| c.text().map_or(0, |t| t.trim().len() as u64))
            .sum();
        // Letters are shaped one by one; a style sheet is only read.
        bytes += if name == "style" { text } else { text * 32 };
        let mut sum = Size {
            base: (1 + bytes / 32).saturating_add(own),
            count: 1,
        };
        let children: Vec<_> = node.children().filter(|c| c.is_element()).collect();
        let mut under = vec![];
        for child in children {
            under.push(self.of(child, depth + 1)?);
        }
        for size in under.into_iter().chain(used) {
            let inherited = size.count.saturating_mul(own);
            sum.base = sum.base.saturating_add(size.base).saturating_add(inherited);
            sum.count = sum.count.saturating_add(size.count);
        }
        if sum.base > EXPANDED {
            return None;
        }
        self.known.insert(node.id(), Some(sum));
        Some(sum)
    }
}

/// `<use>`, patterns, clips, masks and gradients, followed wherever they are referred to.
fn expansion_fits(doc: &roxmltree::Document) -> bool {
    let mut ids: Ids = HashMap::new();
    let mut style = String::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_default().push(node);
        }
        if node.tag_name().name() == "style" {
            style.extend(node.children().filter_map(|c| c.text()));
        }
    }
    if style.len() > STYLE_BYTES {
        return false;
    }
    let mut all = Expansion {
        ids,
        known: HashMap::new(),
    };
    let Some(root) = all.of(doc.root_element(), 0) else {
        return false;
    };
    // A style sheet's rule can give any element a fill, a stroke, a clip or a mask.
    let mut largest = 0;
    for id in urls(&style) {
        let Some(size) = all.all(id, 1) else {
            return false;
        };
        largest = largest.max(size.base);
    }
    root.base
        .saturating_add(largest.saturating_mul(2).saturating_mul(root.count))
        <= EXPANDED
}

/// What resvg will go through for one drawing, shared content counted every time it is drawn.
struct Cost {
    work: f64,
    nodes: u32,
}

impl Cost {
    fn add(&mut self, pixels: f64) -> Result<(), ImportError> {
        self.work += pixels;
        self.nodes += 1;
        if self.work > WORK || self.nodes > XML_NODES {
            return Err(ImportError::TooComplex);
        }
        Ok(())
    }

    /// `k`: pixels for a unit of `group`; `nested`: patterns, masks and clips around it.
    fn group(
        &mut self,
        group: &usvg::Group,
        k: f32,
        nested: u8,
        layers: u8,
    ) -> Result<(), ImportError> {
        if !group.filters().is_empty() || nested > NESTED {
            return Err(ImportError::TooComplex);
        }
        // resvg draws nothing larger than a few times the picture.
        let largest = (KEPT_SIDE as f64 * 5.).powi(2);
        let area = |w: f32, h: f32| (w as f64 * h as f64 * (k as f64).powi(2)).min(largest);
        let layer = group.layer_bounding_box();
        let layer = area(layer.width(), layer.height());
        let layers = layers + u8::from(group.should_isolate());
        if layers > LAYERS {
            return Err(ImportError::TooComplex);
        }
        self.add(if group.should_isolate() { layer } else { 0. })?;
        let mut clip = group.clip_path();
        let mut depth = nested;
        while let Some(c) = clip {
            depth += 1;
            self.add(layer.max((KEPT_SIDE as f64).powi(2)))?;
            self.group(c.root(), k, depth, layers)?;
            clip = c.clip_path();
        }
        let mut mask = group.mask();
        let mut depth = nested;
        while let Some(m) = mask {
            depth += 1;
            self.add(layer.max((KEPT_SIDE as f64).powi(2)))?;
            self.group(m.root(), k, depth, layers)?;
            mask = m.mask();
        }
        for node in group.children() {
            match node {
                usvg::Node::Group(g) => self.group(g, k, nested, layers)?,
                usvg::Node::Path(path) => self.path(path, k, nested, layers)?,
                usvg::Node::Text(text) => self.group(text.flattened(), k, nested, layers)?,
                usvg::Node::Image(picture) => {
                    let data = match picture.kind() {
                        usvg::ImageKind::PNG(d)
                        | usvg::ImageKind::JPEG(d)
                        | usvg::ImageKind::WEBP(d) => d,
                        _ => return Err(ImportError::NotAnIcon),
                    };
                    // Decoded again each time it is drawn.
                    let (w, h) = dimensions(data).ok_or(ImportError::NotAnIcon)?;
                    let on = picture.abs_bounding_box();
                    self.add(w as f64 * h as f64 + area(on.width(), on.height()))?;
                }
            }
        }
        Ok(())
    }

    fn path(
        &mut self,
        path: &usvg::Path,
        k: f32,
        nested: u8,
        layers: u8,
    ) -> Result<(), ImportError> {
        let on = path.abs_stroke_bounding_box();
        let area = (on.width() as f64 * on.height() as f64 * (k as f64).powi(2))
            .min((KEPT_SIDE as f64 * 5.).powi(2));
        let points = path.data().points();
        // Long outlines cost more than their area: about 60 000 points in all are taken.
        self.add(area + points.len() as f64 * 5_000.)?;
        if let Some(dashes) = path.stroke().and_then(|s| s.dasharray()) {
            // Each dash is a path of its own: a fine one along a long line is millions.
            let period: f32 = dashes.iter().sum();
            let length: f32 = points.windows(2).map(|p| p[0].distance(p[1])).sum();
            if period * k < 1. {
                return Err(ImportError::TooComplex);
            }
            self.add((length / period) as f64 * 200.)?;
        }
        let paints = [
            path.fill().map(|f| f.paint()),
            path.stroke().map(|s| s.paint()),
        ];
        for paint in paints.into_iter().flatten() {
            let usvg::Paint::Pattern(pattern) = paint else {
                continue;
            };
            let (x, y) = path
                .abs_transform()
                .pre_concat(pattern.transform())
                .get_scale();
            let (x, y) = (x * k, y * k);
            let tile = (pattern.rect().width() * x) as f64 * (pattern.rect().height() * y) as f64;
            if tile > TILE {
                return Err(ImportError::TooComplex);
            }
            self.add(tile)?;
            self.group(pattern.root(), x.max(y), nested + 1, layers)?;
        }
        Ok(())
    }
}
