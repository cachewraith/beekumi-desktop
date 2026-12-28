//! The fonts of a picture: the app's own two, which also have Khmer and Vietnamese, and for a
//! letter they lack one of the system's. The layout and the drawing must agree on every font and
//! width, or words stick out of their boxes, so both ask here.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use resvg::usvg::fontdb::{Database, Family, Query, Source, Style, Weight, ID};
use resvg::usvg::{self, FontFamily};

pub(crate) const UI: &str = "Geist";
pub(crate) const MONO: &str = "JetBrains Mono";

/// Asked first for the letters of a language, before any font that happens to have them.
const PREFERRED: [&str; 14] = [
    "PingFang SC",
    "Hiragino Sans",
    "Apple SD Gothic Neo",
    "Microsoft YaHei",
    "Yu Gothic",
    "Malgun Gothic",
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Noto Sans SC",
    "Source Han Sans SC",
    "Segoe UI",
    "Segoe UI Symbol",
    "Noto Sans",
    "DejaVu Sans",
];

pub(crate) struct Fonts {
    bundled: Arc<Database>,
    /// The bundled ones and the system's, listed when a letter first needs one.
    all: OnceLock<Arc<Database>>,
    /// Which font has a letter the bundled ones lack.
    found: Mutex<HashMap<char, Option<ID>>>,
}

impl Fonts {
    pub fn new(files: &[&'static [u8]]) -> Self {
        let mut db = Database::new();
        for file in files {
            db.load_font_source(Source::Binary(Arc::new(*file)));
        }
        db.set_sans_serif_family(UI);
        db.set_serif_family(UI);
        db.set_monospace_family(MONO);
        Fonts {
            bundled: Arc::new(db),
            all: OnceLock::new(),
            found: Mutex::default(),
        }
    }

    pub fn bundled(&self) -> Arc<Database> {
        self.bundled.clone()
    }

    fn all(&self) -> &Arc<Database> {
        self.all.get_or_init(|| {
            let mut db = (*self.bundled).clone();
            db.load_system_fonts();
            Arc::new(db)
        })
    }

    /// The bundled font for text in `mono` or not, at the nearest weight there is.
    fn own(&self, mono: bool, weight: u16) -> Option<ID> {
        self.bundled.query(&Query {
            families: &[Family::Name(if mono { MONO } else { UI })],
            weight: Weight(weight),
            ..Default::default()
        })
    }

    fn has(db: &Database, id: ID, c: char) -> bool {
        db.with_face_data(id, |data, index| {
            rustybuzz::ttf_parser::Face::parse(data, index)
                .is_ok_and(|f| f.glyph_index(c).is_some())
        })
        .unwrap_or(false)
    }

    /// A system font with `c`: a known good one, else any upright one.
    fn system(&self, c: char) -> Option<ID> {
        if let Some(known) = self.found.lock().ok().and_then(|f| f.get(&c).copied()) {
            return known;
        }
        let db = self.all();
        let named = PREFERRED.iter().filter_map(|name| {
            db.query(&Query {
                families: &[Family::Name(name)],
                ..Default::default()
            })
        });
        // An emoji font has digits too, without a picture for them.
        let plain = db.faces().filter(|f| {
            let emoji = f.families.iter().any(|(name, _)| name.contains("Emoji"));
            f.style == Style::Normal && (!emoji || !c.is_ascii())
        });
        let mut plain: Vec<_> = plain.collect();
        plain.sort_by_key(|f| f.weight.0.abs_diff(400));
        let id = named
            .chain(plain.into_iter().map(|f| f.id))
            .find(|id| Self::has(db, *id, c));
        if let Ok(mut found) = self.found.lock() {
            found.insert(c, id);
        }
        id
    }

    /// How the drawing finds its fonts.
    pub fn resolver(self: &Arc<Self>) -> usvg::FontResolver<'static> {
        let (one, other) = (self.clone(), self.clone());
        usvg::FontResolver {
            select_font: Box::new(move |font, _| {
                one.own(is_mono(font.families().iter()), font.weight())
            }),
            select_fallback: Box::new(move |c, used, db| {
                let id = other.system(c).filter(|id| !used.contains(id))?;
                // The same fonts and more, so what was chosen before stays valid.
                *db = other.all().clone();
                Some(id)
            }),
        }
    }

    /// How wide one line of `text` is, for the layout.
    pub fn width(&self, text: &str, mono: bool, weight: u16, size: f64) -> Option<f64> {
        let own = self.own(mono, weight)?;
        let covered = |c: char| c.is_control() || Self::has(&self.bundled, own, c);
        if text.chars().all(covered) {
            return Some(shaped(&self.bundled, own, text)? * size);
        }
        // Runs of letters from one font.
        let mut width = 0.;
        let mut run = (own, String::new());
        for c in text.chars() {
            let id = if covered(c) {
                own
            } else {
                self.system(c).unwrap_or(own)
            };
            if id != run.0 && !run.1.is_empty() {
                width += shaped(self.all(), run.0, &run.1)?;
                run.1.clear();
            }
            run.0 = id;
            run.1.push(c);
        }
        width += shaped(self.all(), run.0, &run.1)?;
        Some(width * size)
    }
}

/// The width of `text` in one font, in ems.
fn shaped(db: &Database, id: ID, text: &str) -> Option<f64> {
    db.with_face_data(id, |data, index| {
        let face = rustybuzz::Face::from_slice(data, index)?;
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str(text);
        let glyphs = rustybuzz::shape(&face, &[], buffer);
        let units: i64 = glyphs
            .glyph_positions()
            .iter()
            .map(|p| i64::from(p.x_advance))
            .sum();
        Some(units as f64 / f64::from(face.units_per_em()))
    })
    .flatten()
}

fn is_mono<'a>(mut families: impl Iterator<Item = &'a FontFamily>) -> bool {
    families.next().is_some_and(|f| match f {
        FontFamily::Monospace => true,
        FontFamily::Named(name) => names_mono(name),
        _ => false,
    })
}

/// Whether the first family of a CSS list is a code font.
pub(crate) fn names_mono(families: &str) -> bool {
    let first = families.split(',').next().unwrap_or("").to_lowercase();
    ["mono", "courier", "consolas", "menlo"]
        .iter()
        .any(|m| first.contains(m))
}

/// `font-weight` as a number.
pub(crate) fn weight(css: Option<&str>) -> u16 {
    match css.map(str::trim) {
        Some("bold" | "bolder") => 700,
        Some(n) => n.parse().unwrap_or(400),
        None => 400,
    }
}
