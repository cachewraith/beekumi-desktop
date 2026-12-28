//! The pictures drawn from answers (#309): asked of the process that draws them
//! (`beekumi_diagrams`), kept, and drawn anew for another theme, zoom or size. The one before
//! stays until the new one is there, so nothing blinks. Only pictures on screen are asked for,
//! and only so many pixels are kept; a picture's size is kept longer, so a chat scrolled back
//! doesn't jump.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use beekumi_diagrams::{Drawn, Kind, Look, Painter, Refusal, Request, Rgb, Spot, Want, ROOM};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

/// Pixels kept, in bytes: some twelve pictures of a wide chat on a sharp screen.
const PIXELS_MAX: usize = 48 << 20;
/// Pictures whose size is known; without pixels each is a few bytes and its source.
const KNOWN_MAX: usize = 1_000;
/// What was painted this lately is on screen, and stays however big it is.
const ON_SCREEN: Duration = Duration::from_secs(2);
/// How long after a try that failed, though not for its source, the next one is. After the last
/// it isn't asked for any more, until it is to look otherwise.
const AGAIN: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(8)];
/// The smallest a text in a picture is shown, in CSS px.
const TEXT_MIN: f32 = 11.;

/// Told apart in order by people who see colours differently too (checked for both, #309).
const SERIES_DARK: [u32; 6] = [0x338ced, 0xe76624, 0x00a888, 0xd28e05, 0xe24d8b, 0x0aac23];
const SERIES_LIGHT: [u32; 6] = [0x257de0, 0xf47230, 0x00b894, 0xf2a600, 0xee7fac, 0x008a17];

/// One picture: its source, and the room it was laid out for (only for what fits itself).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub kind: Kind,
    pub code: Arc<str>,
    pub room: u32,
    /// The one opened large: it has pixels of its own, for it is on screen with the chat's.
    pub large: bool,
}

/// The room a picture is laid out for, of the `width` CSS px there are: in steps, so that a
/// pane being resized doesn't ask for a new one with every pixel. 0 for what has a size of its own.
pub fn room_of(kind: Kind, width: f32) -> u32 {
    if kind.fits() {
        (width.clamp(ROOM.0, ROOM.1) / 20.).floor() as u32 * 20
    } else {
        0
    }
}

/// The room meant by a layout that asks how high the picture is in `width`. It asks once for the
/// column, and then again with the width it was told (`last`: that room, and the answer): that is
/// the same room, not a narrower one with a picture of another height.
pub fn room_asked(last: Option<(f32, f32)>, width: f32) -> f32 {
    last.filter(|(_, own)| (own - width).abs() < 0.5)
        .map_or(width, |(room, _)| room)
}

/// What its pixels depend on besides: the look, and the pixels for a CSS px (f32 bits).
#[derive(Clone, PartialEq)]
struct Sheet {
    look: Arc<Look>,
    scale: u32,
}

/// A picture as drawn, without its pixels.
#[derive(Clone)]
pub struct Shape {
    pub width: f32,
    pub height: f32,
    pub smallest: f32,
    pub words: SharedString,
    pub spots: Arc<[Spot]>,
}

#[derive(Default)]
struct Picture {
    shape: Option<Shape>,
    pixels: Option<(Sheet, Arc<RenderImage>)>,
    bytes: usize,
    /// Asked for, and not here yet.
    asked: bool,
    failed: Option<Failed>,
    painted: Option<Instant>,
}

/// Tries that brought no pixels, one after another.
#[derive(Clone)]
struct Failed {
    sheet: Sheet,
    tries: usize,
    at: Instant,
}

impl Failed {
    /// When the next try is due, after the last one; None: never.
    fn again(&self) -> Option<Duration> {
        AGAIN.get(self.tries - 1).copied()
    }

    /// Whether to ask for this sheet now.
    fn may_ask(&self, sheet: &Sheet, now: Instant) -> bool {
        self.sheet != *sheet || self.again().is_some_and(|after| now - self.at >= after)
    }
}

