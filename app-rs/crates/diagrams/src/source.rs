//! Which code blocks are pictures, and what of their source is used. An answer may not choose
//! colours, styles, links or settings: the picture is drawn in the theme's own look, and what
//! could load or open something is left out before any parser sees it.

use serde::{Deserialize, Serialize};

use crate::Refusal;

/// The most a source may hold. A diagram anyone can read is far below it.
pub const BYTES_MAX: usize = 20_000;
pub const LINES_MAX: usize = 600;
/// The longest line: text is laid out line by line, and that gets slow with the line's length.
const LINE_MAX: usize = 2_000;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Flowchart,
    Sequence,
    State,
    Class,
    Er,
    Mindmap,
    Timeline,
    Gantt,
    /// Bars and lines (`xychart-beta`) and shares (`pie`), of Mermaid's words but drawn here.
    Chart,
    Pie,
    /// Beekumi's own block: a level per line.
    Pyramid,
    /// A folder tree typed with characters.
    Tree,
}

impl Kind {
    /// Whether it is laid out for the width there is, instead of being made smaller.
    pub fn fits(self) -> bool {
        matches!(self, Kind::Chart | Kind::Pie | Kind::Pyramid)
    }
}

/// The first word of a Mermaid source, and what it is.
const MERMAID: [(&str, Kind); 14] = [
    ("flowchart", Kind::Flowchart),
    ("graph", Kind::Flowchart),
    ("sequenceDiagram", Kind::Sequence),
    ("stateDiagram-v2", Kind::State),
    ("stateDiagram", Kind::State),
    ("classDiagram", Kind::Class),
    ("classDiagram-v2", Kind::Class),
    ("erDiagram", Kind::Er),
    ("mindmap", Kind::Mindmap),
    ("timeline", Kind::Timeline),
    ("gantt", Kind::Gantt),
    ("xychart-beta", Kind::Chart),
    ("xychart", Kind::Chart),
    ("pie", Kind::Pie),
];

/// What a code block draws, by its language and first line; None is an ordinary code block.
pub fn kind_of(lang: &str, code: &str) -> Option<Kind> {
    match lang.to_ascii_lowercase().as_str() {
        "mermaid" | "mmd" => {}
        "pyramid" => return Some(Kind::Pyramid),
        "" | "text" | "txt" | "plaintext" | "tree" | "bash" | "sh" => {
            return crate::tree::is_tree(code).then_some(Kind::Tree);
        }
        _ => return None,
    }
    let word = first_line(code)?
        .split(|c: char| c.is_whitespace() || c == ';' || c == ':')
        .next()?;
    MERMAID.iter().find(|(w, _)| *w == word).map(|(_, k)| *k)
}

/// Whether a Mermaid source still being written hasn't said what it is: its first line after
/// settings and comments isn't complete.
pub fn unsaid(lang: &str, code: &str) -> bool {
    let complete = code.rfind('\n').map_or("", |end| &code[..end]);
    matches!(lang.to_ascii_lowercase().as_str(), "mermaid" | "mmd")
        && first_line(complete).is_none()
}

/// The first line that says something, trimmed: after the front matter (`---` … `---`), comments
/// and `%%{init: …}%%`, which may take several lines.
fn first_line(code: &str) -> Option<&str> {
    let mut lines = code.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut line = lines.next()?;
    if line == "---" {
        lines.find(|l| *l == "---")?;
        line = lines.next()?;
    }
    loop {
        if line.starts_with("%%{") {
            while !line.contains("}%%") {
                line = lines.next()?;
            }
        } else if !line.starts_with("%%") {
            return Some(line);
        }
        line = lines.next()?;
    }
}

