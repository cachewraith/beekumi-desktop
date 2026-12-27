//! Rules every screen keeps, checked on the source itself: what can be clicked says so with
//! the pointer (#291), and answers the press (#300).

use std::path::{Path, PathBuf};

/// The source with strings, chars and comments blanked, byte for byte in place.
fn code(t: &str) -> Vec<u8> {
    let b = t.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        let end = if b[i..].starts_with(b"//") {
            t[i..].find('\n').map_or(b.len(), |n| i + n)
        } else if b[i] == b'r'
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
            && b[i + 1..]
                .iter()
                .find(|c| **c != b'#')
                .is_some_and(|c| *c == b'"')
        {
            let hashes = b[i + 1..].iter().take_while(|c| **c == b'#').count();
            let close = format!("\"{}", "#".repeat(hashes));
            let from = i + 2 + hashes;
            t[from..]
                .find(&close)
                .map_or(b.len(), |n| from + n + close.len())
        } else if b[i] == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            j + 1
        } else if b[i] == b'\'' && b.get(i + 1) == Some(&b'\\') {
            t[i + 3..].find('\'').map_or(b.len(), |n| i + 4 + n)
        } else if b[i] == b'\'' && b.get(i + 2) == Some(&b'\'') {
            i + 3
        } else {
            i += 1;
            continue;
        };
        let end = end.min(b.len());
        for c in &mut out[i..end] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
        i = end;
    }
    out
}

