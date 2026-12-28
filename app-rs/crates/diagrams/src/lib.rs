//! Diagrams in an answer drawn as pictures (#309): what counts as one ([`source`]), Mermaid laid
//! out by `merman` ([`mermaid`]) and the SVG drawn to pixels ([`paint`]).
//!
//! An answer is other people's words, and a diagram's source goes through two big parsers and a
//! layout. So none of this runs in the app: [`child`] starts the app again as a process that does
//! nothing else, and ends it when it takes too long. A panic, a stack that overflows, an endless
//! loop and memory without end are all that process's. What a source may ask for is cut down
//! before ([`source::clean`]) and what comes out is checked after ([`check`]): no script, link,
//! file or web address gets into a picture.

mod chart;
mod check;
pub mod child;
mod fonts;
mod mermaid;
mod paint;
mod pen;
mod pyramid;
pub mod source;
#[cfg(test)]
mod tests;
mod tree;

use serde::{Deserialize, Serialize};

pub use child::{child_main, Painter, CHILD_ARG};
pub use source::{kind_of, unsaid, Kind};

/// What a chat's agent is told at its start: which blocks are drawn. One short line, as it is
/// paid for in every chat, and an argument of `claude.cmd` on Windows, so without the characters
/// `cmd.exe` acts on.
pub const TOLD: &str = "Beekumi draws these code blocks in your answers as pictures: mermaid \
(flowchart, sequenceDiagram, stateDiagram-v2, classDiagram, erDiagram, mindmap, timeline, gantt, \
xychart-beta, pie), pyramid (a level per line, top first, its note after a vertical bar) and \
folder trees. Use one only when a picture explains better than words.";

/// A colour, `0xRRGGBB`.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgb(pub u32);

impl std::fmt::Display for Rgb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{:06x}", self.0 & 0xff_ffff)
    }
}

/// The theme a picture is drawn in.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub dark: bool,
    /// What the picture stands on: under its labels, and behind a saved one.
    pub canvas: Rgb,
    /// A box, a group of boxes and what is a bit stronger than a box.
    pub surface: Rgb,
    pub group: Rgb,
    pub strong: Rgb,
    pub border: Rgb,
    pub line: Rgb,
    pub ink: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    /// Colours that can be told apart, for the series of a chart.
    pub series: Vec<Rgb>,
    /// The text's size in tenths of a CSS px.
    pub text: u32,
    /// Corners in CSS px.
    pub radius: u32,
}

impl Look {
    pub fn text_px(&self) -> f32 {
        self.text as f32 / 10.
    }

    /// The lines that only guide the eye.
    fn line_soft(&self) -> Rgb {
        mix(self.canvas, self.line, 0.35)
    }
}

/// `a` with `part` of `b` in it.
fn mix(a: Rgb, b: Rgb, part: f32) -> Rgb {
    let channel = |shift: u32| {
        let (a, b) = ((a.0 >> shift) & 0xff, (b.0 >> shift) & 0xff);
        ((a as f32 + (b as f32 - a as f32) * part).round() as u32) << shift
    };
    Rgb(channel(16) | channel(8) | channel(0))
}

/// One of the app's own drawings: what is inside its `<svg>`, and its view box.
#[derive(Clone, Copy)]
pub struct Art {
    pub body: &'static str,
    pub view: [f64; 4],
    /// Drawn in lines of one ink, as the app's own icons are.
    pub lines: bool,
}

/// The icon of a file, or of a folder (true), by its name.
pub type FileIcon = fn(&str, bool) -> Option<Art>;

/// What the drawing needs of the app.
#[derive(Clone, Copy)]
pub struct Kit {
    /// `Geist` and `JetBrains Mono`.
    pub fonts: &'static [&'static [u8]],
    pub icon: FileIcon,
}

/// A part of a picture that answers the pointer, in CSS px at its own size.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Area {
    /// Left, top, width, height.
    Box([f32; 4]),
    /// A piece of a ring, from the inner to the outer radius; `turn` in parts of a turn from
    /// the top, clockwise.
    Ring {
        centre: [f32; 2],
        radii: [f32; 2],
        turn: [f32; 2],
    },
}

