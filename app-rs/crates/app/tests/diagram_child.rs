//! Diagrams through the real child process (#309): the built app, as the window runs it.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use beekumi_diagrams::{Drawn, Kind, Look, Painter, Refusal, Request, Rgb, Want};

fn painter() -> Painter {
    Painter::new(Path::new(env!("CARGO_BIN_EXE_beekumi")).to_path_buf())
}

fn draw(painter: &Painter, code: &str) -> Result<Drawn, Refusal> {
    let request = Request {
        kind: Kind::Flowchart,
        code: code.into(),
        look: Look {
            ink: Rgb(0xffffff),
            series: vec![Rgb(0xffffff); 6],
            text: 130,
            radius: 6,
            ..Default::default()
        },
        room: 0,
        want: Want::Pixels(2.),
    };
    let (send, got) = mpsc::channel();
    painter.draw(request, move |drawn| send.send(drawn).unwrap());
    got.recv_timeout(Duration::from_secs(30)).unwrap()
}

/// The files' icons are the app's own: of a known file, a known folder and one with no icon.
#[test]
fn a_folder_tree_has_the_files_icons() {
    let tree = "app/\n├── src/\n│   ├── main.rs\n│   └── what.unheardof\n└── Cargo.toml";
    let bare = "app/\n├── xsrc\n│   ├── main.zzz\n│   └── what.unheardof\n└── Cargo.zzzz";
    let painter = painter();
    let colours = |code: &str| {
        let request = Request {
            kind: Kind::Tree,
            code: code.into(),
            look: Look {
                ink: Rgb(0x111111),
                muted: Rgb(0x111111),
                text: 130,
                ..Default::default()
            },
            room: 0,
            want: Want::Pixels(2.),
        };
        let (send, got) = mpsc::channel();
        painter.draw(request, move |drawn| send.send(drawn).unwrap());
        let drawn = got.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
        assert!(drawn.words.contains("what.unheardof"));
        let strong = drawn.bytes.chunks(4).filter(|p| p[3] == 255);
        strong
            .map(|p| [p[0], p[1], p[2]])
            .collect::<std::collections::HashSet<_>>()
            .len()
    };
    assert!(colours(tree) > colours(bare));
}

#[test]
fn a_diagram_is_drawn_and_a_wrong_or_hostile_one_harms_nothing() {
    let painter = painter();
    let good = "flowchart LR\n  A[Request] --> B{Signed in?}\n  B -->|yes| C[Open]";
    let first = draw(&painter, good).unwrap();
    assert!(first.words.contains("Signed in?"), "{}", first.words);
    assert_eq!(
        first.bytes.len(),
        (first.pixels.0 * first.pixels.1 * 4) as usize
    );

    let chain = (0..590).fold(String::from("flowchart TD\n"), |s, i| {
        s + &format!("a{i}-->a{}\n", i + 1)
    });
    let dense = (0..590).fold(String::from("flowchart TD\n"), |s, i| {
        s + &format!("n{} --> n{} & n{}\n", i % 90, i * 7 % 90, i * 31 % 90)
    });
    let nested = (0..590).fold(String::from("flowchart TD\n"), |s, i| {
        s + &format!("subgraph s{i}\n")
    });
    let deep = format!("flowchart TD\nA[\"{}\"]", "((((".repeat(400));
    for (what, code) in [
        ("wrong", "flowchart TD\n A --> "),
        ("chain", &chain),
        ("dense", &dense),
        ("nested", &nested),
        ("deep", &deep),
    ] {
        // Drawn or refused: in time, and the next one is drawn either way.
        let from = Instant::now();
        let got = draw(&painter, code);
        assert!(
            from.elapsed() < Duration::from_secs(6),
            "{what}: {:?}",
            from.elapsed()
        );
        assert!(what != "wrong" || got == Err(Refusal::Wrong), "{what}");
        assert_eq!(draw(&painter, good).as_ref(), Ok(&first), "after {what}");
    }
}