/// The end of the bracket opened at `i` (one past it).
fn closed(m: &[u8], i: usize) -> usize {
    let mut depth = 0;
    for (k, c) in m.iter().enumerate().skip(i) {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    m.len()
}

/// What gives an element a press that fades (`motion.rs`), as its child and around it.
const PRESS_CHILD: [&str; 4] = ["glow(", "press(", "chosen(", "chip_fill("];
const PRESS_AROUND: [&str; 3] = ["hover_fill(", "row_fill(", "page::line("];

/// Whether `m`, the source up to a bracket's end, opens on a call of one of `names`.
fn calls_one(m: &[u8], names: &[&str]) -> bool {
    let text = String::from_utf8_lossy(m);
    let path = |c: char| c == '(' || c == ':' || c == '_' || c.is_alphanumeric() || c == ' ';
    let head = text.split(|c| !path(c) && c != '\n').next().unwrap_or("");
    let head = head.trim_start_matches(|c: char| c == '(' || c.is_whitespace());
    names.iter().any(|n| {
        head.find(n)
            .is_some_and(|at| at == 0 || head[..at].ends_with("::") && !head[..at].contains('('))
    })
}

/// The method chain that goes on at `i`: the names it calls, and "press" for a child or a
/// wrapper that gives it one.
fn chain(m: &[u8], mut i: usize) -> Vec<String> {
    let mut calls = vec![];
    let skip = |mut k: usize| {
        while m.get(k).is_some_and(u8::is_ascii_whitespace) {
            k += 1;
        }
        k
    };
    loop {
        let k = skip(i);
        if m.get(k) != Some(&b'.') {
            return calls;
        }
        let from = k + 1;
        let mut to = from;
        while m
            .get(to)
            .is_some_and(|c| c.is_ascii_alphanumeric() || b"_:<>".contains(c))
        {
            to += 1;
        }
        let name = String::from_utf8_lossy(&m[from..to]).into_owned();
        i = if m.get(to) == Some(&b'(') {
            let end = closed(m, to);
            // What `.when(…)` and `.map(…)` add counts as the element's own.
            if matches!(name.as_str(), "when" | "map" | "when_some" | "when_else") {
                calls.extend(on_same(&m[to..end]));
                let arg = String::from_utf8_lossy(&m[to..end]).into_owned();
                if PRESS_AROUND.iter().any(|n| arg.contains(n)) {
                    calls.push("press".into());
                }
            }
            if name == "child" && calls_one(&m[to..end], &PRESS_CHILD) {
                calls.push("press".into());
            }
            end
        } else {
            to
        };
        calls.push(name);
    }
}

/// What the closure in `m` (`(ok, |d| d.on_click(f))`) calls on the element it is given: up to
/// two chains deep, so a child's own clicks don't count.
fn on_same(m: &[u8]) -> Vec<String> {
    let Some(args) = m.iter().position(|c| *c == b'|') else {
        return vec![];
    };
    let mut calls = vec![];
    let mut depth = 0;
    for k in args..m.len() {
        match m[k] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'd' if depth <= 0
                && !m[k - 1].is_ascii_alphanumeric()
                && m[k - 1] != b'_'
                && !m
                    .get(k + 1)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') =>
            {
                calls.extend(chain(m, k + 1));
            }
            _ => {}
        }
    }
    calls
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Elements that take clicks in `t` and don't set a cursor, by line.
fn without_pointer(t: &str) -> Vec<usize> {
    let m = code(t);
    let text = String::from_utf8_lossy(&m).into_owned();
    let mut bad = vec![];
    // The app's `Switch` points by itself; the kit's `Checkbox` doesn't.
    for (head, always) in [("div()", false), ("Checkbox::new(", true)] {
        for (at, _) in text.match_indices(head) {
            let open = at + head.find('(').unwrap();
            let calls = chain(&m, closed(&m, open));
            let clicks = always || calls.iter().any(|c| c == "on_click");
            if clicks && !calls.iter().any(|c| c.starts_with("cursor")) {
                bad.push(text[..at].matches('\n').count() + 1);
            }
        }
    }
    bad
}

/// Elements in `t` that take clicks, here or from who calls for them (a button's role), and stay
/// as they are while pressed: the line and the source from there on.
fn without_press(t: &str) -> Vec<(usize, &str)> {
    let m = code(t);
    let text = String::from_utf8_lossy(&m).into_owned();
    let mut bad = vec![];
    for (at, head) in text.match_indices("div()") {
        let calls = chain(&m, at + head.len());
        let has = |name: &str| calls.iter().any(|c| c == name);
        let around = text[..at].trim_end();
        let wrapped = PRESS_AROUND.iter().any(|n| around.ends_with(n));
        let button = has("cursor_pointer") && (has("a11y_button") || has("role"));
        if (has("on_click") || button) && !has("press") && !wrapped {
            bad.push((text[..at].matches('\n').count() + 1, &t[at..]));
        }
    }
    bad
}

/// What takes clicks without a press of its own: the file, what its id has (empty: all of the
/// file), and why.
const NO_PRESS: [(&str, &str, &str); 10] = [
    (
        "shell/mac_lights.rs",
        "",
        "the Mac's own dots, as the system draws them",
    ),
    (
        "profile.rs",
        "fb-viewer",
        "a click beside the picture closes it",
    ),
    (
        "chat_view/extras.rs",
        "viewer-{}",
        "a click beside the picture closes it",
    ),
    (
        "scheduled_view.rs",
        "sw-box-",
        "only keeps a switch's click from its row",
    ),
    (
        "chat_view/extras.rs",
        "unnote-",
        "attach_chip gives it the fill",
    ),
    (
        "chat_view/extras.rs",
        "unfile-",
        "attach_chip gives it the fill",
    ),
    (
        "chat_view/peers.rs",
        "unpeer-",
        "attach_chip gives it the fill",
    ),
    (
        "shell/sidebar/chats.rs",
        "side-chat-{}",
        "row_fill gives it the card's, over its surface",
    ),
    (
        "shell/sidebar.rs",
        "ws-tg-{}",
        "the project's whole row takes the press",
    ),
    (
        "shell/sidebar.rs",
        "ws-row-{}",
        "the project's whole row takes the press",
    ),
];

#[test]
fn the_scan_sees_a_missing_press() {
    let lines = |t| -> Vec<usize> { without_press(t).iter().map(|(l, _)| *l).collect() };
    assert_eq!(lines("div()\n.id(\"a\").on_click(f)"), [1]);
    assert_eq!(lines("\ndiv().a11y_button(n).cursor_pointer()"), [2]);
    // Its child's press isn't its own.
    assert_eq!(
        lines("div().on_click(f).child(div().child(motion::press(r)))"),
        [1]
    );
    for ok in [
        "div().on_click(f).child(crate::motion::press(r))",
        "div().on_click(f).child(motion::glow(None, c, r))",
        "div().on_click(f).child(\n    crate::motion::chosen(on, c, r),\n)",
        "div().when(ok, |d| d.child(motion::press(r)).on_click(f))",
        "div().on_click(f).map(|d| crate::motion::hover_fill(d, k, None, c))",
        "crate::motion::row_fill(\n    div().id(i).cursor_pointer().on_click(f), k, None, c)",
        "div().child(b)",
    ] {
        assert!(lines(ok).is_empty(), "{ok}");
    }
}

/// "Every click gets a smooth answer": what can be clicked shows the press, through the shared
/// helpers in `motion.rs`.
#[test]
fn what_can_be_clicked_answers_the_press() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![];
    sources(&src, &mut files);
    let mut bad = vec![];
    for f in files.iter().filter(|f| !f.ends_with("ui_rules.rs")) {
        let t = std::fs::read_to_string(f).unwrap();
        let rel = f.strip_prefix(&src).unwrap().to_string_lossy();
        let rel = rel.replace('\\', "/");
        for (line, from) in without_press(&t) {
            let from = from.lines().take(3).collect::<Vec<_>>().join("\n");
            let known =
                |(file, id, _): &(&str, &str, &str)| rel.starts_with(file) && from.contains(id);
            if !NO_PRESS.iter().any(known) {
                bad.push(format!("{rel}:{line}"));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "nothing shows the press (motion::glow, hover_fill or press):\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_scan_sees_a_missing_pointer() {
    assert_eq!(
        without_pointer("div()\n.id(\"a)\")\n.on_click(|_| {})"),
        [1]
    );
    assert!(without_pointer("div().cursor_pointer().on_click(f)").is_empty());
    assert!(without_pointer("div().child(div().cursor_pointer().on_click(f))").is_empty());
    assert_eq!(
        without_pointer("div().cursor_pointer().child(div().on_click(f))"),
        [1]
    );
    assert_eq!(without_pointer("Checkbox::new(\"x\").checked(on)"), [1]);
    assert_eq!(without_pointer("div().when(ok, |d| d.on_click(f))"), [1]);
    assert_eq!(
        without_pointer("div().when(ok, |d| {\nlet f = g(1);\nd.on_click(f)\n})"),
        [1]
    );
    assert!(
        without_pointer("div().when(ok, |d| d.child(b().when(i, |d| d.on_click(f))))").is_empty()
    );
}

/// "Make sure there is a pointer cursor everywhere a click does something."
#[test]
fn what_can_be_clicked_has_the_pointer() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![];
    sources(&src, &mut files);
    let mut bad = vec![];
    for f in files {
        // The Mac's window dots keep the arrow, as every Mac window's do.
        if f.ends_with("ui_rules.rs") || f.ends_with("shell/mac_lights.rs") {
            continue;
        }
        let t = std::fs::read_to_string(&f).unwrap();
        for line in without_pointer(&t) {
            bad.push(format!(
                "{}:{line}",
                f.strip_prefix(&src).unwrap().display()
            ));
        }
    }
    assert!(bad.is_empty(), "no pointer cursor:\n{}", bad.join("\n"));
}
