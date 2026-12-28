//! A folder tree typed with characters (`├── src/`), drawn with joined lines and the files' own
//! icons. Anything in the block that isn't part of such a tree leaves it the code it was.

use std::sync::Arc;

use crate::fonts::Fonts;
use crate::pen::{Anchor, Pen, Sketch};
use crate::{FileIcon, Look, Refusal};

/// A longer one is read better as text, and would be a very tall picture.
const ROWS_MAX: usize = 120;

#[derive(Debug, PartialEq)]
struct Entry<'a> {
    depth: usize,
    name: &'a str,
    note: &'a str,
    folder: bool,
}

/// Where an entry's own mark is, and what follows it.
fn marked(line: &str) -> Option<(usize, &str)> {
    let mut column = 0;
    for (at, c) in line.char_indices() {
        let rest = &line[at..];
        for mark in ["├──", "└──", "├─", "└─", "|--", "`--", "+--", "\\--"] {
            if let Some(name) = rest.strip_prefix(mark) {
                return Some((column, name));
            }
        }
        if !matches!(c, ' ' | '\u{a0}' | '\t' | '│' | '|') {
            return None;
        }
        column += if c == '\t' { 4 } else { 1 };
    }
    None
}

/// `main.rs   # starts it` as the name and what is said of it.
fn named(text: &str) -> (&str, &str) {
    let text = text.trim_matches([' ', '\u{a0}', '\t']);
    let note = [" #", " //", " ←", " <-", " --", " — ", " – ", "  ", "\t"]
        .iter()
        .filter_map(|m| text.find(m))
        .min();
    let Some(at) = note else { return (text, "") };
    let (name, note) = text.split_at(at);
    let note = note.trim_start_matches([' ', '\t', '#', '/', '←', '—', '–']);
    let note = note.trim_start_matches("<-").trim_start_matches("--");
    (name.trim_end(), note.trim())
}

/// The entries, or None when it isn't a tree and nothing else.
fn entries(code: &str) -> Option<Vec<Entry<'_>>> {
    let mut entries: Vec<Entry> = vec![];
    let mut columns: Vec<usize> = vec![];
    let mut branches = 0;
    let root = usize::from(has_root(code));
    for line in code.lines() {
        if line
            .trim_matches([' ', '\u{a0}', '\t', '│', '|'])
            .is_empty()
        {
            continue;
        }
        let Some((column, text)) = marked(line) else {
            // A root, before any branch of its own. `tree` ends with a count, which says
            // nothing the picture doesn't.
            let text = line.trim();
            let count = text.contains(" director") && text.starts_with(char::is_numeric);
            if count && branches > 0 {
                continue;
            }
            let (name, note) = named(text);
            let said = [" #", " //", " ←"].iter().any(|m| text.contains(m));
            let odd = name.contains(' ') || !(note.is_empty() || said);
            if branches > 0 || !entries.is_empty() || odd {
                return None;
            }
            entries.push(Entry {
                depth: 0,
                name,
                note,
                folder: true,
            });
            continue;
        };
        branches += 1;
        while columns.last().is_some_and(|c| *c >= column) {
            columns.pop();
        }
        let depth = columns.len() + root;
        columns.push(column);
        let (name, note) = named(text);
        if name.is_empty() {
            return None;
        }
        entries.push(Entry {
            depth,
            name,
            note,
            folder: name.ends_with('/'),
        });
    }
    for i in 1..entries.len() {
        if entries[i].depth > entries[i - 1].depth {
            entries[i - 1].folder = true;
        }
    }
    (branches >= 2).then_some(entries)
}

/// Whether the first line that says something is the folder all is in.
fn has_root(code: &str) -> bool {
    code.lines()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| marked(l).is_none())
}

pub(crate) fn is_tree(code: &str) -> bool {
    entries(code).is_some_and(|e| e.len() <= ROWS_MAX)
}

