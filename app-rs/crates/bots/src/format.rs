//! An agent's Markdown for Telegram (#292): plain text, and beside it which parts of it are bold,
//! code, a link… (`entities`). Nothing has to be escaped that way, so no sign in an answer can
//! make Telegram refuse it, as it can with `parse_mode`.
//!
//! What Telegram has no formatting for is written out: a heading is a bold line, a list has
//! bullets, a table is aligned when a phone can show it, else each row is an entry. A link shows
//! where it goes: an agent's words may be somebody else's.

use std::collections::HashMap;
use std::ops::Range;

use beekumi_chat::sent;
use markdown::mdast::{AlignKind, List, Node, Table};
use markdown::ParseOptions;
use serde::{Deserialize, Serialize};

use crate::text::{chunks, cut, REST};

/// A longer answer goes as it is: far more than `PARTS_MAX` messages hold, and slow to parse.
const SOURCE_MAX: usize = 64 * 1024;
/// Telegram drops the formatting of a message after this much of it.
const ENTITIES_MAX: usize = 100;
/// The widest table, in characters, that a phone shows without wrapping its lines.
const TABLE_MAX: usize = 32;
const INDENT: &str = "   ";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Bold,
    Italic,
    Strikethrough,
    Code,
    Pre,
    Blockquote,
    TextLink,
}

/// How a part of a message looks, as the Bot API takes it: offset and length in UTF-16 units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entity {
    #[serde(rename = "type")]
    pub kind: Kind,
    pub offset: usize,
    pub length: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// One message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Part {
    pub text: String,
    pub entities: Vec<Entity>,
}

/// `text` as it is, in messages of at most `max` UTF-16 units, at most `most` of them.
pub(crate) fn plain(text: &str, max: usize, most: usize) -> Vec<Part> {
    (chunks(text, max, most).into_iter())
        .map(|text| Part {
            text,
            entities: vec![],
        })
        .collect()
}

/// The same with `markdown` formatted, between `before` and `after`, which are plain. Markdown
/// that can't be read (nested too deep, or the parser gives up) goes as it was written.
pub(crate) fn formatted(
    before: &str,
    markdown: &str,
    after: &str,
    max: usize,
    most: usize,
) -> Vec<Part> {
    let Some(body) = read(markdown).filter(|r| !r.text.trim().is_empty()) else {
        return plain(&format!("{before}{markdown}{after}"), max, most);
    };
    let mut all = Rich {
        text: before.to_string(),
        marks: vec![],
    };
    all.append(body);
    all.text += after;
    let parts = all.split(max, most, ENTITIES_MAX);
    // The words matter more than all of their looks.
    if parts.len() > most {
        return all.split(max, most, usize::MAX);
    }
    parts
}

/// How the bytes `at` of a text look; `more` is a link's address or a code block's language.
#[derive(Clone, Debug, PartialEq)]
struct Mark {
    at: Range<usize>,
    kind: Kind,
    more: Option<String>,
}

/// Text and its marks, by their start; of two that overlap one is inside the other.
#[derive(Clone, Debug, Default, PartialEq)]
struct Rich {
    text: String,
    marks: Vec<Mark>,
}

impl Rich {
    fn append(&mut self, other: Rich) {
        let by = self.text.len();
        self.text += &other.text;
        self.marks.extend(other.marks.into_iter().map(|m| Mark {
            at: m.at.start + by..m.at.end + by,
            ..m
        }));
    }

    /// Code takes no other look, so bold and the like stop before it and go on behind it.
    fn tidy(&mut self) {
        let mut code: Vec<Range<usize>> = (self.marks.iter())
            .filter(|m| matches!(m.kind, Kind::Code | Kind::Pre))
            .map(|m| m.at.clone())
            .collect();
        code.sort_by_key(|r| r.start);
        let mut out = Vec::with_capacity(self.marks.len());
        for m in std::mem::take(&mut self.marks) {
            if !matches!(m.kind, Kind::Bold | Kind::Italic | Kind::Strikethrough) {
                out.push(m);
                continue;
            }
            let mut from = m.at.start;
            let first = code.partition_point(|c| c.end <= m.at.start);
            for c in code[first..].iter().take_while(|c| c.start < m.at.end) {
                out.push(Mark {
                    at: from..c.start.max(from),
                    ..m.clone()
                });
                from = c.end;
            }
            out.push(Mark {
                at: from..m.at.end.max(from),
                ..m
            });
        }
        out.retain(|m| !self.text[m.at.clone()].trim().is_empty());
        out.sort_by_key(|m| (m.at.start, std::cmp::Reverse(m.at.end)));
        self.marks = out;
    }

