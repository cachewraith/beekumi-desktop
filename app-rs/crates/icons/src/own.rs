//! Icons a person adds from a file (#295): Beekumi's own copy under `<user data>/icons`, named by
//! the content, so config.json holds only an id (`own:<hash>`) and never a path. The files come
//! from outside: their size and pixels are checked before anything is decoded, and an SVG loads
//! nothing from the disk or the network.

use std::fs;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use image::imageops::{resize, FilterType};
use image::{DynamicImage, ImageDecoder as _, ImageFormat, ImageReader, Limits, RgbaImage};
use resvg::usvg;
use sha2::{Digest as _, Sha256};

use crate::draw::{fitted, premultiplied};
use crate::Art;

pub const ID_PREFIX: &str = "own:";
/// The hex letters of an id: 128 bits of the file's SHA-256.
const HASH_LEN: usize = 32;
/// The largest file taken, and the largest SVG (which is read whole at every start).
pub const FILE_MAX: u64 = 5 * 1024 * 1024;
pub const SVG_MAX: u64 = 1024 * 1024;
/// The widest and highest a picture may be, and all the pictures inside an SVG together
/// this squared.
pub const SIDE_MAX: u32 = 4096;
/// A picture is kept no larger than this: more than an icon ever takes on screen.
const KEPT_SIDE: u32 = 512;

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
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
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
        let small = resize(&premultiplied(&picture), w, h, FilterType::CatmullRom);
        RgbaImage::from_fn(w, h, |x, y| {
            let [r, g, b, a] = small.get_pixel(x, y).0;
            let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
            let straight = |v: f32| byte(if a > 0. { v / a } else { 0. });
            image::Rgba([straight(r), straight(g), straight(b), byte(a)])
        })
    } else {
        picture
    };
    let mut out = Cursor::new(vec![]);
    picture.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// The computer's fonts, for the rare icon with letters in it; read once.
fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

/// An SVG from outside. It reads no file and no address; a picture inside it must be a PNG,
/// JPEG or WebP whose pixels, with those before it, stay under the limit.
fn outside_svg(bytes: &[u8]) -> Result<usvg::Tree, ImportError> {
    if bytes.len() as u64 > SVG_MAX {
        return Err(ImportError::FileTooBig);
    }
    // usvg would unpack a gzipped one, to any size.
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return Err(ImportError::NotAnIcon);
    }
    let pixels = Arc::new(AtomicU64::new(0));
    let too_big = Arc::new(AtomicU64::new(0));
    let mut opt = usvg::Options::default();
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let (seen, refused) = (pixels, too_big.clone());
    opt.image_href_resolver.resolve_data = Box::new(move |_, data, _| {
        let kind = image::guess_format(&data).ok()?;
        let (w, h) = dimensions(&data)?;
        let area = w as u64 * h as u64;
        let before = seen.fetch_add(area, Ordering::Relaxed);
        if before.saturating_add(area) > (SIDE_MAX as u64).pow(2) {
            refused.store(1, Ordering::Relaxed);
            return None;
        }
        match kind {
            ImageFormat::Png => Some(usvg::ImageKind::PNG(data)),
            ImageFormat::Jpeg => Some(usvg::ImageKind::JPEG(data)),
            ImageFormat::WebP => Some(usvg::ImageKind::WEBP(data)),
            _ => None,
        }
    });
    if bytes.windows(5).any(|w| w == b"<text") {
        opt.fontdb = fonts();
    }
    let tree = usvg::Tree::from_data(bytes, &opt).map_err(|_| ImportError::NotAnIcon)?;
    let size = tree.size();
    let k = 1024. / size.width().max(size.height());
    if too_big.load(Ordering::Relaxed) != 0 || !patterns_fit(tree.root(), k, 0) {
        return Err(ImportError::PictureTooBig);
    }
    Ok(tree)
}

