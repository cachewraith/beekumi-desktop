//! A `pyramid` block: one level per line, the top first, and beside it a note after `|`.

use std::sync::Arc;

use crate::fonts::Fonts;
use crate::pen::{Anchor, Pen, Sketch};
use crate::{Look, Refusal};

const LEVELS_MAX: usize = 16;
/// Between two bands.
const GAP: f32 = 3.;
/// Free on both sides of a name.
const SIDE: f32 = 12.;

struct Level<'a> {
    name: &'a str,
    note: &'a str,
}

/// The levels, or None when there is nothing to stack.
fn levels(code: &str) -> Option<Vec<Level<'_>>> {
    let lines = code.lines().map(str::trim).filter(|l| !l.is_empty());
    let levels: Vec<Level> = lines
        .map(|line| {
            // An agent may write them as a list.
            let line = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .unwrap_or(line);
            let (name, note) = line.split_once('|').unwrap_or((line, ""));
            Level {
                name: name.trim(),
                note: note.trim(),
            }
        })
        .collect();
    let good = !levels.is_empty() && levels.iter().all(|l| !l.name.is_empty());
    good.then_some(levels)
}

pub(crate) fn sketch(
    code: &str,
    look: &Look,
    room: f32,
    fonts: &Arc<Fonts>,
) -> Result<Sketch, Refusal> {
    let levels = levels(code).ok_or(Refusal::Wrong)?;
    if levels.len() > LEVELS_MAX {
        return Err(Refusal::TooBig);
    }
    let mut pen = Pen::new(look, fonts);
    let (size, small) = (pen.text_size(), pen.small());
    let notes = levels.iter().any(|l| !l.note.is_empty());
    // Too narrow for both side by side, a note goes under its name.
    let beside = notes && room >= size * 26.;
    let base = match (notes, beside) {
        (_, true) => (room * 0.5).min(380.),
        (true, false) => room,
        (false, _) => room.min(440.),
    };
    let notes_x = base + 28.;
    let inside = (base * 0.8 - SIDE * 2.).max(60.);
    let (line, note_line) = (size * 1.35, small * 1.4);
    // A name that is wider than its band goes on more lines; the band is then as high.
    let bands: Vec<Band> = levels
        .iter()
        .map(|l| {
            let names = pen.wrap(l.name, size, 500, inside);
            let room = if beside { room - notes_x } else { inside };
            let notes = pen.wrap(l.note, small, 400, room);
            let (a, b) = (names.len() as f32 * line, notes.len() as f32 * note_line);
            let text = if beside { a.max(b) } else { a + b };
            let height = (text + size * 1.5).max(size * 2.9);
            Band {
                names,
                notes,
                height,
            }
        })
        .collect();
    let height = bands.iter().map(|b| b.height).sum::<f32>() + GAP * (bands.len() - 1) as f32;
    // How wide the top has to be for every line to be inside its band: 0 is a point.
    let mut top = 0f32;
    let mut y = 0.;
    for band in &bands {
        let under = if beside {
            0.
        } else {
            band.notes.len() as f32 * note_line
        };
        let mut at = y + (band.height - band.names.len() as f32 * line - under) / 2.;
        let mut wide = |text: f32, down: f32| {
            // A line is where its band is narrowest for it at its top.
            let part = at / height;
            if part < 1. {
                top = top.max((text + SIDE * 2. - base * part) / (1. - part));
            }
            at += down;
        };
        for name in &band.names {
            wide(pen.width(name, size, 500), line);
        }
        for note in band.notes.iter().filter(|_| !beside) {
            wide(pen.width(note, small, 400), note_line);
        }
        y += band.height + GAP;
    }
    let top = top.clamp(0., base);
    let wide = |y: f32| top + (base - top) * (y / height).clamp(0., 1.);
    let middle = base / 2.;
    let mut y = 0.;
    let mut right = base;
    for (i, band) in bands.iter().enumerate() {
        let h = band.height;
        let (a, b) = (wide(y) / 2., wide(y + h) / 2.);
        // Drawn smaller by the round corners' own width.
        let r = (look.radius as f32 / 2.).clamp(0., 4.);
        let (t, u) = ((a - r).max(0.), (b - r).max(0.));
        let d = format!(
            "M{:.2} {:.2}L{:.2} {:.2}L{:.2} {:.2}L{:.2} {:.2}Z",
            middle - t,
            y + r,
            middle + t,
            y + r,
            middle + u,
            y + h - r,
            middle - u,
            y + h - r
        );
        // A step softer with every level: the top is what it is about.
        let part = i as f32 / bands.len().max(2) as f32;
        pen.shape(&d, crate::mix(look.strong, look.surface, part), r);
        let centre = y + h / 2.;
        let under = if beside {
            0.
        } else {
            band.notes.len() as f32 * note_line
        };
        let mut at = centre - (band.names.len() as f32 * line + under) / 2.;
        for text in &band.names {
            let down = at + line / 2. + size * 0.35;
            pen.text(middle, down, text, size, 500, look.ink, Anchor::Middle);
            at += line;
        }
        if beside && !band.notes.is_empty() {
            let from = middle + (a + b) / 2. + 6.;
            let d = format!("M{from:.2} {centre:.2}H{:.2}", notes_x - 8.);
            pen.line(&d, look.border, 1.);
            at = centre - band.notes.len() as f32 * note_line / 2.;
        }
        for text in &band.notes {
            let down = at + note_line / 2. + small * 0.35;
            if beside {
                pen.text(notes_x, down, text, small, 400, look.muted, Anchor::Start);
                right = right.max(notes_x + pen.width(text, small, 400));
            } else {
                pen.text(middle, down, text, small, 400, look.muted, Anchor::Middle);
            }
            at += note_line;
        }
        y += h + GAP;
    }
    Ok(pen.finish(right.ceil() + 1., height.ceil()))
}

/// A level laid out: its lines, and how high it is.
struct Band {
    names: Vec<String>,
    notes: Vec<String>,
    height: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_is_a_line_with_a_note_after_the_bar() {
        let of = |code| {
            levels(code).map(|l| {
                let pairs = l.iter().map(|l| (l.name, l.note));
                pairs.collect::<Vec<_>>()
            })
        };
        assert_eq!(
            of("End to end | few, slow\n\n- Integration\nUnit|many | fast"),
            Some(vec![
                ("End to end", "few, slow"),
                ("Integration", ""),
                ("Unit", "many | fast")
            ])
        );
        assert_eq!(of("\n \n"), None);
        assert_eq!(of("A\n| only a note"), None);
    }
}
