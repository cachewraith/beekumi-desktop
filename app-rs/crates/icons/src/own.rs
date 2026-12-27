//! Icons a person adds from a file (#295): Beekumi's own copy under `<user data>/icons`, named by
//! the content, so config.json holds only an id (`own:<hash>`) and never a path. The files come
//! from outside: their size and pixels are checked before anything is decoded, and only PNGs
//! made here are kept (`svg.rs` draws an SVG once).

use std::fs;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageDecoder as _, ImageFormat, ImageReader, Limits, RgbaImage};
use sha2::{Digest as _, Sha256};

use crate::draw::{fitted, resized};
use crate::{svg, Art};

pub const ID_PREFIX: &str = "own:";
/// The hex letters of an id: 128 bits of the file's SHA-256.
const HASH_LEN: usize = 32;
/// The largest file taken, and the largest SVG.
pub const FILE_MAX: u64 = 5 * 1024 * 1024;
pub const SVG_MAX: u64 = 1024 * 1024;
/// The widest and highest a picture may be, and all the pictures inside an SVG together
/// this squared.
pub const SIDE_MAX: u32 = 4096;
/// A picture is kept no larger than this: more than an icon ever takes on screen.
pub(crate) const KEPT_SIDE: u32 = 512;

#[derive(Debug, PartialEq, Eq)]
pub enum ImportError {
    /// Not there, not a file, or not readable.
    Unreadable,
    /// The file has too many bytes.
    FileTooBig,
    /// The picture has too many pixels.
    PictureTooBig,
    /// Not an SVG, PNG, JPEG, WebP or ICO that draws something.
    NotAnIcon,
    /// An SVG that would take too much memory or time to draw.
    TooComplex,
    /// The copy could not be written.
    NotKept,
}