    /// In messages of at most `max` units and `looks` entities. What is cut in two looks the
    /// same in both.
    fn split(&self, max: usize, most: usize, looks: usize) -> Vec<Part> {
        let text = &self.text;
        let end = text.trim_end().len();
        let mut at = self.skip(0, end);
        let mut out = vec![];
        while at < end {
            if out.len() == most {
                out.extend(plain(REST, max, 1));
                break;
            }
            let to = self.end_of_part(at, end, max, looks);
            let shown = at + text[at..to].trim_end().len();
            out.push(self.part(at..shown));
            at = self.skip(to, end);
        }
        out
    }

    /// Where a message that begins at `from` has its first sign. Code keeps its indent.
    fn skip(&self, from: usize, end: usize) -> usize {
        let trim = |from: usize, signs: &[char]| {
            end - self.text[from..end].trim_start_matches(signs).len()
        };
        let at = trim(from, &['\n', ' ', '\t']);
        let code = (self.marks.iter()).find(|m| m.kind == Kind::Pre && m.at.end > from);
        match code.filter(|m| m.at.start < at) {
            Some(m) => trim(m.at.start.max(from), &['\n']),
            None => at,
        }
    }

    /// Where the message that starts at `at` ends.
    fn end_of_part(&self, at: usize, end: usize, max: usize, looks: usize) -> usize {
        let text = &self.text;
        let mut to = at + cut(&text[at..end], max);
        let next = (self.marks.iter()).filter(|m| m.at.end > at).nth(looks);
        if let Some(m) = next.filter(|m| m.at.start > at) {
            to = to.min(m.at.start);
        }
        if to == end {
            return end;
        }
        // Code that fits in one message starts the next one, unless this one gets too short.
        let code = (self.marks.iter()).find(|m| {
            m.kind == Kind::Pre
                && (m.at.start < to && to < m.at.end)
                && m.at.start - at.min(m.at.start) >= (to - at) / 4
                && units(&text[m.at.clone()]) <= max
        });
        if let Some(m) = code.filter(|m| m.at.start > at) {
            return m.at.start;
        }
        let head = &text[at..to];
        let good = |i: &usize| *i > head.len() / 2;
        (head.rfind('\n').filter(good))
            .or_else(|| head.rfind(' ').filter(good))
            .map_or(to, |i| at + i)
    }

    fn part(&self, r: Range<usize>) -> Part {
        let entities = (self.marks.iter())
            .filter_map(|m| {
                let (from, to) = (m.at.start.max(r.start), m.at.end.min(r.end));
                if from >= to {
                    return None;
                }
                let link = m.kind == Kind::TextLink;
                Some(Entity {
                    kind: m.kind,
                    offset: units(&self.text[r.start..from]),
                    length: units(&self.text[from..to]),
                    url: m.more.clone().filter(|_| link),
                    language: m.more.clone().filter(|_| !link),
                })
            })
            .collect();
        Part {
            text: self.text[r].to_string(),
            entities,
        }
    }
}

/// How long Telegram finds `s`.
fn units(s: &str) -> usize {
    s.encode_utf16().count()
}

fn read(md: &str) -> Option<Rich> {
    if md.len() > SOURCE_MAX {
        return None;
    }
    let options = ParseOptions {
        // "~5 to ~10" strikes nothing out.
        gfm_strikethrough_single_tilde: false,
        ..ParseOptions::gfm()
    };
    let root = sent::tree(md, &options)?;
    let mut w = Writer::default();
    w.collect(&root);
    w.blocks(root.children().map_or(&[], Vec::as_slice), 2);
    w.out.tidy();
    Some(w.out)
}

