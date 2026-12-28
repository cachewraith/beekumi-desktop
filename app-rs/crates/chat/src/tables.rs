//! Columns of numbers in an answer's tables line up on the right (#309), so 9 and 201 can be
//! compared at a glance. The kit reads a column's side from the row of dashes under the header, so
//! that row is written again (`---` as `--:`): the text keeps its length, and what Copy gives is
//! the answer itself, not this.

use std::borrow::Cow;

/// `md` with its columns of numbers on the right. A column that says its own side keeps it.
pub fn align_numbers(md: &str) -> Cow<'_, str> {
    if !md.contains('|') {
        return Cow::Borrowed(md);
    }
    let lines: Vec<(usize, &str)> = md
        .split_inclusive('\n')
        .scan(0, |at, l| {
            let from = *at;
            *at += l.len();
            Some((from, l))
        })
        .collect();
    let mut out: Option<Vec<u8>> = None;
    let mut fence: Option<(char, usize)> = None;
    let mut ix = 0;
    while ix < lines.len() {
        let line = lines[ix].1.trim();
        fence = match fence {
            None => opens(line),
            Some((mark, long)) => {
                let closes = line.len() >= long && line.chars().all(|c| c == mark);
                (!closes).then_some((mark, long))
            }
        };
        ix += 1;
        if fence.is_some() || ix < 2 || !lines[ix - 2].1.contains('|') {
            continue;
        }
        let (at, rule) = lines[ix - 1];
        let Some(dashes) = delimiters(rule) else {
            continue;
        };
        if cells(lines[ix - 2].1).len() != dashes.len() {
            continue;
        }
        let rows: Vec<Vec<&str>> = lines[ix..]
            .iter()
            .map(|(_, l)| l.trim())
            .take_while(|l| l.contains('|'))
            .map(cells)
            .collect();
        for (col, end) in dashes.into_iter().enumerate() {
            let Some(end) = end else { continue };
            let mut said = rows
                .iter()
                .filter_map(|r| r.get(col).copied())
                .filter(|c| !blank(c))
                .peekable();
            if said.peek().is_some() && said.all(is_number) {
                out.get_or_insert_with(|| md.as_bytes().to_vec())[at + end] = b':';
            }
        }
        ix += rows.len();
    }
    match out.map(String::from_utf8) {
        Some(Ok(text)) => Cow::Owned(text),
        _ => Cow::Borrowed(md),
    }
}

/// The fence a line of code begins with, after the marks of a list: its character and how many.
/// Only a line of as many of them, and nothing else, ends that code.
fn opens(line: &str) -> Option<(char, usize)> {
    let line = line.trim_start_matches(|c: char| c.is_ascii_digit() || "-+*.) \t".contains(c));
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let long = line.chars().take_while(|c| *c == mark).count();
    // Backticks later in the line: code within a sentence.
    let words = mark == '`' && line[long..].contains('`');
    (long >= 3 && !words).then_some((mark, long))
}

