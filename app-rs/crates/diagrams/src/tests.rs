//! Whole pictures: each kind as an answer would write it, and sources that mean harm.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::*;

static FONTS: [&[u8]; 3] = [
    include_bytes!("../../app/assets/fonts/Geist-400.ttf"),
    include_bytes!("../../app/assets/fonts/Geist-600.ttf"),
    include_bytes!("../../app/assets/fonts/JetBrainsMono-400.ttf"),
];

pub(crate) fn fonts() -> &'static Arc<fonts::Fonts> {
    static ONE: OnceLock<Arc<fonts::Fonts>> = OnceLock::new();
    ONE.get_or_init(|| Arc::new(fonts::Fonts::new(&FONTS)))
}

pub(crate) fn look() -> Look {
    Look {
        dark: true,
        canvas: Rgb(0x111111),
        surface: Rgb(0x1c1c1c),
        group: Rgb(0x161616),
        strong: Rgb(0x262626),
        border: Rgb(0x333333),
        line: Rgb(0x777777),
        ink: Rgb(0xeeeeee),
        muted: Rgb(0x999999),
        accent: Rgb(0x4c8dff),
        series: vec![
            Rgb(0x3987e5),
            Rgb(0xd95926),
            Rgb(0x199e70),
            Rgb(0xc98500),
            Rgb(0x9085e9),
        ],
        text: 130,
        radius: 8,
    }
}

fn request(kind: Kind, code: &str, want: Want) -> Request {
    Request {
        kind,
        code: code.into(),
        look: look(),
        room: 720,
        want,
    }
}

const FLOW: &str = "flowchart LR\n  A[Request] --> B{Signed in?}\n  B -->|yes| C[Open the pane]\n  B -->|no| D[Sign in]\n  subgraph Later\n    C --> E[(Session)]\n  end";

const GOOD: [(Kind, &str, &[&str]); 9] = [
    (Kind::Flowchart, FLOW, &["Request", "Signed in?", "yes", "Session", "Later"]),
    (
        Kind::Sequence,
        "sequenceDiagram\n  participant U as User\n  participant A as App\n  U->>+A: Send\n  A-->>-U: Answer\n  Note over U,A: Over one pipe\n  alt it fails\n    A->>U: Say why\n  end",
        &["User", "App", "Send", "Answer", "Over one pipe", "Say why"],
    ),
    // What the plain drawing can't do yet, a stick figure, comes from the second one.
    (
        Kind::Sequence,
        "sequenceDiagram\n  actor U as Person\n  participant A as App\n  U->>A: Hello there",
        &["Person", "App", "Hello there"],
    ),
    (
        Kind::State,
        "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running: send\n  Running --> Idle: done",
        &["Idle", "Running", "send", "done"],
    ),
    (
        Kind::Class,
        "classDiagram\n  class Host {\n    <<interface>>\n    +open(id) Pty\n    -panes List~Pane~\n  }\n  Host <|-- Local\n  Host --> \"many\" Pane : owns",
        &["Host", "Local", "Pane", "owns"],
    ),
    (
        Kind::Er,
        "erDiagram\n  ACCOUNT ||--o{ PANE : opens\n  ACCOUNT {\n    string id PK\n    string folder\n  }",
        &["ACCOUNT", "PANE", "opens", "folder"],
    ),
    (
        Kind::Mindmap,
        "mindmap\n  root((Chat))\n    Tables\n    Pictures\n      Charts\n      Trees",
        &["Chat", "Tables", "Charts"],
    ),
    (
        Kind::Timeline,
        "timeline\n  title Releases\n  2024 : First window\n  2025 : Rust host : Chat view",
        &["Releases", "2024", "Rust host"],
    ),
    (
        Kind::Gantt,
        "gantt\n  title Plan\n  dateFormat YYYY-MM-DD\n  section Build\n  Tables :done, a, 2026-01-01, 3d\n  Pictures :active, after a, 5d",
        &["Plan", "Build", "Pictures"],
    ),
];

#[test]
fn every_kind_becomes_a_picture_with_its_words() {
    for (kind, code, words) in GOOD {
        assert_eq!(kind_of("mermaid", code), Some(kind));
        let drawn = draw(&request(kind, code, Want::Pixels(1.5)), fonts())
            .unwrap_or_else(|e| panic!("{kind:?}: {e:?}"));
        for word in words {
            assert!(
                drawn.words.contains(word),
                "{kind:?}: {word} in {:?}",
                drawn.words
            );
        }
        let (w, h) = drawn.pixels;
        assert_eq!(drawn.bytes.len(), (w * h * 4) as usize, "{kind:?}");
        assert!((w as f32 - drawn.width * 1.5).abs() < 2., "{kind:?}");
        assert!(drawn.smallest > 8., "{kind:?}: {}", drawn.smallest);
        // It stands on the chat: its corner is empty, and something is drawn.
        assert_eq!(drawn.bytes[3], 0, "{kind:?}: a background of its own");
        assert!(drawn.bytes.chunks(4).any(|p| p[3] == 255), "{kind:?}");
    }
}