#[derive(Default)]
struct Writer {
    out: Rich,
    /// What a new line starts with, inside a list.
    indent: String,
    /// The looks that apply now: none is said twice.
    open: Vec<Kind>,
    /// `[name]: address` lines.
    defs: HashMap<String, String>,
}

impl Writer {
    fn collect(&mut self, n: &Node) {
        if let Node::Definition(d) = n {
            let known = self.defs.entry(d.identifier.clone());
            known.or_insert_with(|| d.url.clone());
        }
        for c in n.children().into_iter().flatten() {
            self.collect(c);
        }
    }

    fn push(&mut self, s: &str) {
        for c in s.chars().filter(|c| shown(*c)) {
            self.out.text.push(c);
            if c == '\n' {
                self.out.text += &self.indent;
            }
        }
    }

    /// `lines` line ends: 2 leave an empty line.
    fn gap(&mut self, lines: usize) {
        self.out.text += &"\n".repeat(lines - 1);
        self.push("\n");
    }

    /// Starts a line without an indent, for what Telegram gives a box of its own.
    fn own_line(&mut self) {
        let kept = self.out.text.trim_end_matches(' ').len();
        self.out.text.truncate(kept);
        if kept > 0 && !self.out.text.ends_with('\n') {
            self.out.text.push('\n');
        }
    }

    fn marked(&mut self, kind: Kind, more: Option<String>, f: impl FnOnce(&mut Self)) {
        if self.open.contains(&kind) {
            return f(self);
        }
        self.open.push(kind);
        let from = self.out.text.len();
        f(self);
        self.open.pop();
        self.mark(from, kind, more);
    }

    fn mark(&mut self, from: usize, kind: Kind, more: Option<String>) {
        let at = from..self.out.text.len();
        if !at.is_empty() {
            self.out.marks.push(Mark { at, kind, more });
        }
    }

    fn blocks(&mut self, nodes: &[Node], lines: usize) {
        let drawn = nodes.iter().filter(|n| !matches!(n, Node::Definition(_)));
        for (i, n) in drawn.enumerate() {
            if i > 0 {
                self.gap(lines);
            }
            self.block(n);
        }
    }

    fn block(&mut self, n: &Node) {
        match n {
            Node::Paragraph(p) => self.inlines(&p.children),
            Node::Heading(h) => self.marked(Kind::Bold, None, |w| w.inlines(&h.children)),
            Node::Code(c) => self.pre(&c.value, language(c.lang.as_deref())),
            Node::Blockquote(q) => self.unindented(|w| {
                w.marked(Kind::Blockquote, None, |w| w.blocks(&q.children, 2));
            }),
            Node::List(l) => self.list(l),
            Node::Table(t) => self.table(t),
            Node::ThematicBreak(_) => self.push("\u{2014}\u{2014}\u{2014}"),
            Node::FootnoteDefinition(f) => {
                self.push(&format!("[{}] ", f.identifier));
                self.blocks(&f.children, 1);
            }
            n => self.inline(n),
        }
    }

    /// Draws a block at the line's start; the lines after it are indented again.
    fn unindented(&mut self, f: impl FnOnce(&mut Self)) {
        self.own_line();
        let indent = std::mem::take(&mut self.indent);
        f(self);
        self.indent = indent;
    }

    fn pre(&mut self, code: &str, language: Option<String>) {
        self.unindented(|w| w.marked(Kind::Pre, language, |w| w.push(code)));
    }

    fn list(&mut self, l: &List) {
        let first = l.start.unwrap_or(1);
        for (i, n) in l.children.iter().enumerate() {
            let Node::ListItem(item) = n else { continue };
            if i > 0 {
                self.gap(if l.spread { 2 } else { 1 });
            }
            let sign = match (item.checked, l.ordered) {
                (Some(true), _) => "\u{2611} ".into(),
                (Some(false), _) => "\u{2610} ".into(),
                (None, true) => format!("{}. ", first as usize + i),
                (None, false) => "\u{2022} ".to_string(),
            };
            self.push(&sign);
            self.indent += INDENT;
            self.blocks(&item.children, if item.spread { 2 } else { 1 });
            self.indent.truncate(self.indent.len() - INDENT.len());
        }
    }