impl Area {
    pub fn has(&self, x: f32, y: f32) -> bool {
        match *self {
            Area::Box([l, t, w, h]) => x >= l && x < l + w && y >= t && y < t + h,
            Area::Ring {
                centre: [cx, cy],
                radii: [inner, outer],
                turn: [from, to],
            } => {
                let (dx, dy) = (x - cx, y - cy);
                let far = dx.hypot(dy);
                let turn = (dx.atan2(-dy) / std::f32::consts::TAU).rem_euclid(1.);
                far >= inner && far <= outer && turn >= from && turn < to
            }
        }
    }

    /// Where what is said of it points at.
    pub fn top(&self) -> [f32; 2] {
        match *self {
            Area::Box([l, t, w, _]) => [l + w / 2., t],
            Area::Ring {
                centre: [cx, cy],
                radii: [inner, outer],
                turn: [from, to],
            } => {
                let (at, r) = ((from + to) * std::f32::consts::PI, (inner + outer) / 2.);
                [cx + r * at.sin(), cy - r * at.cos()]
            }
        }
    }
}

/// One line of what a spot says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub colour: Option<Rgb>,
    pub value: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub at: Area,
    pub title: String,
    pub rows: Vec<Row>,
}

/// What is wanted of a picture.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Want {
    /// Its pixels, this many for a CSS px at its own size.
    Pixels(f32),
    /// A PNG at that scale, on the look's canvas.
    Png(f32),
    /// The SVG itself, on the look's canvas.
    Svg,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub kind: Kind,
    pub code: String,
    pub look: Look,
    /// The width there is, in CSS px. Only what fits itself to a width uses it.
    pub room: u32,
    pub want: Want,
}

/// A picture as drawn.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Drawn {
    /// Its own size in CSS px.
    pub width: f32,
    pub height: f32,
    /// The smallest text in it, in CSS px at that size; 0 without text.
    pub smallest: f32,
    /// The words in it, for screen readers.
    pub words: String,
    /// Its exact values, under the pointer.
    pub spots: Vec<Spot>,
    /// The pixels' size (`Want::Pixels`).
    pub pixels: (u32, u32),
    /// BGRA pixels, a PNG or an SVG, as wanted.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// Its source is wrong, or asks for something that isn't drawn.
    Wrong,
    /// More than a chat can show.
    TooBig,
    /// It took too long, crashed or filled its memory.
    Stopped,
    /// The process that draws couldn't be started.
    NoPainter,
}

impl Refusal {
    /// Whether the source is the reason. Otherwise the computer may only have been busy, and
    /// another try can draw it.
    pub fn lasts(self) -> bool {
        matches!(self, Refusal::Wrong | Refusal::TooBig)
    }
}

/// Draws what is asked for. Only for the process of its own: the app asks a [`Painter`].
fn draw(
    request: &Request,
    fonts: &std::sync::Arc<fonts::Fonts>,
    icon: FileIcon,
) -> Result<Drawn, Refusal> {
    let code = source::clean(request.kind, &request.code)?;
    let look = &request.look;
    let room = (request.room as f32).clamp(ROOM.0, ROOM.1);
    let pen::Sketch { svg, spots } = match request.kind {
        Kind::Chart => chart::xy(&code, look, room, fonts)?,
        Kind::Pie => chart::pie(&code, look, room, fonts)?,
        Kind::Pyramid => pyramid::sketch(&code, look, room, fonts)?,
        Kind::Tree => tree::sketch(&code, look, fonts, icon)?,
        _ => pen::Sketch {
            svg: mermaid::svg(&code, look, fonts)?,
            spots: vec![],
        },
    };
    check::safe(&svg)?;
    let drawn = paint::draw(&svg, look, request.want, fonts)?;
    Ok(Drawn { spots, ..drawn })
}

/// The widths a picture that fits itself is laid out for, in CSS px.
pub const ROOM: (f32, f32) = (240., 720.);