/// The source with nothing in it that sets a style, a setting or a link, or [`Refusal::TooBig`].
pub fn clean(kind: Kind, code: &str) -> Result<String, Refusal> {
    if code.len() > BYTES_MAX
        || code.lines().count() > LINES_MAX
        || code.lines().any(|l| l.len() > LINE_MAX)
    {
        return Err(Refusal::TooBig);
    }
    // XML has no way to write these, so no picture can.
    let code: String = code
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect();
    if matches!(kind, Kind::Pyramid | Kind::Tree) {
        return Ok(code);
    }
    let mut out = String::with_capacity(code.len());
    let mut directive = false;
    let mut kept = code.lines().peekable();
    while kept.peek().is_some_and(|l| l.trim().is_empty()) {
        kept.next();
    }
    if kept.peek().is_some_and(|l| l.trim() == "---") {
        kept.next();
        for line in kept.by_ref() {
            if line.trim() == "---" {
                break;
            }
        }
    }
    for line in kept {
        let said = line.trim();
        // `%%{init: …}%%`, on one line or several, and comments.
        if directive || said.starts_with("%%") {
            directive = (directive || said.starts_with("%%{")) && !said.contains("}%%");
            continue;
        }
        if let Some(line) = plain(kind, line) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    Ok(out)
}

/// The line without styles and links; None when it is only that.
fn plain(kind: Kind, line: &str) -> Option<String> {
    let said = line.trim_start();
    let indent = &line[..line.len() - said.len()];
    let word = said.split(char::is_whitespace).next().unwrap_or("");
    let rest = said[word.len()..].trim_start();
    // A node may have a keyword's name (`link --> b`): then an arrow or a shape follows.
    let names = |c: char| c.is_alphanumeric() || c == '_' || c == '"' || c == '*';
    let statement = rest.starts_with(names);
    let styled = match kind {
        Kind::Flowchart => ["style", "linkStyle", "classDef", "click"].as_slice(),
        Kind::State | Kind::Er => &["style", "classDef", "click"],
        Kind::Class => &["style", "classDef", "cssClass", "click", "link", "callback"],
        Kind::Sequence => &["link", "links", "properties", "details"],
        Kind::Gantt => &["click"],
        _ => &[],
    };
    if styled.contains(&word) && statement {
        return None;
    }
    if kind == Kind::Sequence {
        // Frames without the colour the answer picked for them.
        if word == "rect" {
            return Some(format!("{indent}rect rgba(128, 128, 128, 0.08)"));
        }
        if word == "box" {
            return Some(format!("{indent}box transparent {}", uncoloured(rest)));
        }
    }
    Some(line.to_string())
}

/// `Aqua Server side` or `rgb(1, 2, 3) Server side` as `Server side`.
fn uncoloured(title: &str) -> &str {
    if title.starts_with("rgb") || title.starts_with("hsl") {
        return title.split_once(')').map_or("", |(_, t)| t.trim());
    }
    let (first, rest) = title.split_once(' ').unwrap_or((title, ""));
    let colour = first.starts_with('#')
        || [
            "transparent",
            "aqua",
            "black",
            "blue",
            "cyan",
            "gray",
            "green",
            "grey",
            "lightblue",
            "lightgray",
            "lightgreen",
            "lightgrey",
            "lightyellow",
            "orange",
            "pink",
            "purple",
            "red",
            "white",
            "yellow",
        ]
        .contains(&first.to_ascii_lowercase().as_str());
    if colour {
        rest.trim()
    } else {
        title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_says_what_it_is_with_its_first_whole_line() {
        for half in [
            "",
            "flowch",
            "---",
            "---\ntitle: x\n",
            "---\ntitle: x\n---\n",
            "%%{init: {\n 'theme': 'dark'\n}}%%\n",
            "%% why\n\ngitGr",
        ] {
            assert!(unsaid("mermaid", half), "{half}");
        }
        for said in ["gitGraph\n", "---\ntitle: x\n---\ngitGraph\n commit"] {
            assert!(!unsaid("mermaid", said), "{said}");
        }
        assert!(!unsaid("rust", ""));
    }

    #[test]
    fn a_mermaid_block_of_a_kind_that_is_drawn_is_a_picture() {
        for (code, kind) in [
            ("graph TD\n a-->b", Kind::Flowchart),
            ("\n  flowchart LR;", Kind::Flowchart),
            ("%% why\nsequenceDiagram\n", Kind::Sequence),
            ("---\ntitle: x\n---\ngantt", Kind::Gantt),
            ("%%{init: {}}%%\nstateDiagram-v2", Kind::State),
            ("%%{init: {\n 'theme': 'dark'\n}}%%\n\npie", Kind::Pie),
            ("xychart-beta horizontal\n", Kind::Chart),
            ("pie title Pets", Kind::Pie),
        ] {
            assert_eq!(kind_of("mermaid", code), Some(kind), "{code}");
        }
        assert_eq!(kind_of("Mermaid", "mindmap\n x"), Some(Kind::Mindmap));
        assert_eq!(kind_of("pyramid", ""), Some(Kind::Pyramid));
        let tree = "src/\n├── a.rs\n└── b.rs";
        assert_eq!(kind_of("", tree), Some(Kind::Tree));
        for (lang, code) in [
            ("rust", tree),
            ("text", "graph TD"),
            ("", "graph TD"),
            ("mermaid", ""),
            ("mermaid", "---\ntitle: x"),
            ("mermaid", "gitGraph\n commit"),
            ("mermaid", "flowcharts"),
        ] {
            assert_eq!(kind_of(lang, code), None, "{lang}: {code}");
        }
    }

    #[test]
    fn styles_settings_and_links_are_left_out() {
        let code = "---\nconfig:\n  themeCSS: x\n---\n%%{init: {\n\"themeCSS\": \"y\"\n}}%%\nflowchart TD\n  A --> B\n  style A fill:#f00\n  classDef hot fill:red\n  linkStyle 0 stroke:red\n  click A \"https://evil.example\"\n  click --> C\n  class A hot";
        assert_eq!(
            clean(Kind::Flowchart, code).unwrap(),
            "flowchart TD\n  A --> B\n  click --> C\n  class A hot\n"
        );
        let code = "classDiagram\n class A\n link A \"https://evil.example\"\n style A fill:red";
        assert_eq!(
            clean(Kind::Class, code).unwrap(),
            "classDiagram\n class A\n"
        );
        let code = "sequenceDiagram\n link A: x @ https://evil.example\n rect rgb(1, 2, 3)\n box Aqua Server side\n box Front\n box rgb(1,2,3) Three\n A->>B: rect red";
        assert_eq!(
            clean(Kind::Sequence, code).unwrap(),
            "sequenceDiagram\n rect rgba(128, 128, 128, 0.08)\n box transparent Server side\n box transparent Front\n box transparent Three\n A->>B: rect red\n"
        );
    }

    #[test]
    fn a_source_past_any_limit_is_refused() {
        let ok = |code: &str| clean(Kind::Flowchart, code).is_ok();
        assert!(ok(&"a\n".repeat(LINES_MAX)));
        assert!(!ok(&"a\n".repeat(LINES_MAX + 1)));
        assert!(!ok(&"x".repeat(LINE_MAX + 1)));
        assert!(!ok(&format!("{}\n", "x".repeat(99)).repeat(BYTES_MAX / 90)));
        assert_eq!(clean(Kind::Er, "a\0b\u{7}\tc").unwrap(), "ab\tc\n");
    }
}