pub fn valid_id(id: &str) -> bool {
    id.strip_prefix(ID_PREFIX).is_some_and(|hash| {
        hash.len() == HASH_LEN && hash.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub fn dir(user_data: &Path) -> PathBuf {
    user_data.join("icons")
}

/// The copy's path without its ending; None for anything but a well-formed id.
fn stem(dir: &Path, id: &str) -> Option<PathBuf> {
    valid_id(id).then(|| dir.join(&id[ID_PREFIX.len()..]))
}

fn read_bounded(file: &Path) -> Result<Vec<u8>, ImportError> {
    let unreadable = |_| ImportError::Unreadable;
    if !fs::metadata(file).map_err(unreadable)?.is_file() {
        return Err(ImportError::Unreadable);
    }
    let mut bytes = vec![];
    fs::File::open(file)
        .map_err(unreadable)?
        .take(FILE_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.len() as u64 > FILE_MAX {
        return Err(ImportError::FileTooBig);
    }
    Ok(bytes)
}

/// The picture's width and height from its header, without decoding it.
pub(crate) fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// PNG, JPEG, WebP or ICO, turned upright.
fn decode(bytes: &[u8]) -> Result<RgbaImage, ImportError> {
    let (w, h) = dimensions(bytes).ok_or(ImportError::NotAnIcon)?;
    if w > SIDE_MAX || h > SIDE_MAX {
        return Err(ImportError::PictureTooBig);
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ImportError::NotAnIcon)?;
    // An ICO's header can say less than the PNG inside it: the decoder is held to it too.
    let mut limits = Limits::default();
    limits.max_image_width = Some(SIDE_MAX);
    limits.max_image_height = Some(SIDE_MAX);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| ImportError::NotAnIcon)?;
    let orientation = decoder.orientation().ok();
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|_| ImportError::NotAnIcon)?;
    if let Some(o) = orientation {
        picture.apply_orientation(o);
    }
    Ok(picture.to_rgba8())
}

/// Scaled down to [`KEPT_SIDE`], as a PNG.
fn kept_png(picture: RgbaImage) -> Option<Vec<u8>> {
    let longer = picture.width().max(picture.height());
    let picture = if longer > KEPT_SIDE {
        let (w, h) = fitted(picture.width(), picture.height(), KEPT_SIDE);
        resized(&picture, w, h)
    } else {
        picture
    };
    let mut out = Cursor::new(vec![]);
    picture.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// The PNG inside an ICO's largest picture, when that is one: the ico decoder takes only RGBA
/// PNGs, and RGB and palette ones are common.
fn ico_png(bytes: &[u8]) -> Option<&[u8]> {
    let word = |at: usize| {
        let b = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes(b.try_into().ok()?) as usize)
    };
    let count = u16::from_le_bytes(bytes.get(4..6)?.try_into().ok()?) as usize;
    let (_, best) = (0..count.min(256))
        .filter_map(|i| {
            let entry = 6 + i * 16;
            // A width or height of 0 means 256.
            let side = |at: usize| Some((*bytes.get(at)? as u64 + 255) % 256 + 1);
            let (from, len) = (word(entry + 12)?, word(entry + 8)?);
            let data = bytes.get(from..from.checked_add(len)?)?;
            let area = if data.starts_with(b"\x89PNG") {
                dimensions(data).map(|(w, h)| w as u64 * h as u64)?
            } else {
                side(entry)? * side(entry + 1)?
            };
            Some((area, data))
        })
        .max_by_key(|(area, _)| *area)?;
    best.starts_with(b"\x89PNG").then_some(best)
}

/// What is kept of the bytes, as PNGs: the picture and, for an SVG drawn in `currentColor`,
/// the same with that ink white.
fn checked(bytes: &[u8]) -> Result<(Vec<u8>, Option<Vec<u8>>), ImportError> {
    let (picture, inked) = match image::guess_format(bytes) {
        Ok(ImageFormat::Ico) => (decode(ico_png(bytes).unwrap_or(bytes))?, None),
        Ok(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP) => (decode(bytes)?, None),
        Ok(_) => return Err(ImportError::NotAnIcon),
        Err(_) => svg::render(bytes)?,
    };
    // One that shows nothing would be an empty place in the sidebar.
    if picture.pixels().all(|p| p.0[3] == 0) {
        return Err(ImportError::NotAnIcon);
    }
    let png = |p| kept_png(p).ok_or(ImportError::NotAnIcon);
    Ok((png(picture)?, inked.map(png).transpose()?))
}

/// Copies `file` into `dir` once it has been read as an icon; its id. The same file again is
/// the same id.
pub fn import(dir: &Path, file: &Path) -> Result<String, ImportError> {
    let bytes = read_bounded(file)?;
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .take(HASH_LEN / 2)
        .map(|b| format!("{b:02x}"))
        .collect();
    let (picture, inked) = checked(&bytes)?;
    let not_kept = |_| ImportError::NotKept;
    fs::create_dir_all(dir).map_err(not_kept)?;
    let write = |name: String, data: Vec<u8>| {
        let part = dir.join(format!("{name}.part"));
        fs::write(&part, data).map_err(not_kept)?;
        fs::rename(&part, dir.join(name)).map_err(not_kept)
    };
    // The picture last: with it the icon is there.
    if let Some(inked) = inked {
        write(format!("{hash}.ink.png"), inked)?;
    }
    write(format!("{hash}.png"), picture)?;
    Ok(format!("{ID_PREFIX}{hash}"))
}

/// The ids kept in `dir`, the newest last.
pub fn list(dir: &Path) -> Vec<String> {
    let mut found: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "png" {
                return None;
            }
            let id = format!("{ID_PREFIX}{}", path.file_stem()?.to_str()?);
            let at = entry.metadata().ok()?.modified().ok()?;
            valid_id(&id).then_some((at, id))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, id)| id).collect()
}

/// A kept PNG, read and held to the size it was written with.
fn read_kept(file: &Path) -> Option<RgbaImage> {
    let bytes = read_bounded(file).ok()?;
    let (w, h) = dimensions(&bytes)?;
    if w.max(h) > KEPT_SIDE {
        return None;
    }
    decode(&bytes).ok()
}

/// The icon kept under `id`, `ink` (red, green, blue) where it was drawn in `currentColor`;
/// None for a bad id, or a copy that is gone or damaged.
pub fn load(dir: &Path, id: &str, ink: [u8; 3]) -> Option<Art> {
    let stem = stem(dir, id)?;
    let mut picture = read_kept(&stem.with_extension("png"))?;
    if let Some(white) = read_kept(&stem.with_extension("ink.png")) {
        if white.dimensions() == picture.dimensions() {
            // Drawn with black and with white ink: any other lies between the two.
            for (p, w) in picture.pixels_mut().zip(white.pixels()) {
                for c in 0..3 {
                    let (black, white) = (p.0[c] as i32, w.0[c] as i32);
                    let mixed = black + (white - black) * ink[c] as i32 / 255;
                    p.0[c] = mixed.clamp(0, 255) as u8;
                }
            }
        }
    }
    Some(Art::raster(picture))
}