    /// A cell's words, on one line.
    fn cell(&mut self, n: &Node) -> Rich {
        let out = std::mem::take(&mut self.out);
        let indent = std::mem::take(&mut self.indent);
        self.inlines(n.children().map_or(&[], Vec::as_slice));
        self.indent = indent;
        let mut cell = std::mem::replace(&mut self.out, out);
        // As long as before, so the marks still fit.
        cell.text = cell.text.replace('\n', " ");
        cell
    }

    fn table(&mut self, t: &Table) {
        let mut rows: Vec<Vec<Rich>> = vec![];
        for row in &t.children {
            let cells = row.children().map_or(&[][..], Vec::as_slice);
            rows.push(cells.iter().map(|c| self.cell(c)).collect());
        }
        if rows.is_empty() {
            return;
        }
        if let Some(lines) = aligned(&rows, &t.align) {
            return self.pre(&lines, None);
        }
        let head = rows.remove(0);
        if rows.is_empty() {
            rows.push(vec![]);
        }
        for (i, row) in rows.into_iter().enumerate() {
            if i > 0 {
                self.gap(2);
            }
            let mut cells = row.into_iter().enumerate();
            let mut any = false;
            if let Some((_, first)) = cells.next() {
                any = !first.text.trim().is_empty();
                self.marked(Kind::Bold, None, |w| {
                    let marks = first.marks.into_iter().filter(|m| m.kind != Kind::Bold);
                    w.out.append(Rich {
                        text: first.text,
                        marks: marks.collect(),
                    });
                });
            }
            for (col, cell) in cells.filter(|(_, c)| !c.text.trim().is_empty()) {
                if std::mem::replace(&mut any, true) {
                    self.gap(1);
                }
                if let Some(h) = head.get(col).filter(|h| !h.text.trim().is_empty()) {
                    self.out.append(h.clone());
                    self.push(": ");
                }
                self.out.append(cell);
            }
        }
    }

    fn inlines(&mut self, nodes: &[Node]) {
        nodes.iter().for_each(|n| self.inline(n));
    }

    fn inline(&mut self, n: &Node) {
        match n {
            Node::Text(t) => self.push(&t.value),
            Node::Strong(s) => self.marked(Kind::Bold, None, |w| w.inlines(&s.children)),
            Node::Emphasis(e) => self.marked(Kind::Italic, None, |w| w.inlines(&e.children)),
            Node::Delete(d) => self.marked(Kind::Strikethrough, None, |w| w.inlines(&d.children)),
            Node::InlineCode(c) => self.marked(Kind::Code, None, |w| w.push(&c.value)),
            Node::Break(_) => self.push("\n"),
            Node::Link(l) => self.link(&l.url, |w| w.inlines(&l.children)),
            Node::LinkReference(l) => match self.defs.get(&l.identifier).cloned() {
                Some(url) => self.link(&url, |w| w.inlines(&l.children)),
                None => self.inlines(&l.children),
            },
            Node::Image(i) => self.link(&i.url, |w| w.push(&i.alt)),
            Node::ImageReference(i) => match self.defs.get(&i.identifier).cloned() {
                Some(url) => self.link(&url, |w| w.push(&i.alt)),
                None => self.push(&i.alt),
            },
            Node::FootnoteReference(f) => self.push(&format!("[{}]", f.identifier)),
            Node::Html(h) => match is_break(&h.value) {
                true => self.push("\n"),
                false => self.push(&h.value),
            },
            n => match n.children() {
                Some(c) => self.inlines(c),
                None => self.push(&n.to_string()),
            },
        }
    }

    /// A link's words, and its address behind them unless they are the address. Only a web
    /// address can be pressed.
    fn link(&mut self, url: &str, words: impl FnOnce(&mut Self)) {
        let url: String = (url.chars())
            .filter(|c| shown(*c) && !c.is_whitespace())
            .collect();
        let (from, marks) = (self.out.text.len(), self.out.marks.len());
        words(self);
        let label = self.out.text[from..].trim().to_string();
        if label.is_empty() {
            return self.push(&url);
        }
        if url.is_empty() || bare(&label) == bare(&url) {
            return;
        }
        if is_web(&url) {
            // Code can't be pressed.
            let mut i = 0;
            self.out.marks.retain(|m| {
                i += 1;
                i <= marks || m.kind != Kind::Code
            });
            self.mark(from, Kind::TextLink, Some(url.clone()));
        }
        self.push(&format!(" ({url})"));
    }
}