impl Picture {
    /// A try failed; gives when the next one is due, None when there is none.
    fn fail(&mut self, sheet: Sheet, why: Refusal, now: Instant) -> Option<Duration> {
        let before = self.failed.take().filter(|f| f.sheet == sheet);
        let tries = if why.lasts() {
            AGAIN.len() + 1
        } else {
            before.map_or(0, |f| f.tries) + 1
        };
        self.asked = false;
        let failed = Failed {
            sheet,
            tries,
            at: now,
        };
        let again = failed.again();
        self.failed = Some(failed);
        again
    }
}

/// Every picture of the app. The painter is only there in the app itself, not in tests.
#[derive(Default)]
pub struct Pictures {
    painter: Option<Painter>,
    known: HashMap<Key, Picture>,
    seen: HashMap<(Kind, Arc<str>), Seen>,
}

/// A source that was drawn: when it first showed (it fades in then, not each time it is drawn
/// anew), and the room of the last one, which stands in until there is one for another room.
struct Seen {
    since: Instant,
    room: u32,
}

impl Global for Pictures {}

/// Draws one picture for a file or a document, apart from those on screen.
pub fn draw_once(
    painter: &Painter,
    (kind, code, room): (Kind, String, u32),
    look: &Look,
    want: Want,
) -> impl Future<Output = Result<Drawn, Refusal>> + use<> {
    let request = Request {
        kind,
        code,
        look: look.clone(),
        room,
        want,
    };
    let (send, drawn) = futures::channel::oneshot::channel();
    painter.draw(request, move |drawn| {
        let _ = send.send(drawn);
    });
    async move { drawn.await.unwrap_or(Err(Refusal::Stopped)) }
}

pub fn painter(cx: &App) -> Option<Painter> {
    cx.try_global::<Pictures>()?.painter.clone()
}

/// How a picture looks on paper: dark on white, whatever theme the chat is in.
pub fn paper() -> Look {
    Look {
        dark: false,
        canvas: Rgb(0xffffff),
        surface: Rgb(0xf4f4f5),
        group: Rgb(0xfafafa),
        strong: Rgb(0xe9e9ec),
        border: Rgb(0xd0d0d5),
        line: Rgb(0x8a8a92),
        ink: Rgb(0x1a1a1c),
        muted: Rgb(0x5c5c63),
        accent: Rgb(SERIES_LIGHT[0]),
        series: SERIES_LIGHT.map(Rgb).to_vec(),
        text: 130,
        radius: 6,
    }
}

/// Called once at start.
pub fn start(cx: &mut App) {
    let painter = std::env::current_exe().ok().map(Painter::new);
    cx.set_global(Pictures {
        painter,
        ..Default::default()
    });
}

/// Whether pictures can be drawn at all.
pub fn ready(cx: &App) -> bool {
    cx.try_global::<Pictures>()
        .is_some_and(|p| p.painter.is_some())
}

/// How a picture of this natural size is shown in `room`, as a factor: made smaller to fit and
/// for its text not to be bigger than the chat's (`text`), but never so small that it can't be
/// read (then it is wider than the room, and scrolls).
pub fn shown_scale(shape: &Shape, room: f32, text: f32) -> f32 {
    let fits = (room / shape.width).clamp(0.01, 1.);
    if shape.smallest > 0. {
        fits.min(text / shape.smallest)
            .max(TEXT_MIN / shape.smallest)
            .min(3.)
    } else {
        fits
    }
}

/// How it is shown in a place `wide` wide that was measured for `room`: the place can be stretched
/// to the whole column, and a picture that grew with it would lose its foot.
pub fn scale_in(shape: &Shape, wide: f32, room: f32, text: f32) -> f32 {
    shown_scale(shape, room, text).min(wide / shape.width)
}

/// The theme as a picture's look.
pub fn look(text: f32, cx: &App) -> Look {
    let theme = cx.theme();
    let bg = theme.background;
    let on = |c: Hsla| rgb_of(bg.blend(c));
    let ink = |part: f32| on(theme.foreground.opacity(part));
    let dark = Rgba::from(bg);
    let dark = 0.299 * dark.r + 0.587 * dark.g + 0.114 * dark.b < 0.5;
    Look {
        dark,
        canvas: rgb_of(bg),
        surface: ink(crate::tokens::FILL),
        group: ink(crate::tokens::FILL / 2.),
        strong: ink(crate::tokens::FILL2),
        border: on(theme.input),
        line: ink(0.45),
        ink: on(theme.foreground),
        muted: on(theme.muted_foreground),
        accent: on(crate::theme::accent(cx)),
        series: if dark { SERIES_DARK } else { SERIES_LIGHT }
            .map(Rgb)
            .to_vec(),
        text: (text * 10.).round() as u32,
        radius: (crate::tokens::r2().0 * 16.).round() as u32,
    }
}