#[test]
fn a_saved_picture_has_its_canvas_and_can_be_read_again() {
    let png = draw(&request(Kind::Flowchart, FLOW, Want::Png(2.)), fonts()).unwrap();
    assert!(png.bytes.starts_with(b"\x89PNG"));
    let pixels = resvg::tiny_skia::Pixmap::decode_png(&png.bytes).unwrap();
    let corner = pixels.pixel(0, 0).unwrap();
    assert_eq!((corner.red(), corner.alpha()), (0x11, 255));
    let svg = draw(&request(Kind::Flowchart, FLOW, Want::Svg), fonts()).unwrap();
    let svg = String::from_utf8(svg.bytes).unwrap();
    assert!(svg.contains("#111111") && svg.contains("Signed in?"));
    check::safe(&svg).unwrap();
}

#[test]
fn wrong_and_huge_sources_are_refused_quickly() {
    let many = (0..5_000).fold(String::from("flowchart TD\n"), |s, i| {
        s + &format!("a{i}-->a{}\n", i + 1)
    });
    let dense = (0..60).fold(String::from("flowchart TD\n"), |s, i| {
        s + &format!(
            "a{i} --> a{} & a{} & a{}\n",
            (i * 7) % 60,
            (i * 13) % 60,
            (i * 29) % 60
        )
    });
    let deep = format!(
        "flowchart TD\nA[{}x{}]",
        "(".repeat(9_000),
        ")".repeat(9_000)
    );
    let long = format!("flowchart TD\nA[{}]", "x".repeat(200_000));
    let nested = (0..300).fold(String::from("flowchart TD\n"), |s, i| {
        s + &format!("subgraph s{i}\n")
    });
    for (what, code, fine) in [
        ("not a diagram", "flowchart TD\n A --> ".to_string(), false),
        (
            "words",
            "flowchart TD\n this is, not (a diagram".into(),
            false,
        ),
        ("5000 boxes", many, false),
        ("long name", long, false),
        ("deep", deep, false),
        ("dense", dense, true),
        ("nested", nested, true),
    ] {
        let start = Instant::now();
        let drawn = draw(&request(Kind::Flowchart, &code, Want::Pixels(1.)), fonts());
        assert!(fine || drawn.is_err(), "{what} was drawn");
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{what}: {:?}",
            start.elapsed()
        );
    }
}

/// Everything in Mermaid that opens, loads, styles or runs something is gone from the picture.
#[test]
fn nothing_in_a_picture_opens_loads_or_runs() {
    let evil = [
        "%%{init: {\"securityLevel\":\"loose\",\"themeCSS\":\"@import url(https://evil.example/a.css)\"}}%%\nflowchart TD\nA-->B",
        "flowchart TD\nA[<img src=https://evil.example/x.png onerror=alert(1)>]-->B",
        "flowchart TD\nA-->B\nclick A href \"https://evil.example\" _blank\nclick B call alert()",
        "flowchart TD\nA-->B\nstyle A fill:url(https://evil.example/f.svg)\nlinkStyle 0 stroke:red",
        "flowchart TD\nA@{ img: \"file:///etc/passwd\", label: \"x\" }\nA-->B",
        "flowchart TD\nA[\"<script>alert(1)</script>\"]-->B[\"<a href='javascript:alert(1)'>go</a>\"]",
        "---\nconfig:\n  themeCSS: \"* { background: url(https://evil.example) }\"\n---\nflowchart TD\nA-->B",
    ];
    let mut drawn = 0;
    for code in evil {
        // Refusing it is as good as drawing it without.
        let Ok(svg) = draw(&request(Kind::Flowchart, code, Want::Svg), fonts()) else {
            continue;
        };
        drawn += 1;
        let svg = String::from_utf8(svg.bytes).unwrap().to_lowercase();
        for bad in [
            "<script",
            "<image",
            "<a ",
            "<a>",
            "<foreignobject",
            "@import",
            "url(http",
            "href=\"http",
            "href=\"file",
            "onerror=",
        ] {
            assert!(!svg.contains(bad), "{bad} from {code}");
        }
    }
    assert!(
        drawn >= 4,
        "only {drawn} of {} were drawn at all",
        evil.len()
    );
}

/// `layout-elk` brings EPL-2.0 code, which an MIT app shouldn't ship.
#[test]
fn no_elk_in_the_lock() {
    let lock = include_str!("../../../Cargo.lock");
    let elk = lock
        .lines()
        .find(|l| l.starts_with("name = ") && l.contains("elk"));
    assert_eq!(elk, None);
}

#[test]
fn an_agent_is_told_of_every_kind_in_a_line_any_shell_takes() {
    for kind in [
        "flowchart",
        "sequenceDiagram",
        "stateDiagram-v2",
        "classDiagram",
        "erDiagram",
        "mindmap",
        "timeline",
        "gantt",
    ] {
        assert!(TOLD.contains(kind), "{kind}");
        assert!(kind_of("mermaid", kind).is_some(), "{kind}");
    }
    // What the Windows guard refuses in an argument.
    assert!(!TOLD.contains(['&', '|', '<', '>', '^', '%', '"', '\n']));
    assert!(TOLD.len() < 400, "{}", TOLD.len());
}