/// resvg draws a pattern's tile at the size it has on screen, however large that is: each one
/// under `group`, drawn at `scale`, must stay under [`SIDE_MAX`].
fn patterns_fit(group: &usvg::Group, scale: f32, depth: u8) -> bool {
    if depth > 32 {
        return false;
    }
    let inside = |g: &usvg::Group| patterns_fit(g, scale, depth + 1);
    if group.clip_path().is_some_and(|c| !inside(c.root()))
        || group.mask().is_some_and(|m| !inside(m.root()))
    {
        return false;
    }
    group.children().iter().all(|node| match node {
        usvg::Node::Group(g) => inside(g),
        usvg::Node::Path(path) => {
            let paints = [
                path.fill().map(|f| f.paint()),
                path.stroke().map(|s| s.paint()),
            ];
            paints.into_iter().flatten().all(|paint| {
                let usvg::Paint::Pattern(pattern) = paint else {
                    return true;
                };
                let (x, y) = path
                    .abs_transform()
                    .pre_concat(pattern.transform())
                    .get_scale();
                let (x, y) = (x * scale, y * scale);
                let fits = |v: f32| v <= SIDE_MAX as f32;
                fits(pattern.rect().width() * x)
                    && fits(pattern.rect().height() * y)
                    && patterns_fit(pattern.root(), x.max(y), depth + 1)
            })
        }
        usvg::Node::Text(text) => patterns_fit(text.flattened(), scale, depth + 1),
        usvg::Node::Image(_) => true,
    })
}

/// The bytes as an icon, and what to keep of them with its ending.
fn checked(bytes: Vec<u8>) -> Result<(Art, Vec<u8>, &'static str), ImportError> {
    let (art, keep, ending) = match image::guess_format(&bytes) {
        Ok(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Ico) => {
            let picture = decode(&bytes)?;
            let png = kept_png(picture.clone()).ok_or(ImportError::NotAnIcon)?;
            (Art::raster(picture), png, "png")
        }
        Ok(_) => return Err(ImportError::NotAnIcon),
        Err(_) => (Art::tree(outside_svg(&bytes)?), bytes, "svg"),
    };
    // One that shows nothing would be an empty place in the sidebar.
    let shown = art.draw(32, 32, crate::Pose::STILL);
    if !shown.is_some_and(|f| f.buffer().pixels().any(|p| p.0[3] > 0)) {
        return Err(ImportError::NotAnIcon);
    }
    Ok((art, keep, ending))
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
    let (_, keep, ending) = checked(bytes)?;
    let not_kept = |_| ImportError::NotKept;
    fs::create_dir_all(dir).map_err(not_kept)?;
    let target = dir.join(format!("{hash}.{ending}"));
    let part = dir.join(format!("{hash}.part"));
    fs::write(&part, keep).map_err(not_kept)?;
    fs::rename(&part, &target).map_err(not_kept)?;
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
            if !matches!(path.extension()?.to_str()?, "png" | "svg") {
                return None;
            }
            let id = format!("{ID_PREFIX}{}", path.file_stem()?.to_str()?);
            let at = entry.metadata().ok()?.modified().ok()?;
            valid_id(&id).then_some((at, id))
        })
        .collect();
    found.sort();
    found.dedup_by(|a, b| a.1 == b.1);
    found.into_iter().map(|(_, id)| id).collect()
}

/// The icon kept under `id`; None for a bad id, or a copy that is gone or damaged.
pub fn load(dir: &Path, id: &str) -> Option<Art> {
    let stem = stem(dir, id)?;
    ["svg", "png"].iter().find_map(|ending| {
        let bytes = read_bounded(&stem.with_extension(ending)).ok()?;
        checked(bytes).ok().map(|(art, ..)| art)
    })
}

pub fn remove(dir: &Path, id: &str) {
    if let Some(stem) = stem(dir, id) {
        for ending in ["svg", "png"] {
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
            assert!(load(Path::new("/nowhere"), bad).is_none());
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
        assert!(load(&kept, &a).is_some());
        let copy = fs::read(stem(&kept, &b).unwrap().with_extension("png")).unwrap();
        assert_eq!(dimensions(&copy), Some((512, 256)));
        let drawn = load(&kept, &b).unwrap().draw(16, 16, Pose::STILL).unwrap();
        assert_eq!(drawn.buffer().get_pixel(8, 0).0[3], 0);
        assert_eq!(drawn.buffer().get_pixel(8, 8).0, [0, 255, 0, 200]);
        remove(&kept, &a);
        assert!(load(&kept, &a).is_none());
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
        assert_eq!(refused("tile", tile.as_bytes()), ImportError::PictureTooBig);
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
            assert!(checked(svg.into_bytes()).is_err(), "{href}");
        }
    }
}
