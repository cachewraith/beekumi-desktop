//! The message box's Markdown while it is typed (#305): what each piece of the text will be
//! once sent, by the rules of [`super`], so the box can show it; and what a new line in a list
//! or quote starts with. The text itself is never changed by how it looks.

use std::ops::Range;

use markdown::mdast::Node;

use super::{
    fence, inner, is_blank, is_emphasis, is_heading, is_quote, is_typed_list, is_web, list_sign,
    parse, range,
};
use crate::slash::split_mentions;

/// Longer text is shown plain: it is read again with every key.
const MAX_LEN: usize = 16 * 1024;

/// How a piece of the text looks. Signs (`**`, `#`, fences) are also what they stand around.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Look {
    pub heading: bool,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    /// Code in a line.
    pub code: bool,
    /// A code block, its fences too.
    pub block: bool,
    pub quote: bool,
    pub link: bool,
    /// A list item's bullet or number.
    pub bullet: bool,
    /// Goes away once sent.
    pub sign: bool,
}

#[derive(Clone, Copy)]
enum Mark {
    Heading,
    Bold,
    Italic,
    Strike,
    Code,
    Block,
    Quote,
    Link,
    Bullet,
    Sign,
}

const MARKS: usize = Mark::Sign as usize + 1;

/// The pieces of `text` that aren't plain, in order and apart from each other.
pub fn looks(text: &str) -> Vec<(Range<usize>, Look)> {
    let ours = |c| matches!(c, '\u{FDD0}'..='\u{FDD5}' | '\0' | '\u{FEFF}' | '\r');
    if text.len() > MAX_LEN || text.contains(ours) {
        return Vec::new();
    }
    let src = hide_paths(text);
    let Some(root) = parse(&src) else {
        return Vec::new();
    };
    let mut m = Marker {
        src: &src,
        out: Vec::new(),
    };
    m.blocks(root.children().map_or(&[][..], |c| c), false);
    flat(m.out)
}

/// `text` with the signs in its `@paths` made letters, so they are none: every place stays
/// the same.
fn hide_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for part in split_mentions(text) {
        if !part.mention {
            out.push_str(&part.text);
            continue;
        }
        // `**see @src/a.ts**`: the closing signs are not the path's.
        let path = part.text.trim_end_matches(['*', '~', '`']);
        out.extend(path.chars().map(|c| match c {
            c if c.is_ascii_punctuation() => 'x',
            c => c,
        }));
        out.push_str(&part.text[path.len()..]);
    }
    out
}

/// The marks' ranges, which stand in each other, as pieces one after the other.
fn flat(marks: Vec<(Range<usize>, Mark)>) -> Vec<(Range<usize>, Look)> {
    let mut edges: Vec<(usize, Mark, isize)> = marks
        .into_iter()
        .filter(|(r, _)| !r.is_empty())
        .flat_map(|(r, m)| [(r.start, m, 1), (r.end, m, -1)])
        .collect();
    edges.sort_by_key(|(at, ..)| *at);
    let mut on = [0isize; MARKS];
    let mut out: Vec<(Range<usize>, Look)> = Vec::new();
    let mut from = 0;
    for (at, mark, step) in edges {
        let has = |m: Mark| on[m as usize] > 0;
        let look = Look {
            heading: has(Mark::Heading),
            bold: has(Mark::Bold),
            italic: has(Mark::Italic),
            strike: has(Mark::Strike),
            code: has(Mark::Code),
            block: has(Mark::Block),
            quote: has(Mark::Quote),
            link: has(Mark::Link),
            bullet: has(Mark::Bullet),
            sign: has(Mark::Sign),
        };
        if at > from && look != Look::default() {
            out.push((from..at, look));
        }
        from = at;
        on[mark as usize] += step;
    }
    out
}

struct Marker<'a> {
    src: &'a str,
    out: Vec<(Range<usize>, Mark)>,
}