pub(crate) fn sketch(
    code: &str,
    look: &Look,
    fonts: &Arc<Fonts>,
    icon: FileIcon,
) -> Result<Sketch, Refusal> {
    let entries = entries(code).ok_or(Refusal::Wrong)?;
    if entries.len() > ROWS_MAX {
        return Err(Refusal::TooBig);
    }
    let mut pen = Pen::new(look, fonts);
    let (size, small) = (pen.text_size(), pen.small());
    let (row, side, step) = (size * 1.8, size * 1.2, size * 1.6);
    let y_of = |i: usize| (i as f32 + 0.5) * row;
    let x_of = |depth: usize| depth as f32 * step;
    // The lines first: from under a folder's icon down to each of its entries.
    for (i, e) in entries.iter().enumerate().filter(|(_, e)| e.depth > 0) {
        let before = entries[..i].iter().rposition(|p| p.depth < e.depth);
        let from = before.map_or(0., |p| y_of(p) + side / 2. + 2.);
        let (x, y) = (x_of(e.depth - 1) + side / 2., y_of(i));
        let (r, end) = (look.radius.min(5) as f32, x_of(e.depth) - 4.);
        // Only the last of a folder draws the line down; the others branch off it.
        let last = !entries[i + 1..]
            .iter()
            .take_while(|n| n.depth >= e.depth)
            .any(|n| n.depth == e.depth);
        let d = if last {
            format!(
                "M{x:.2} {from:.2}V{:.2}Q{x:.2} {y:.2} {:.2} {y:.2}H{end:.2}",
                y - r,
                x + r
            )
        } else {
            format!("M{x:.2} {y:.2}H{end:.2}")
        };
        pen.line(&d, look.line_soft(), 1.);
    }
    let mut width = 0f32;
    for (i, e) in entries.iter().enumerate() {
        let (x, y) = (x_of(e.depth), y_of(i));
        let bare = e.name.trim_end_matches('/');
        let last = bare.rsplit('/').next().unwrap_or(bare);
        if let Some(art) = icon(last, e.folder) {
            pen.art(&art, x, y - side / 2., side, i);
        }
        let (at, base) = (x + side + size * 0.55, y + size * 0.35);
        let weight = if e.folder { 500 } else { 400 };
        pen.text(at, base, e.name, size, weight, look.ink, Anchor::Start);
        let mut end = at + pen.width(e.name, size, weight);
        if !e.note.is_empty() {
            end += size * 1.2;
            pen.text(end, base, e.note, small, 400, look.muted, Anchor::Start);
            end += pen.width(e.note, small, 400);
        }
        width = width.max(end);
    }
    Ok(pen.finish(width.ceil() + 2., entries.len() as f32 * row))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(code: &str) -> Option<Vec<(usize, &str, &str, bool)>> {
        let rows = entries(code)?;
        Some(
            rows.iter()
                .map(|e| (e.depth, e.name, e.note, e.folder))
                .collect(),
        )
    }

    #[test]
    fn trees_as_agents_and_tree_itself_write_them() {
        let code = "app/\n├── src/\n│   ├── main.rs   # starts it\n│   └── view\n│       └── chat.rs\n└── Cargo.toml\n";
        let want = vec![
            (0, "app/", "", true),
            (1, "src/", "", true),
            (2, "main.rs", "starts it", false),
            (2, "view", "", true),
            (3, "chat.rs", "", false),
            (1, "Cargo.toml", "", false),
        ];
        assert_eq!(rows(code), Some(want));
        // `tree`: no-break spaces and a count. Plain characters: `|--`.
        let code = ".\n├── a\n│\u{a0}\u{a0} └── b.txt\n└── c d.md\n\n2 directories, 2 files\n";
        let got = rows(code).unwrap();
        assert_eq!(got[2], (2, "b.txt", "", false));
        assert_eq!(got[3], (1, "c d.md", "", false));
        assert_eq!(got.len(), 4);
        let got = rows("|-- a\n|   `-- b\n`-- c").unwrap();
        assert_eq!(got.iter().map(|r| r.0).collect::<Vec<_>>(), [0, 1, 0]);
    }

    #[test]
    fn what_is_not_only_a_tree_stays_code() {
        for code in [
            "",
            "src/",
            "└── one",
            "┌────┐\n│ hi │\n└────┘",
            "$ ls -la\n├── a\n└── b",
            "├── a\n└── b\nand then some words",
            "a --> b\n├── a\n└── b",
        ] {
            assert_eq!(rows(code), None, "{code}");
        }
        let long = "├── a\n".repeat(ROWS_MAX + 1);
        assert!(!is_tree(&long) && rows(&long).is_some());
    }
}
