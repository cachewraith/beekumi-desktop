//! What Beekumi's own pictures (charts, pyramids and folder trees) are drawn with: shapes and
//! text put together as SVG, on the same way to the screen, a file or a document as Mermaid's.

use std::fmt::Write as _;
use std::sync::Arc;

use crate::fonts::{Fonts, UI};
use crate::{Look, Rgb, Row, Spot};

/// The smallest text drawn, in CSS px.
const TEXT_MIN: f32 = 11.;

/// A finished picture and where it answers the pointer.
#[derive(Default)]
pub(crate) struct Sketch {
    pub svg: String,
    pub spots: Vec<Spot>,
}

#[derive(Clone, Copy)]
pub(crate) enum Anchor {
    Start,
    Middle,
    End,
}

pub(crate) struct Pen<'a> {
    pub look: &'a Look,
    fonts: &'a Arc<Fonts>,
    body: String,
    pub spots: Vec<Spot>,
}

/// `r` for text that is written into SVG.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

impl<'a> Pen<'a> {
    pub fn new(look: &'a Look, fonts: &'a Arc<Fonts>) -> Self {
        Pen {
            look,
            fonts,
            body: String::new(),
            spots: vec![],
        }
    }

    /// The text's size, and that of what is said more quietly.
    pub fn text_size(&self) -> f32 {
        self.look.text_px().max(TEXT_MIN)
    }

    pub fn small(&self) -> f32 {
        (self.look.text_px() - 1.5).max(TEXT_MIN)
    }

    pub fn width(&self, text: &str, size: f32, weight: u16) -> f32 {
        let width = self.fonts.width(text, false, weight, f64::from(size));
        width.unwrap_or(0.) as f32
    }

    /// `text` in lines no wider than `room`; a word that is wider is broken.
    pub fn wrap(&self, text: &str, size: f32, weight: u16, room: f32) -> Vec<String> {
        let fits = |line: &str| self.width(line, size, weight) <= room;
        let mut lines: Vec<String> = vec![];
        let mut line = String::new();
        for word in text.split_whitespace() {
            let longer = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if fits(&longer) {
                line = longer;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            for c in word.chars() {
                line.push(c);
                if line.chars().count() > 1 && !fits(&line) {
                    line.pop();
                    lines.push(std::mem::replace(&mut line, c.to_string()));
                }
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
        lines
    }

    /// `text` cut to `room`, with an ellipsis.
    pub fn cut(&self, text: &str, size: f32, room: f32) -> String {
        if self.width(text, size, 400) <= room {
            return text.to_string();
        }
        let mut kept: Vec<char> = text.chars().collect();
        while kept.pop().is_some() {
            let short = kept.iter().collect::<String>().trim_end().to_string() + "\u{2026}";
            if self.width(&short, size, 400) <= room {
                return short;
            }
        }
        String::new()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        x: f32,
        baseline: f32,
        text: &str,
        size: f32,
        weight: u16,
        ink: Rgb,
        anchor: Anchor,
    ) {
        let anchor = match anchor {
            Anchor::Start => "start",
            Anchor::Middle => "middle",
            Anchor::End => "end",
        };
        let _ = write!(
            self.body,
            r#"<text x="{x:.2}" y="{baseline:.2}" font-family="{UI}, sans-serif" font-size="{size}" font-weight="{weight}" fill="{ink}" text-anchor="{anchor}">{}</text>"#,
            escaped(text)
        );
    }

    pub fn rect(&mut self, [x, y, w, h]: [f32; 4], r: f32, fill: Rgb) {
        let _ = write!(
            self.body,
            r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" rx="{r}" fill="{fill}"/>"#
        );
    }

    pub fn dot(&mut self, x: f32, y: f32, r: f32, fill: Rgb) {
        let ring = self.look.canvas;
        let _ = write!(
            self.body,
            r#"<circle cx="{x:.2}" cy="{y:.2}" r="{r}" fill="{fill}" stroke="{ring}" stroke-width="2" paint-order="stroke"/>"#
        );
    }

    /// A path filled in one colour, its corners rounded by `round` px.
    pub fn shape(&mut self, d: &str, fill: Rgb, round: f32) {
        let _ = write!(self.body, r#"<path d="{d}" fill="{fill}""#);
        if round > 0. {
            let width = round * 2.;
            let _ = write!(
                self.body,
                r#" stroke="{fill}" stroke-width="{width}" stroke-linejoin="round""#
            );
        }
        self.body.push_str("/>");
    }

    pub fn line(&mut self, d: &str, ink: Rgb, width: f32) {
        let _ = write!(
            self.body,
            r#"<path d="{d}" fill="none" stroke="{ink}" stroke-width="{width}" stroke-linejoin="round" stroke-linecap="round"/>"#
        );
    }

    /// One of the app's own drawings (a file's icon), `side` px big. `n` tells its inner names
    /// from those of the others.
    pub fn art(&mut self, art: &crate::Art, x: f32, y: f32, side: f32, n: usize) {
        let [left, top, width, height] = art.view;
        let body = art
            .body
            .replace("id=\"", &format!("id=\"a{n}-"))
            .replace("url(#", &format!("url(#a{n}-"))
            .replace("href=\"#", &format!("href=\"#a{n}-"))
            .replace("currentColor", &self.look.muted.to_string());
        let scale = f64::from(side) / width.max(height);
        let lines = if art.lines {
            format!(
                r#" fill="none" stroke="{}" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round""#,
                self.look.muted
            )
        } else {
            String::new()
        };
        let _ = write!(
            self.body,
            r#"<g transform="translate({x:.2} {y:.2}) scale({scale:.4}) translate({} {})"{lines}>{body}</g>"#,
            -left, -top
        );
    }

    pub fn spot(&mut self, at: crate::Area, title: &str, rows: Vec<Row>) {
        let title = title.to_string();
        self.spots.push(Spot { at, title, rows });
    }

    pub fn finish(self, width: f32, height: f32) -> Sketch {
        Sketch {
            svg: format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 {width:.0} {height:.0}" width="{width:.0}" height="{height:.0}">{}</svg>"#,
                self.body
            ),
            spots: self.spots,
        }
    }
}