fn rgb_of(c: Hsla) -> Rgb {
    let c = Rgba::from(c);
    let b = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    Rgb(b(c.r) << 16 | b(c.g) << 8 | b(c.b))
}

/// When a source first showed as a picture; None when it hasn't.
pub fn since(kind: Kind, code: &Arc<str>, cx: &App) -> Option<Instant> {
    let pictures = cx.try_global::<Pictures>()?;
    Some(pictures.seen.get(&(kind, code.clone()))?.since)
}

/// What is known of the picture for this room, or of the last one for another.
pub fn shape(key: &Key, cx: &App) -> Option<Shape> {
    let pictures = cx.try_global::<Pictures>()?;
    let of = |key: &Key| pictures.known.get(key)?.shape.clone();
    of(key).or_else(|| {
        let room = pictures.seen.get(&(key.kind, key.code.clone()))?.room;
        of(&Key {
            room,
            large: false,
            ..key.clone()
        })
    })
}

/// Forgets that a picture couldn't be drawn, so that it is tried again.
pub fn retry(key: &Key, cx: &mut App) {
    if cx.has_global::<Pictures>() {
        if let Some(picture) = cx.global_mut::<Pictures>().known.get_mut(key) {
            picture.failed = None;
        }
    }
}

/// Its pixels to paint now, asking for better ones when these are for another look or scale.
/// `refused` is told why, once there is no picture of a source and won't be one.
pub fn pixels(
    key: &Key,
    look: &Arc<Look>,
    scale: f32,
    refused: fn(&Key, Refusal),
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let sheet = Sheet {
        look: look.clone(),
        scale: scale.to_bits(),
    };
    let pictures = cx.try_global::<Pictures>()?;
    let painter = pictures.painter.clone()?;
    let pictures = cx.global_mut::<Pictures>();
    let seen = pictures.seen.get(&(key.kind, key.code.clone()));
    let before = seen
        .map(|s| Key {
            room: s.room,
            large: false,
            ..key.clone()
        })
        .filter(|k| k != key);
    let before = before.and_then(|k| pictures.known.get(&k)?.pixels.clone());
    let picture = pictures.known.entry(key.clone()).or_default();
    picture.painted = Some(Instant::now());
    let have = picture.pixels.as_ref();
    let image = have.or(before.as_ref()).map(|(_, image)| image.clone());
    let failed = picture.failed.as_ref();
    if picture.asked
        || have.is_some_and(|(s, _)| *s == sheet)
        || failed.is_some_and(|f| !f.may_ask(&sheet, Instant::now()))
    {
        return image;
    }
    picture.asked = true;
    let source = (key.kind, key.code.to_string(), key.room);
    let drawn = draw_once(&painter, source, look, Want::Pixels(scale));
    let key = key.clone();
    cx.spawn(async move |cx| {
        let drawn = drawn.await;
        cx.update(|cx| came(key, sheet, drawn, refused, cx));
    })
    .detach();
    image
}