impl Marker<'_> {
    fn add(&mut self, r: Range<usize>, mark: Mark) {
        self.out.push((r, mark));
    }

    fn blocks(&mut self, nodes: &[Node], in_item: bool) {
        let mut heading = false;
        for (i, node) in nodes.iter().enumerate() {
            let r = range(node);
            heading = !in_item && is_heading(self.src, nodes, i, heading);
            match node {
                Node::Heading(h) => {
                    if heading {
                        self.add(r.start..inner(&h.children).start, Mark::Sign);
                        self.add(r, Mark::Heading);
                    }
                    self.runs(&h.children);
                }
                Node::Paragraph(p) => self.runs(&p.children),
                Node::Blockquote(q) if is_quote(&self.src[r.clone()]) && !is_blank(node) => {
                    self.quote_signs(r.clone());
                    self.add(r, Mark::Quote);
                    self.blocks(&q.children, in_item);
                }
                Node::List(l) if !is_typed_list(self.src, nodes, i) => {
                    for item in &l.children {
                        let at = range(item).start;
                        self.add(at..at + list_sign(&self.src[at..]), Mark::Bullet);
                        self.blocks(item.children().map_or(&[][..], |c| c), true);
                    }
                }
                Node::Code(_) => self.code_block(r),
                Node::Table(t) => {
                    for cell in t.children.iter().flat_map(|r| r.children()).flatten() {
                        self.runs(cell.children().map_or(&[][..], |c| c));
                    }
                }
                _ => {}
            }
        }
    }

    /// The `>` each line of the quote `r` starts with.
    fn quote_signs(&mut self, r: Range<usize>) {
        let mut at = r.start;
        for line in self.src[r].split('\n') {
            for (i, c) in line.char_indices() {
                match c {
                    '>' => self.add(at + i..at + i + 1, Mark::Sign),
                    ' ' | '\t' => {}
                    _ => break,
                }
            }
            at += line.len() + 1;
        }
    }

    fn code_block(&mut self, r: Range<usize>) {
        let src = &self.src[r.clone()];
        let Some(f) = fence(src).filter(|f| f.meant) else {
            return;
        };
        let first = src.find('\n').unwrap_or(src.len());
        self.add(r.start..r.start + first, Mark::Sign);
        if f.closed {
            let last = src.trim_end().rfind('\n').map_or(0, |i| i + 1);
            self.add(r.start + last..r.end, Mark::Sign);
        }
        self.add(r, Mark::Block);
    }

    fn runs(&mut self, nodes: &[Node]) {
        for node in nodes {
            let r = range(node);
            let (mark, signs) = match node {
                Node::Strong(_) => (Mark::Bold, 2),
                Node::Emphasis(_) => (Mark::Italic, 1),
                Node::Delete(_) => (Mark::Strike, 2),
                Node::InlineCode(_) => {
                    let src = &self.src[r.clone()];
                    if !src.contains('\n') {
                        let ticks = src.len() - src.trim_start_matches('`').len();
                        self.add(r.start..r.start + ticks, Mark::Sign);
                        self.add(r.end - ticks..r.end, Mark::Sign);
                        self.add(r, Mark::Code);
                    }
                    continue;
                }
                Node::Link(l) => {
                    if is_web(&l.url) && l.title.is_none() && !l.children.is_empty() {
                        let text = inner(&l.children);
                        self.add(r.start..text.start, Mark::Sign);
                        self.add(text.end..r.end, Mark::Sign);
                        self.add(text, Mark::Link);
                    }
                    self.runs(&l.children);
                    continue;
                }
                _ => continue,
            };
            if is_emphasis(self.src, &r, signs) {
                self.add(r.start..r.start + signs, Mark::Sign);
                self.add(r.end - signs..r.end, Mark::Sign);
                self.add(r, mark);
            }
            self.runs(node.children().map_or(&[][..], |c| c));
        }
    }
}

/// What a new line does in a list or quote.
#[derive(Debug, PartialEq, Eq)]
pub enum NewLine {
    /// It goes on: the line break and what the next line starts with.
    GoOn(String),
    /// An item with nothing in it ends the list: this line is emptied instead.
    End(Range<usize>),
}

/// None: the line at `caret` is no list or quote (or is code), a new line is only that.
pub fn new_line(text: &str, caret: usize) -> Option<NewLine> {
    let start = text.get(..caret)?.rfind('\n').map_or(0, |i| i + 1);
    let end = text[caret..].find('\n').map_or(text.len(), |i| caret + i);
    if in_code(&text[..start]) {
        return None;
    }
    let line = &text[start..end];
    let mut next = String::from("\n");
    let mut rest = line;
    let mut signs = false;
    loop {
        let bare = rest.trim_start_matches([' ', '\t']);
        next.push_str(&rest[..rest.len() - bare.len()]);
        rest = bare;
        match rest.strip_prefix('>') {
            Some(r) if r.is_empty() || r.starts_with(' ') => {
                next.push('>');
                signs = true;
                rest = r;
            }
            _ => break,
        }
    }
    let sign = list_sign(rest);
    // `2024. That year`: no list.
    if (1..=4).contains(&sign) && rest[sign..].starts_with([' ', '\t']) {
        signs = true;
        match rest[..sign - 1].parse::<u32>() {
            Ok(n) => next.push_str(&format!("{}{}", n + 1, &rest[sign - 1..sign])),
            Err(_) => next.push_str(&rest[..sign]),
        }
        let after = &rest[sign..];
        rest = after.trim_start_matches([' ', '\t']);
        next.push_str(&after[..after.len() - rest.len()]);
        if let Some(r) = ["[ ] ", "[x] ", "[X] "]
            .iter()
            .find_map(|t| rest.strip_prefix(t))
        {
            next.push_str("[ ] ");
            rest = r;
        }
    }
    if !signs || caret < end - rest.len() {
        return None;
    }
    Some(if rest.trim().is_empty() {
        NewLine::End(start..end)
    } else {
        NewLine::GoOn(next)
    })
}

