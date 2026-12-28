//! Diagrams in an answer drawn as pictures (#309): what counts as one ([`source`]), Mermaid laid
//! out by `merman` ([`mermaid`]) and the SVG drawn to pixels ([`paint`]).
//!
//! An answer is other people's words, and a diagram's source goes through two big parsers and a
//! layout. So none of this runs in the app: [`child`] starts the app again as a process that does
//! nothing else, and ends it when it takes too long. A panic, a stack that overflows, an endless
//! loop and memory without end are all that process's. What a source may ask for is cut down
//! before ([`source::clean`]) and what comes out is checked after ([`check`]): no script, link,
//! file or web address gets into a picture.

mod check;
pub mod child;
mod fonts;
mod mermaid;
mod paint;
pub mod source;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use child::{child_main, Painter, CHILD_ARG};
pub use source::{kind_of, Kind};

/// What a chat's agent is told at its start: which blocks are drawn. One short line, as it is
/// paid for in every chat, and an argument of `claude.cmd` on Windows, so without the characters
/// `cmd.exe` acts on.
pub const TOLD: &str = "Beekumi draws ```mermaid blocks in your answers as pictures: flowchart, \
sequenceDiagram, stateDiagram-v2, classDiagram, erDiagram, mindmap, timeline, gantt. Use one only \
when a picture explains better than words.";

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

/// Draws what is asked for. Only for the process of its own: the app asks a [`Painter`].
fn draw(request: &Request, fonts: &std::sync::Arc<fonts::Fonts>) -> Result<Drawn, Refusal> {
    let code = source::clean(request.kind, &request.code)?;
    let svg = mermaid::svg(&code, &request.look, fonts)?;

    check::safe(&svg)?;
    paint::draw(&svg, &request.look, request.want, fonts)
}