/// A picture is there, or isn't going to be.
fn came(
    key: Key,
    sheet: Sheet,
    drawn: Result<Drawn, Refusal>,
    refused: fn(&Key, Refusal),
    cx: &mut App,
) {
    let now = Instant::now();
    let mut gone = vec![];
    let mut again = None;
    let Pictures { known, seen, .. } = cx.global_mut::<Pictures>();
    let drawn = drawn.and_then(|d| Ok((shape_of(&d), image_of(d).ok_or(Refusal::Wrong)?)));
    match drawn {
        Ok((shape, (image, bytes))) => {
            if !key.large {
                let first = Seen {
                    since: now,
                    room: key.room,
                };
                let seen = seen.entry((key.kind, key.code.clone()));
                seen.or_insert(first).room = key.room;
            }
            let picture = known.entry(key).or_default();
            picture.asked = false;
            picture.failed = None;
            picture.shape = Some(shape);
            picture.bytes = bytes;
            gone.extend(picture.pixels.replace((sheet, image)).map(|(_, old)| old));
        }
        // The one before stays, be it for another theme or another room.
        Err(why) => {
            again = known.entry(key.clone()).or_default().fail(sheet, why, now);
            let drawn = |k: &Key| known.get(k).is_some_and(|p| p.pixels.is_some());
            let other = seen.get(&(key.kind, key.code.clone())).map(|s| Key {
                room: s.room,
                ..key.clone()
            });
            if again.is_none() && !key.large && !drawn(&key) && !other.is_some_and(|k| drawn(&k)) {
                known.remove(&key);
                refused(&key, why);
            }
        }
    }
    if seen.len() > KNOWN_MAX * 2 {
        seen.retain(|(kind, code), s| {
            let (kind, code, room) = (*kind, code.clone(), s.room);
            known.contains_key(&Key {
                kind,
                code,
                room,
                large: false,
            })
        });
    }
    let full = known.values().map(|p| p.bytes).sum::<usize>() > PIXELS_MAX;
    let full = full || known.len() > KNOWN_MAX;
    for old in gone {
        cx.drop_image(old, None);
    }
    cx.refresh_windows();
    if let Some(after) = again {
        // Painted again it asks again, if it is still on screen.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(after).await;
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }
    if full {
        // After the windows were drawn again, so that what is on screen is known.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(ON_SCREEN / 4).await;
            cx.update(|cx| {
                let known = &mut cx.global_mut::<Pictures>().known;
                for old in over_budget(known, PIXELS_MAX, Instant::now()) {
                    cx.drop_image(old, None);
                }
            });
        })
        .detach();
    }
}

/// Drops the pixels longest not painted until the rest fits, but never what is on screen: that
/// would be asked for again at once, for ever.
fn over_budget(
    known: &mut HashMap<Key, Picture>,
    budget: usize,
    now: Instant,
) -> Vec<Arc<RenderImage>> {
    let on_screen = |p: &Picture| p.painted.is_some_and(|at| now - at < ON_SCREEN);
    let mut kept: usize = known.values().map(|p| p.bytes).sum();
    let mut old: Vec<(Option<Instant>, Key)> = known
        .iter()
        .filter(|(_, p)| !p.asked && !on_screen(p))
        .map(|(k, p)| (p.painted, k.clone()))
        .collect();
    old.sort_by_key(|(at, _)| *at);
    let mut many = known.len().saturating_sub(KNOWN_MAX);
    let mut gone = vec![];
    for (_, key) in old {
        if kept <= budget && many == 0 {
            break;
        }
        if let Some(p) = known.get_mut(&key) {
            kept -= p.bytes;
            p.bytes = 0;
            // Nothing is left to show in its stead.
            p.failed = None;
            gone.extend(p.pixels.take().map(|(_, image)| image));
        }
        if many > 0 {
            known.remove(&key);
            many -= 1;
        }
    }
    gone
}

fn shape_of(d: &Drawn) -> Shape {
    Shape {
        width: d.width,
        height: d.height,
        smallest: d.smallest,
        words: d.words.clone().into(),
        spots: d.spots.clone().into(),
    }
}