/// Whether a code block is still open after `before`.
fn in_code(before: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    for line in before.lines() {
        let line = line.trim_start_matches([' ', '\t', '>']);
        let Some(sign) = line.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let rest = line.trim_start_matches(sign);
        let n = line.len() - rest.len();
        open = match open {
            None if n >= 3 && !rest.contains('`') => Some((sign, n)),
            Some((s, least)) if s == sign && n >= least && rest.trim().is_empty() => None,
            o => o,
        };
    }
    open.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pieces' text with their looks' names.
    fn seen(text: &str) -> Vec<(&str, String)> {
        looks(text)
            .into_iter()
            .map(|(r, l)| {
                let names = [
                    (l.heading, "heading"),
                    (l.bold, "bold"),
                    (l.italic, "italic"),
                    (l.strike, "strike"),
                    (l.code, "code"),
                    (l.block, "block"),
                    (l.quote, "quote"),
                    (l.link, "link"),
                    (l.bullet, "bullet"),
                    (l.sign, "sign"),
                ];
                let on: Vec<_> = names.iter().filter(|(on, _)| *on).map(|n| n.1).collect();
                (&text[r], on.join(" "))
            })
            .collect()
    }

    fn is(text: &str, want: &[(&str, &str)]) {
        let want: Vec<_> = want.iter().map(|(t, l)| (*t, l.to_string())).collect();
        assert_eq!(seen(text), want, "{text}");
    }

    #[test]
    fn typed_markdown_has_its_looks() {
        is("## Hi", &[("## ", "heading sign"), ("Hi", "heading")]);
        is(
            "a **b *c*** ~~d~~",
            &[
                ("**", "bold sign"),
                ("b ", "bold"),
                ("*", "bold italic sign"),
                ("c", "bold italic"),
                ("*", "bold italic sign"),
                ("**", "bold sign"),
                ("~~", "strike sign"),
                ("d", "strike"),
                ("~~", "strike sign"),
            ],
        );
        is(
            "> - `x`",
            &[
                (">", "quote sign"),
                (" ", "quote"),
                ("-", "quote bullet"),
                (" ", "quote"),
                ("`", "code quote sign"),
                ("x", "code quote"),
                ("`", "code quote sign"),
            ],
        );
        is(
            "```rs\nlet a;\n```",
            &[
                ("```rs", "block sign"),
                ("\nlet a;\n", "block"),
                ("```", "block sign"),
            ],
        );
        is(
            "[a](https://b.c)",
            &[("[", "sign"), ("a", "link"), ("](https://b.c)", "sign")],
        );
    }

    #[test]
    fn what_stays_as_typed_once_sent_looks_plain() {
        for s in [
            "src/__init__.py *.rs and src/*",
            "x = 1\n# a comment\ny = 2",
            "- old\n+ new",
            "@src/_a_/*b*.rs",
            "a\r\n**b**",
        ] {
            is(s, &[]);
        }
        is(
            "**@a/b_c**",
            &[("**", "bold sign"), ("@a/b_c", "bold"), ("**", "bold sign")],
        );
        assert!(looks(&"**a** ".repeat(MAX_LEN)).is_empty());
    }

    #[test]
    fn a_new_line_goes_on_with_a_list() {
        let go = |text: &str| match new_line(text, text.len()) {
            Some(NewLine::GoOn(s)) => s,
            other => panic!("{text:?}: {other:?}"),
        };
        assert_eq!(go("a\n- b"), "\n- ");
        assert_eq!(go("  * b"), "\n  * ");
        assert_eq!(go("9. b"), "\n10. ");
        assert_eq!(go("2) b"), "\n3) ");
        assert_eq!(go("- [x] b"), "\n- [ ] ");
        assert_eq!(go("> b"), "\n> ");
        assert_eq!(go("> 1. b"), "\n> 2. ");
        assert_eq!(go("```\nx\n```\n- b"), "\n- ");
    }

    #[test]
    fn an_empty_item_ends_it_and_the_rest_is_only_a_line() {
        assert_eq!(new_line("- a\n- ", 6), Some(NewLine::End(4..6)));
        assert_eq!(new_line("> ", 2), Some(NewLine::End(0..2)));
        for s in ["", "a", "-a", "--- a", "2024. That", "```\n- a", ">>> a"] {
            assert_eq!(new_line(s, s.len()), None, "{s}");
        }
        // Before the item's text.
        assert_eq!(new_line("- a", 0), None);
        assert_eq!(new_line("ខ្មែរ", 1), None);
    }
}