/// A row's cells, trimmed: split at each `|` that isn't escaped, the outer ones left out.
fn cells(row: &str) -> Vec<&str> {
    let row = row.trim();
    let row = row.strip_prefix('|').unwrap_or(row);
    let mut out = vec![];
    let (mut from, mut escaped) = (0, false);
    for (i, c) in row.char_indices() {
        match c {
            '|' if !escaped => {
                out.push(row[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
        escaped = c == '\\' && !escaped;
    }
    if from < row.len() {
        out.push(row[from..].trim());
    }
    out
}

/// For a row of dashes, where in it each column's last dash is, if that column names no side and
/// has a dash to spare.
fn delimiters(rule: &str) -> Option<Vec<Option<usize>>> {
    let cols = cells(rule);
    let dashes = |c: &&str| {
        let c = c.strip_prefix(':').unwrap_or(c);
        let c = c.strip_suffix(':').unwrap_or(c);
        !c.is_empty() && c.bytes().all(|b| b == b'-')
    };
    if !rule.contains('|') || cols.is_empty() || !cols.iter().all(dashes) {
        return None;
    }
    Some(
        cols.into_iter()
            .map(|c| {
                let end = c.as_ptr() as usize - rule.as_ptr() as usize + c.len() - 1;
                (c.len() > 1 && !c.contains(':')).then_some(end)
            })
            .collect(),
    )
}

/// Says there is no number: not a reason to put the others on the left.
fn blank(cell: &str) -> bool {
    matches!(
        plain(cell).to_ascii_lowercase().as_str(),
        "" | "-" | "\u{2013}" | "\u{2014}" | "n/a" | "?"
    )
}

/// The cell without the marks of bold, italics and code around it.
fn plain(cell: &str) -> &str {
    cell.trim_matches(['*', '_', '`', '~', ' '])
}

/// One number, maybe with a sign or currency before it and a short unit after it: `1,204`,
/// `+3.5 %`, `$12`, `140 ms`. A date, a version or a range isn't one.
fn is_number(cell: &str) -> bool {
    let s = plain(cell).trim_start_matches(|c: char| {
        "+-\u{2212}\u{b1}~\u{2248}<>\u{2264}\u{2265}$\u{20ac}\u{a3}\u{a5}\u{17db} ".contains(c)
    });
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || ".,_'\u{2019}\u{a0}\u{202f}".contains(c)))
        .unwrap_or(s.len());
    let (number, unit) = s.split_at(end);
    let unit = unit.trim();
    number.starts_with(|c: char| c.is_ascii_digit())
        && number.matches('.').count() <= 1
        && unit.chars().count() <= 5
        && !unit.starts_with(['-', '/', ':'])
        && !unit.contains(|c: char| c.is_ascii_digit() || c.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_of_numbers_goes_to_the_right_and_the_text_keeps_its_length() {
        let md = "Before\n\n| name | n | time |\n| --- | --- | :--- |\n| a | 201 | 4 s |\n| b | 9 | 1 s |\n\nafter";
        let got = align_numbers(md);
        assert_eq!(
            got,
            md.replace("| --- | --- | :--- |", "| --- | --: | :--- |")
        );
        assert_eq!(got.len(), md.len());
    }

    #[test]
    fn what_is_not_a_table_of_numbers_stays_as_it_is() {
        for md in [
            "no table",
            "a | b",
            // Words, dates and versions; nothing under the header; one dash.
            "| a |\n| --- |\n| 3 files left |",
            "| a |\n| --- |\n| 2026-12-01 |",
            "| a |\n| --- |\n| 1.2.3 |",
            "| a |\n| --- |\n| 3 |\n| many |",
            "| a |\n| --- |\n| - |",
            "| a |\n| --- |",
            "| a |\n| - |\n| 3 |",
            // A row of dashes that isn't under a header of as many cells, and one in code.
            "| a |\n| --- | --- |\n| 3 | 3 |",
            "```\n| a |\n| --- |\n| 3 |\n```",
            // Code that shows code: a shorter fence, or one with a language, doesn't end it.
            "````md\n```\nx\n```\n| a |\n| --- |\n| 3 |\n````",
            "~~~\n```\n| a |\n| --- |\n| 3 |\n~~~",
            "```md\n```rust\n| a |\n| --- |\n| 3 |\n```",
            "- ```\n  | a |\n  | --- |\n  | 3 |\n  ```",
        ] {
            assert!(matches!(align_numbers(md), Cow::Borrowed(_)), "{md}");
        }
    }

    #[test]
    fn numbers_come_with_signs_units_and_gaps() {
        for n in [
            "1,204",
            "+3.5 %",
            "$12",
            "**140 ms**",
            "`7`",
            "~3x",
            "\u{2212}4",
        ] {
            assert!(is_number(n), "{n}");
        }
        for n in ["", "a1", "1-2", "3/4", "12:30", "5 of 6", "v2"] {
            assert!(!is_number(n), "{n}");
        }
        let md = "a|b\n---|---\nx|1\ny|n/a\nz|";
        assert_eq!(align_numbers(md), "a|b\n---|--:\nx|1\ny|n/a\nz|");
        // After code that ended, and after code within a sentence, tables are tables again.
        for before in ["````\n```\n````\n", "```a``` b\n"] {
            let md = format!("{before}\n| a |\n| --- |\n| 3 |");
            assert_eq!(align_numbers(&md), md.replace("---", "--:"), "{md}");
        }
        // An escaped bar is part of its cell; Khmer before a table moves no byte.
        let md = "ខ្មែរ\n\n| a\\|b | n |\n|---|---|\n| x | 1 |";
        assert_eq!(align_numbers(md), md.replace("|---|---|", "|---|--:|"));
    }
}
