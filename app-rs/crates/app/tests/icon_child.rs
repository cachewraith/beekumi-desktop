//! An icon file through the real child process (#295): the built app, as the window runs it.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use beekumi_icons::ImportError;

fn add(tmp: &Path, bytes: &[u8]) -> Result<String, ImportError> {
    let file = tmp.join("in");
    fs::write(&file, bytes).unwrap();
    let app = Path::new(env!("CARGO_BIN_EXE_beekumi"));
    beekumi_icons::import(&beekumi_icons::dir(tmp), &file, app)
}

fn svg(body: &str) -> Vec<u8> {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">{body}</svg>"#)
        .into_bytes()
}

#[test]
fn a_good_svg_and_png_are_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let inked = svg(r#"<rect width="64" height="64" fill="currentColor"/>"#);
    let a = add(tmp.path(), &inked).unwrap();
    let dir = beekumi_icons::dir(tmp.path());
    let png = fs::read(dir.join(format!("{}.png", &a[4..]))).unwrap();
    // The PNG the child made is an icon file of its own.
    let b = add(tmp.path(), &png).unwrap();
    assert_eq!(beekumi_icons::list(&dir).len(), 2);
    assert!(beekumi_icons::load(&dir, &b, [0; 3]).is_some());
}

/// Each of these once froze the window, or used gigabytes, or crashed it.
#[test]
fn hostile_files_are_refused_in_time() {
    let tmp = tempfile::tempdir().unwrap();
    let twice = format!(
        r#"<!DOCTYPE svg [<!ENTITY a "{}"><!ENTITY a "{}">]>"#,
        "y".repeat(100_000),
        "y".repeat(10)
    );
    let twice = [twice.into_bytes(), svg(&"<desc>&a;</desc>".repeat(10_000))].concat();
    let chain: String = (0..300)
        .rev()
        .map(|i| {
            format!(
                r#"<pattern id="p{i}" width="64" height="64" patternUnits="userSpaceOnUse"><rect width="64" height="64" fill="url(#p{})"/></pattern>"#,
                i + 1
            )
        })
        .collect();
    let stops = r#"<stop offset="0" stop-color="red"/>"#.repeat(12_000);
    let rects = r#"<rect width="64" height="64" fill="url(#g)"/>"#.repeat(20);
    let gradient = format!(r#"<linearGradient id="g">{stops}</linearGradient>{rects}"#);
    let css = format!("<style>rect{{{}}}</style>", "fill:red;".repeat(7000));
    let many = "<path/>".repeat(40_000);
    let spans = r#"<tspan font-family="a">x</tspan>"#.repeat(12_000);
    for (name, file) in [
        ("entities", twice),
        ("chain", svg(&chain)),
        ("stops", svg(&gradient)),
        ("style sheet", svg(&(css + &many))),
        ("text", svg(&format!(r#"<text y="9">{spans}</text>"#))),
    ] {
        let from = Instant::now();
        let got = add(tmp.path(), &file);
        let took = from.elapsed();
        assert!(got.is_err(), "{name}");
        assert!(took < Duration::from_secs(8), "{name}: {took:?}");
    }
    assert!(beekumi_icons::list(&beekumi_icons::dir(tmp.path())).is_empty());
}