/// Not the signs that are no text, or turn the reading direction round, which could make an
/// address look like another one.
fn shown(c: char) -> bool {
    let turns = matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    !turns && (!c.is_control() || matches!(c, '\n' | '\t'))
}

fn is_web(url: &str) -> bool {
    url::Url::parse(url)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

/// An address without what a link's words may leave out of it.
fn bare(s: &str) -> &str {
    let rest = ["https://", "http://", "mailto:"]
        .iter()
        .find_map(|p| s.strip_prefix(p));
    let s = rest.unwrap_or(s);
    s.strip_suffix('/').unwrap_or(s)
}

fn is_break(html: &str) -> bool {
    let t: String = html.split_whitespace().collect();
    t.eq_ignore_ascii_case("<br>") || t.eq_ignore_ascii_case("<br/>")
}

/// A code block's language, when it is a name.
fn language(lang: Option<&str>) -> Option<String> {
    let l = lang?;
    let name = |c: char| c.is_ascii_alphanumeric() || "+-#_.".contains(c);
    (l.len() <= 32 && !l.is_empty() && l.chars().all(name)).then(|| l.to_string())
}

/// The table as aligned lines; None when a phone would wrap them, or when a character may not be
/// as wide as the others (Khmer, Chinese, emoji).
fn aligned(rows: &[Vec<Rich>], align: &[AlignKind]) -> Option<String> {
    let even = |c: char| c < '\u{300}' || matches!(c, '\u{2010}'..='\u{2027}');
    if !rows.iter().flatten().all(|c| c.text.chars().all(even)) {
        return None;
    }
    let long = |c: &Rich| c.text.trim().chars().count();
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols)
        .map(|i| {
            (rows.iter().filter_map(|r| r.get(i)).map(long))
                .max()
                .unwrap_or(0)
        })
        .collect();
    if widths.iter().sum::<usize>() + 2 * cols.saturating_sub(1) > TABLE_MAX {
        return None;
    }
    let line = |cells: Vec<String>| cells.join("  ").trim_end().to_string();
    let mut out: Vec<String> = (rows.iter())
        .map(|r| {
            let cells = widths.iter().enumerate().map(|(i, w)| {
                let t = r.get(i).map_or("", |c| c.text.trim());
                match align.get(i) {
                    Some(AlignKind::Right) => format!("{t:>w$}"),
                    Some(AlignKind::Center) => format!("{t:^w$}"),
                    _ => format!("{t:<w$}"),
                }
            });
            line(cells.collect())
        })
        .collect();
    out.insert(1, line(widths.iter().map(|w| "-".repeat(*w)).collect()));
    Some(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(md: &str) -> Part {
        let mut p = formatted("", md, "", 4096, 8);
        assert_eq!(p.len(), 1, "{p:?}");
        p.remove(0)
    }

    /// What an entity covers, by its UTF-16 offsets as Telegram counts them.
    fn covered(p: &Part) -> Vec<(Kind, String)> {
        let u: Vec<u16> = p.text.encode_utf16().collect();
        (p.entities.iter())
            .map(|e| {
                let t = String::from_utf16(&u[e.offset..e.offset + e.length]).unwrap();
                (e.kind, t)
            })
            .collect()
    }

    fn looks(md: &str) -> (String, Vec<(Kind, String)>) {
        let p = one(md);
        let c = covered(&p);
        (p.text, c)
    }

    fn said(kind: Kind, t: &str) -> (Kind, String) {
        (kind, t.to_string())
    }

    #[test]
    fn an_answers_signs_become_its_looks() {
        use Kind::*;
        let md = "## How it's built\n\n**Chat:** *or* ~~not~~ `x*y`, ~5 to ~6\n\n> a quote\n> goes on\n\n```rust\nfn main() {\n    a();\n}\n```\n\nDone.";
        let (text, c) = looks(md);
        assert_eq!(
            text,
            "How it's built\n\nChat: or not x*y, ~5 to ~6\n\na quote\ngoes on\n\nfn main() {\n    a();\n}\n\nDone."
        );
        assert_eq!(
            c,
            [
                said(Bold, "How it's built"),
                said(Bold, "Chat:"),
                said(Italic, "or"),
                said(Strikethrough, "not"),
                said(Code, "x*y"),
                said(Blockquote, "a quote\ngoes on"),
                said(Pre, "fn main() {\n    a();\n}"),
            ]
        );
        assert_eq!(one(md).entities[6].language.as_deref(), Some("rust"));
        // Code has no other look, so bold goes around it.
        assert_eq!(
            looks("**the `app-rs`:** x").1,
            [said(Bold, "the "), said(Code, "app-rs"), said(Bold, ":")]
        );
        // One inside another.
        assert_eq!(
            looks("**a *b* c**").1,
            [said(Bold, "a b c"), said(Italic, "b")]
        );
    }

    #[test]
    fn entities_are_as_the_bot_api_takes_them() {
        let p = one("[a](https://x.example/b)\n\n```sh\nls\n```");
        assert_eq!(
            serde_json::to_value(&p.entities).unwrap(),
            serde_json::json!([
                { "type": "text_link", "offset": 0, "length": 1, "url": "https://x.example/b" },
                { "type": "pre", "offset": 25, "length": 2, "language": "sh" },
            ])
        );
        let v = serde_json::to_value(&p.entities[0]).unwrap();
        assert_eq!(serde_json::from_value::<Entity>(v).unwrap(), p.entities[0]);
    }

    #[test]
    fn offsets_count_as_utf_16_does() {
        let p = one("\u{1f41d} សួស្តី **ពិភពលោក** \u{1f600} `x`");
        assert_eq!(
            covered(&p),
            [said(Kind::Bold, "ពិភពលោក"), said(Kind::Code, "x")]
        );
        // An emoji is two units, a Khmer letter one.
        assert_eq!(p.entities[0].offset, 2 + 1 + "សួស្តី".chars().count() + 1);
    }

    #[test]
    fn lists_have_bullets_numbers_and_boxes() {
        let (text, c) = looks(
            "- one\n- two\n  1. a\n  2. b\n\nthen\n\n3. three\n4. four\n\n- [x] done\n- [ ] open",
        );
        assert_eq!(
            text,
            "\u{2022} one\n\u{2022} two\n   1. a\n   2. b\n\nthen\n\n3. three\n4. four\n\n\u{2611} done\n\u{2610} open"
        );
        assert!(c.is_empty());
        // Code in a list keeps its own indent only, and the words after it the list's.
        let (text, c) = looks("- run\n  ```\n  a\n    b\n  ```\n  after\n- next");
        assert_eq!(text, "\u{2022} run\na\n  b\n   after\n\u{2022} next");
        assert_eq!(c, [said(Kind::Pre, "a\n  b")]);
        assert_eq!(looks("- ```\n  a\n  ```").0, "\u{2022}\na");
    }

    #[test]
    fn a_link_never_hides_where_it_goes() {
        let (text, c) = looks("See [your bank](https://evil.example/x).");
        assert_eq!(text, "See your bank (https://evil.example/x).");
        assert_eq!(c, [said(Kind::TextLink, "your bank")]);
        // Another address as its words is no better.
        let (text, _) = looks("[https://bank.example](https://evil.example)");
        assert_eq!(text, "https://bank.example (https://evil.example)");
        // The address itself is said once.
        for md in [
            "https://a.example/b",
            "<https://a.example/b>",
            "[https://a.example/b](https://a.example/b)",
            "[a.example/b](https://a.example/b/)",
        ] {
            let (text, c) = looks(md);
            assert!(text.ends_with("a.example/b") && c.is_empty(), "{text}");
        }
        assert_eq!(looks("mail a@b.example").0, "mail a@b.example");
        // Only the web can be pressed.
        for url in ["javascript:x", "tg://join?a=b", "src/a.rs", "file:///etc"] {
            let (text, c) = looks(&format!("[here]({url})"));
            assert_eq!((text, c), (format!("here ({url})"), vec![]));
        }
        let (text, c) = looks(
            "[`a.rs`](https://x.example/a.rs) ![shot](shot.png) [r][n]\n\n[n]: https://n.example",
        );
        assert_eq!(
            text,
            "a.rs (https://x.example/a.rs) shot (shot.png) r (https://n.example)"
        );
        assert_eq!(c, [said(Kind::TextLink, "a.rs"), said(Kind::TextLink, "r")]);
        // Nothing turns the direction round.
        let (text, _) = looks("[a\u{202e}](https://x.example/\u{202e}cod.exe)");
        assert!(!text.contains('\u{202e}'), "{text}");
    }

    #[test]
    fn a_narrow_table_is_aligned_and_a_wide_one_is_entries() {
        let (text, c) = looks("| Repo | Files |\n| --- | ---: |\n| **app** | 12 |\n| host | 3 |");
        assert_eq!(text, "Repo  Files\n----  -----\napp      12\nhost      3");
        assert_eq!(c, [said(Kind::Pre, &text)]);
        let wide = "| Repo | Role |\n| --- | --- |\n| `app-rs` | The window, and all of the logic behind it |\n| host-rs | The background program |\n| | nobody |";
        let (text, c) = looks(wide);
        assert_eq!(
            text,
            "app-rs\nRole: The window, and all of the logic behind it\n\nhost-rs\nRole: The background program\n\nRole: nobody"
        );
        assert_eq!(c, [said(Kind::Code, "app-rs"), said(Kind::Bold, "host-rs")]);
        // Not as wide as other letters, so nothing would line up.
        assert_eq!(
            looks("| a | b |\n| - | - |\n| ខ្មែរ | \u{1f41d} |").0,
            "ខ្មែរ\nb: \u{1f41d}"
        );
        assert_eq!(looks("| a | b |\n| - | - |").0, "a  b\n-  -");
    }

    #[test]
    fn a_long_answer_looks_right_in_every_part() {
        let words = "word ".repeat(60);
        let code = (0..40)
            .map(|i| format!("    line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let md = format!("**{}**\n\n```py\n{code}\n```\n\nThe end.", words.trim());
        let parts = formatted("", &md, "", 200, 50);
        assert!(parts.len() > 3);
        for p in &parts {
            assert!(units(&p.text) <= 200, "{}", units(&p.text));
            covered(p);
        }
        let all = |kind: Kind| -> String {
            (parts.iter().flat_map(covered))
                .filter(|(k, _)| *k == kind)
                .map(|(_, t)| t.replace(['\n', ' '], ""))
                .collect()
        };
        assert_eq!(all(Kind::Bold), "word".repeat(60));
        assert_eq!(all(Kind::Pre), code.replace(['\n', ' '], ""));
        // Every line of code whole, with its indent.
        let lines = parts
            .iter()
            .filter(|p| p.entities.iter().any(|e| e.kind == Kind::Pre));
        assert!(lines
            .flat_map(|p| p.text.lines())
            .filter(|l| l.contains("line"))
            .all(|l| l.starts_with("    line ")));
    }

    #[test]
    fn code_keeps_its_first_indent_and_a_table_its_columns() {
        let (text, c) = looks("```\n    a\n  b\n```");
        assert_eq!(
            (text.as_str(), c),
            ("    a\n  b", vec![said(Kind::Pre, "    a\n  b")])
        );
        assert_eq!(
            looks("| | Files |\n| --- | --- |\n| app | 12 |").0,
            "     Files\n---  -----\napp  12"
        );
        // Also in the message it starts after a cut.
        let md = format!(
            "{}\n\n```\n    x\n{}```",
            "a ".repeat(60),
            "  y\n".repeat(30)
        );
        let parts = formatted("", &md, "", 180, 8);
        assert!(parts[1].text.starts_with("    x\n  y"), "{parts:?}");
        assert_eq!(looks("   plain").0, "plain");
    }

    #[test]
    fn code_that_fits_is_not_cut_in_two() {
        let md = format!("{}\n\n```\n{}\n```", "a ".repeat(60), "x\n".repeat(50));
        let parts = formatted("", &md, "", 180, 8);
        assert_eq!(parts.len(), 2);
        assert_eq!(covered(&parts[1]).len(), 1);
        assert_eq!(parts[1].text.lines().count(), 50);
    }

    #[test]
    fn a_part_has_no_more_looks_than_telegram_shows() {
        let parts = formatted("", &"`a` b ".repeat(250), "", 4096, 8);
        assert_eq!(
            parts.iter().map(|p| p.entities.len()).collect::<Vec<_>>(),
            [100, 100, 50]
        );
        // Rather a part without some looks than an answer without its end.
        let parts = formatted("", &"`a` b ".repeat(950), "", 4096, 8);
        assert_eq!(parts.len(), 1);
        // Longer than it may be: said so.
        let parts = formatted("", &"word ".repeat(900), "", 100, 8);
        assert_eq!((parts.len(), parts[8].text.as_str()), (9, REST));
    }

    #[test]
    fn plain_words_stand_around_the_answer() {
        let parts = formatted(
            "Asked: \u{201c}**x** [a](b)\u{201d}\n\n",
            "**y**",
            "\n\nStopped.",
            4096,
            8,
        );
        assert_eq!(
            parts[0].text,
            "Asked: \u{201c}**x** [a](b)\u{201d}\n\ny\n\nStopped."
        );
        assert_eq!(covered(&parts[0]), [said(Kind::Bold, "y")]);
    }

    #[test]
    fn odd_markdown_still_arrives() {
        assert_eq!(looks("**open and `half").0, "**open and `half");
        assert_eq!(looks("```\nno end").1, [said(Kind::Pre, "no end")]);
        assert_eq!(
            looks("a <b>c</b><br>d &amp; \\*e\\*").0,
            "a <b>c</b>\nd & *e*"
        );
        // Nothing to draw: as written.
        assert_eq!(looks("[a]: https://x.example").0, "[a]: https://x.example");
        // The parser panics on this one, and deep nesting would run it out of stack.
        assert!(one("1. ```\n-").text.contains("```"));
        for deep in [
            "> ".repeat(10_000) + "x",
            "- ".repeat(10_000) + "x",
            "*a ".repeat(3_000) + &"b* ".repeat(3_000),
            "[".repeat(10_000) + "x" + &"](a)".repeat(5_000),
        ] {
            let parts = formatted("", &deep, "", 4096, 8);
            assert!(!parts.is_empty() && parts.iter().all(|p| units(&p.text) <= 4096));
        }
        let long = "**a** ".repeat(SOURCE_MAX / 6 + 1);
        assert!(formatted("", &long, "", 4096, 8)[0].entities.is_empty());
    }

    /// Bits of Markdown in every order: each entity lies in its text and none crosses another.
    #[test]
    fn whatever_the_markdown_the_entities_fit_the_text() {
        const BITS: &[&str] = &[
            "**",
            "*",
            "_",
            "~~",
            "`",
            "```\n",
            "> ",
            "- ",
            "\n",
            "\n\n",
            "  ",
            "1. ",
            "[",
            "](https://a.example)",
            "# ",
            "| a | b |\n| - | - |\n",
            "| ",
            "ខ្មែរ",
            "\u{1f41d}",
            "word ",
            "<br>",
            "![",
            "\\",
            "---\n",
            "\t",
        ];
        let mut seed = 7u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        for _ in 0..3000 {
            let md: String = (0..next(40)).map(|_| BITS[next(BITS.len())]).collect();
            for p in formatted("", &md, "", 40, 200) {
                assert!(units(&p.text) <= 40, "{md:?}");
                covered(&p);
                for (i, a) in p.entities.iter().enumerate() {
                    for b in &p.entities[i + 1..] {
                        let (a1, b1) = (a.offset + a.length, b.offset + b.length);
                        let apart = a1 <= b.offset || b1 <= a.offset;
                        let inside = (a.offset <= b.offset && b1 <= a1)
                            || (b.offset <= a.offset && a1 <= b1);
                        assert!(apart || inside, "{md:?}: {a:?} {b:?}");
                    }
                }
            }
        }
    }
}