fn image_of(d: Drawn) -> Option<(Arc<RenderImage>, usize)> {
    let bytes = d.bytes.len();
    let pixels = image::RgbaImage::from_raw(d.pixels.0, d.pixels.1, d.bytes)?;
    let frame = image::Frame::new(pixels);
    Some((Arc::new(RenderImage::new(vec![frame])), bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn shape(width: f32, smallest: f32) -> Shape {
        Shape {
            width,
            height: 100.,
            smallest,
            words: "".into(),
            spots: [].into(),
        }
    }

    #[test]
    fn a_try_that_failed_is_made_again_later_and_not_for_ever() {
        let sheet = |scale| Sheet {
            look: Arc::default(),
            scale,
        };
        let now = Instant::now();
        let mut p = Picture {
            asked: true,
            ..Default::default()
        };
        // Busy: again after a while, longer the second time, then no more.
        for after in AGAIN {
            assert_eq!(p.fail(sheet(1), Refusal::Stopped, now), Some(after));
            assert!(!p.asked);
            let failed = p.failed.as_ref().unwrap();
            assert!(!failed.may_ask(&sheet(1), now));
            assert!(failed.may_ask(&sheet(1), now + after));
        }
        assert_eq!(p.fail(sheet(1), Refusal::NoPainter, now), None);
        let long = now + Duration::from_secs(3_600);
        assert!(!p.failed.as_ref().unwrap().may_ask(&sheet(1), long));
        // For another theme or size it is worth a try, with all its tries.
        assert!(p.failed.as_ref().unwrap().may_ask(&sheet(2), now));
        assert_eq!(p.fail(sheet(2), Refusal::Stopped, now), Some(AGAIN[0]));
        // The source is wrong: no other try draws it.
        for why in [Refusal::Wrong, Refusal::TooBig] {
            assert_eq!(p.fail(sheet(3), why, now), None);
        }
    }

    #[test]
    fn a_picture_fits_the_room_until_its_text_would_be_too_small() {
        assert_eq!(shown_scale(&shape(300., 13.), 700., 14.), 1.);
        assert_eq!(shown_scale(&shape(800., 13.), 720., 14.), 0.9);
        // 13px text at 11px, and it scrolls.
        assert_eq!(shown_scale(&shape(2000., 13.), 400., 14.), 11. / 13.);
        // 16px text in a 14px chat.
        assert_eq!(shown_scale(&shape(300., 16.), 700., 14.), 14. / 16.);
        // Text that is small to begin with grows.
        assert_eq!(shown_scale(&shape(300., 10.), 700., 14.), 1.1);
        assert_eq!(shown_scale(&shape(1400., 0.), 700., 14.), 0.5);
        // Asked again with the picture's own width, the room stays the column's.
        assert_eq!(room_asked(None, 398.), 398.);
        assert_eq!(room_asked(Some((734., 361.)), 398.), 398.);
        assert_eq!(room_asked(Some((398., 364.)), 364.), 398.);
        // A place wider than the picture doesn't make it bigger.
        assert_eq!(scale_in(&shape(480., 13.), 560., 560., 14.), 1.);
        assert_eq!(scale_in(&shape(480., 13.), 240., 560., 14.), 0.5);
    }

    #[test]
    fn only_what_fits_itself_is_laid_out_for_the_room_in_steps() {
        assert_eq!(room_of(Kind::Flowchart, 700.), 0);
        assert_eq!(room_of(Kind::Chart, 700.), 700);
        assert_eq!(room_of(Kind::Pie, 379.), 360);
        assert_eq!(room_of(Kind::Pyramid, 90.), 240);
        assert_eq!(room_of(Kind::Chart, 2000.), 720);
    }

    #[test]
    fn the_oldest_pixels_go_and_what_is_on_screen_stays() {
        let now = Instant::now() + Duration::from_secs(60);
        let key = |n: u32| Key {
            kind: Kind::Flowchart,
            code: "x".into(),
            room: n,
            large: false,
        };
        let mut known = HashMap::new();
        for n in 0..4u32 {
            let ago = Duration::from_secs([30, 20, 10, 1][n as usize]);
            let pixels = Drawn {
                pixels: (1, 1),
                bytes: vec![0; 4],
                ..Default::default()
            };
            let sheet = Sheet {
                look: Arc::default(),
                scale: 0,
            };
            let p = Picture {
                pixels: image_of(pixels).map(|(image, _)| (sheet, image)),
                shape: Some(shape(1., 0.)),
                bytes: 40,
                painted: Some(now - ago),
                ..Default::default()
            };
            known.insert(key(n), p);
        }
        assert_eq!(over_budget(&mut known, 100, now).len(), 2);
        let has = |known: &HashMap<Key, Picture>, n| known[&key(n)].pixels.is_some();
        assert!(!has(&known, 0) && !has(&known, 1) && has(&known, 2));
        // Its size is still known.
        assert!(known[&key(0)].shape.is_some());
        assert_eq!(over_budget(&mut known, 0, now).len(), 1);
        assert!(has(&known, 3), "what is on screen went");
    }
}