pub fn remove(dir: &Path, id: &str) {
    if let Some(stem) = stem(dir, id) {
        for ending in ["png", "ink.png"] {
            let _ = fs::remove_file(stem.with_extension(ending));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pose;

    const SQUARE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><rect width="4" height="4" fill="red"/></svg>"#;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(vec![]);
        RgbaImage::from_pixel(w, h, image::Rgba([0, 255, 0, 200]))
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn file(tmp: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = tmp.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn only_a_well_formed_id_is_an_id() {
        assert!(valid_id(&format!("own:{}", "0a".repeat(16))));
        for bad in [
            "",
            "own:",
            "mit:react",
            "own:../../../../etc/passwd000000000",
            &format!("own:{}", "0A".repeat(16)),
            &format!("own:{}", "a".repeat(31)),
            &format!("own:{}/", "a".repeat(31)),
            &format!("own:{}", "a".repeat(33)),
        ] {
            assert!(!valid_id(bad), "{bad}");
            assert!(load(Path::new("/nowhere"), bad, [0; 3]).is_none());
        }
    }

    #[test]
    fn a_copy_is_kept_and_outlives_the_original() {
        let tmp = tempfile::tempdir().unwrap();
        let kept = dir(tmp.path());
        assert!(list(&kept).is_empty());
        let svg = file(tmp.path(), "a.svg", SQUARE.as_bytes());
        let big = file(tmp.path(), "b.png", &png(1200, 600));
        let a = import(&kept, &svg).unwrap();
        let b = import(&kept, &big).unwrap();
        assert!(valid_id(&a) && a.len() <= 64 && a != b);
        assert_eq!(import(&kept, &svg).unwrap(), a);
        fs::remove_file(svg).unwrap();
        fs::remove_file(big).unwrap();
        assert_eq!(list(&kept).len(), 2);
        assert!(load(&kept, &a, [0; 3]).is_some());
        let copy = fs::read(stem(&kept, &b).unwrap().with_extension("png")).unwrap();
        assert_eq!(dimensions(&copy), Some((512, 256)));
        let drawn = load(&kept, &b, [0; 3])
            .unwrap()
            .draw(16, 16, Pose::STILL)
            .unwrap();
        assert_eq!(drawn.buffer().get_pixel(8, 0).0[3], 0);
        assert_eq!(drawn.buffer().get_pixel(8, 8).0, [0, 255, 0, 200]);
        remove(&kept, &a);
        assert!(load(&kept, &a, [0; 3]).is_none());
        assert_eq!(list(&kept), [b]);
    }

    #[test]
    fn jpeg_webp_and_ico_are_taken() {
        let tmp = tempfile::tempdir().unwrap();
        for format in [ImageFormat::Jpeg, ImageFormat::WebP, ImageFormat::Ico] {
            let picture = DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                32,
                32,
                image::Rgba([10, 20, 30, 255]),
            ));
            let picture = match format {
                ImageFormat::Jpeg => DynamicImage::ImageRgb8(picture.to_rgb8()),
                _ => picture,
            };
            let mut out = Cursor::new(vec![]);
            picture.write_to(&mut out, format).unwrap();
            let path = file(tmp.path(), "in", &out.into_inner());
            assert!(import(&dir(tmp.path()), &path).is_ok(), "{format:?}");
        }
    }

    #[test]
    fn bad_files_are_refused_and_nothing_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let kept = dir(tmp.path());
        let refused =
            |name: &str, bytes: &[u8]| import(&kept, &file(tmp.path(), name, bytes)).unwrap_err();
        assert_eq!(
            import(&kept, &tmp.path().join("no")),
            Err(ImportError::Unreadable)
        );
        assert_eq!(import(&kept, tmp.path()), Err(ImportError::Unreadable));
        assert_eq!(refused("t", b"hello"), ImportError::NotAnIcon);
        assert_eq!(refused("g", b"GIF89a\x01\0\x01\0"), ImportError::NotAnIcon);
        assert_eq!(refused("z", &[0x1f, 0x8b, 8, 0]), ImportError::NotAnIcon);
        assert_eq!(refused("cut", &png(8, 8)[..20]), ImportError::NotAnIcon);
        assert_eq!(
            refused("wide", &png(SIDE_MAX + 1, 1)),
            ImportError::PictureTooBig
        );
        assert_eq!(
            refused("fat", &vec![b' '; FILE_MAX as usize + 1]),
            ImportError::FileTooBig
        );
        assert_eq!(
            refused("fat.svg", &vec![b' '; SVG_MAX as usize + 1]),
            ImportError::FileTooBig
        );
        let empty = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"/>"#;
        assert_eq!(refused("empty", empty.as_bytes()), ImportError::NotAnIcon);
        let tile = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><pattern id="p" width="100000" height="100000" patternUnits="userSpaceOnUse"><rect width="4" height="4"/></pattern><rect width="4" height="4" fill="url(#p)"/></svg>"#;
        assert_eq!(refused("tile", tile.as_bytes()), ImportError::TooComplex);
        assert!(list(&kept).is_empty());
    }

    #[test]
    fn an_svg_reads_no_other_file() {
        let tmp = tempfile::tempdir().unwrap();
        let secret = file(tmp.path(), "secret.png", &png(4, 4));
        for href in [
            secret.to_str().unwrap().to_string(),
            "secret.png".to_string(),
            format!("file://{}", secret.display()),
            "http://127.0.0.1:9/x.png".to_string(),
        ] {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><image href="{href}" width="4" height="4"/></svg>"#
            );
            // All it had was the link, so nothing shows.
            assert!(checked(svg.as_bytes()).is_err(), "{href}");
        }
    }

    fn svg(body: &str) -> Vec<u8> {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">{body}</svg>"#)
            .into_bytes()
    }

    /// Refused, and without the minutes or gigabytes it asks for.
    fn too_complex(name: &str, file: &[u8]) {
        let from = std::time::Instant::now();
        assert_eq!(
            checked(file).unwrap_err(),
            ImportError::TooComplex,
            "{name}"
        );
        let took = from.elapsed();
        assert!(took.as_secs() < 5, "{name}: {took:?}");
    }

    #[test]
    fn patterns_clips_and_uses_that_multiply_are_refused() {
        // 18 patterns, each tiled with two of the next.
        let pattern = |i: u32, fill: String| {
            format!(
                r#"<pattern id="p{i}" width="64" height="64" patternUnits="userSpaceOnUse"><rect width="64" height="64" fill="{fill}"/><rect width="64" height="64" fill="{fill}"/></pattern>"#
            )
        };
        let mut body: String = (0..18)
            .map(|i| pattern(i, format!("url(#p{})", i + 1)))
            .collect();
        body += &pattern(18, "red".into());
        body += r#"<rect width="64" height="64" fill="url(#p0)"/>"#;
        too_complex("patterns", &svg(&body));
        // Naming the next once multiplies nothing, but is still too deep to draw.
        let mut chain: String = (0..18)
            .map(|i| {
                format!(
                    r#"<pattern id="p{i}" width="64" height="64" patternUnits="userSpaceOnUse"><rect width="64" height="64" fill="url(#p{})"/></pattern>"#,
                    i + 1
                )
            })
            .collect();
        chain += &pattern(18, "red".into());
        chain += r#"<rect width="64" height="64" fill="url(#p0)"/>"#;
        too_complex("deep patterns", &svg(&chain));
        let mut uses: String = (0..20)
            .map(|i| {
                format!(
                    r##"<g id="u{i}"><use href="#u{n}"/><use href="#u{n}"/></g>"##,
                    n = i + 1
                )
            })
            .collect();
        uses += r#"<rect id="u20" width="1" height="1"/>"#;
        too_complex("use", &svg(&uses));
        too_complex("itself", &svg(r##"<g id="a"><use href="#a"/></g>"##));
        let nest = "<g>".repeat(5000) + &"</g>".repeat(5000);
        too_complex("nesting", &svg(&nest));
        let dashes = r#"<path d="M0 0H64" stroke="red" stroke-dasharray="0.0001"/>"#;
        too_complex("dashes", &svg(dashes));
        let outline = format!(
            r#"<path d="M0 0{}" fill="red"/>"#,
            "L63 64L1 0".repeat(40_000)
        );
        too_complex("outline", &svg(&outline));
        let layer = r#"<rect width="64" height="64" opacity="0.5"/>"#.repeat(2000);
        too_complex("layers", &svg(&layer));
    }

    #[test]
    fn filters_are_refused() {
        let body = r##"<pattern id="p" width="100000" height="100000" patternUnits="userSpaceOnUse"><rect width="4" height="4"/></pattern><rect id="r" width="64" height="64" fill="url(#p)"/><filter id="f"><feImage href="#r"/></filter><rect width="64" height="64" filter="url(#f)"/>"##;
        too_complex("feImage", &svg(body));
        let function = r#"<rect width="64" height="64" style="filter:blur(4px)"/>"#;
        too_complex("blur()", &svg(function));
    }

    #[test]
    fn entities_that_grow_are_refused_and_small_ones_work() {
        let file = |dtd: &str, body: &str| {
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE svg [{dtd}]><svg xmlns="&ns;" viewBox="0 0 4 4">{body}</svg>"#
            )
            .into_bytes()
        };
        let ns = r#"<!ENTITY ns "http://www.w3.org/2000/svg">"#;
        let small = file(ns, r#"<rect width="4" height="4"/>"#);
        assert!(checked(&small).is_ok());
        let big = format!(r#"{ns}<!ENTITY a "{}">"#, "x".repeat(50_000));
        too_complex("repeated", &file(&big, &"<desc>&a;</desc>".repeat(4000)));
        let mut laughs = format!(r#"{ns}<!ENTITY l0 "ha">"#);
        for i in 1..10 {
            let ten = format!("&l{};", i - 1).repeat(10);
            laughs += &format!(r#"<!ENTITY l{i} "{ten}">"#);
        }
        too_complex("laughs", &file(&laughs, "<desc>&l9;</desc>"));
        let spelled = format!(r#"{ns}<!ENTITY a "&#38;ns;">"#);
        too_complex("spelled", &file(&spelled, "<desc>&a;</desc>"));
    }

    #[test]
    fn current_color_follows_the_ink() {
        let tmp = tempfile::tempdir().unwrap();
        let kept = dir(tmp.path());
        let half = svg(
            r#"<rect width="32" height="64" fill="currentColor"/><rect x="32" width="32" height="64" fill="red"/>"#,
        );
        let id = import(&kept, &file(tmp.path(), "ink.svg", &half)).unwrap();
        assert_eq!(list(&kept), std::slice::from_ref(&id));
        for ink in [[0, 0, 0], [255, 255, 255], [10, 200, 90]] {
            let out = load(&kept, &id, ink)
                .unwrap()
                .draw(8, 8, Pose::STILL)
                .unwrap();
            // Blue, green, red.
            let left = out.buffer().get_pixel(1, 4).0;
            assert_eq!(left, [ink[2], ink[1], ink[0], 255]);
            assert_eq!(out.buffer().get_pixel(6, 4).0, [0, 0, 255, 255]);
        }
        remove(&kept, &id);
        assert!(fs::read_dir(kept).unwrap().next().is_none());
    }

    #[test]
    fn an_ico_holding_an_rgb_png_is_taken() {
        let mut inner = Cursor::new(vec![]);
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(32, 32, image::Rgb([9, 8, 7])))
            .write_to(&mut inner, ImageFormat::Png)
            .unwrap();
        let inner = inner.into_inner();
        // Header, then one entry: 32×32, 24 bits, its bytes right after.
        let mut ico = vec![0, 0, 1, 0, 1, 0, 32, 32, 0, 0, 1, 0, 24, 0];
        ico.extend((inner.len() as u32).to_le_bytes());
        ico.extend(22u32.to_le_bytes());
        ico.extend(&inner);
        let (png, _) = checked(&ico).unwrap();
        assert_eq!(dimensions(&png), Some((32, 32)));
        // An entry that points past the end.
        ico.truncate(40);
        assert!(checked(&ico).is_err());
    }
}
