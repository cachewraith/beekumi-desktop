//! A voice note as Whisper hears it (#293): the Ogg/Opus a messenger records, as 16 kHz mono
//! samples. The file is from outside. Both crates that read it are Rust without `unsafe`, so a
//! damaged one can make them stop but not reach the app's memory, and it is read only up to a
//! size and a length.

use std::io::Cursor;
use std::panic::catch_unwind;

use ogg::PacketReader;
use opuscule::{Channels, Decoder, SampleRate};

use crate::{MAX_SECS, RATE};

/// More than five minutes at any quality speech is recorded in.
const BYTES_MAX: usize = 8 * 1024 * 1024;
/// A second more than said: services round.
const SAMPLES_MAX: usize = RATE as usize * (MAX_SECS as usize + 1);
/// The longest packet there is, 120 ms.
const PACKET_MAX: usize = RATE as usize * 120 / 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// Longer than `MAX_SECS`.
    TooLong,
    /// Not Ogg/Opus, or nothing of it can be played.
    Damaged,
}

/// 16 kHz mono of an Ogg/Opus file. Of one that is damaged in the middle, what can be played.
pub fn decode(ogg: &[u8]) -> Result<Vec<f32>, Unread> {
    if ogg.len() > BYTES_MAX {
        return Err(Unread::TooLong);
    }
    catch_unwind(|| {
        let (head, packets) = packets(ogg)?;
        play(&head, &packets)
    })
    .unwrap_or(Err(Unread::Damaged))
}

struct Head {
    /// Samples at 48 kHz to leave out at the start.
    skip: u16,
    /// How much louder it is to be played, in 1/256 dB.
    gain: i16,
}

/// The first packet of an Opus stream; None for another one, or with more than two channels.
fn head(p: &[u8]) -> Option<Head> {
    let p = p.strip_prefix(b"OpusHead")?;
    let [version, channels, s0, s1, _, _, _, _, g0, g1, family, ..] = *p else {
        return None;
    };
    (version < 16 && matches!(channels, 1 | 2) && family == 0).then(|| Head {
        skip: u16::from_le_bytes([s0, s1]),
        gain: i16::from_le_bytes([g0, g1]),
    })
}

/// The first Opus stream's header and sound.
fn packets(ogg: &[u8]) -> Result<(Head, Vec<Vec<u8>>), Unread> {
    let mut reader = PacketReader::new(Cursor::new(ogg));
    let mut stream: Option<(u32, Head)> = None;
    let mut out = vec![];
    // Where it is cut short or damaged it ends.
    while let Ok(Some(p)) = reader.read_packet() {
        match &stream {
            None => stream = head(&p.data).map(|h| (p.stream_serial(), h)),
            Some((serial, _)) if *serial == p.stream_serial() => out.push(p.data),
            _ => {}
        }
    }
    let (_, head) = stream.ok_or(Unread::Damaged)?;
    if out.is_empty() {
        return Err(Unread::Damaged);
    }
    // Its title and the like.
    out.remove(0);
    Ok((head, out))
}

fn play(head: &Head, packets: &[Vec<u8>]) -> Result<Vec<f32>, Unread> {
    let mut decoder = Decoder::new(SampleRate::Hz16000, Channels::Mono);
    let mut buf = [0f32; PACKET_MAX];
    let mut out = vec![];
    for p in packets.iter().filter(|p| !p.is_empty()) {
        // One that can't be played is left out.
        let Ok(n) = decoder.decode(Some(p), &mut buf, false) else {
            continue;
        };
        out.extend_from_slice(&buf[..n]);
        if out.len() > SAMPLES_MAX {
            return Err(Unread::TooLong);
        }
    }
    if out.is_empty() {
        return Err(Unread::Damaged);
    }
    out.drain(..(usize::from(head.skip) / 3).min(out.len()));
    // It may come out a little louder than there is room for.
    let by = 10f32.powf(f32::from(head.gain) / (20.0 * 256.0));
    out.iter_mut().for_each(|s| *s = (*s * by).clamp(-1.0, 1.0));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 11 s of J. F. Kennedy's inaugural address (public domain, whisper.cpp's sample), in the
    /// format of a Telegram voice note: Opus, 48 kHz mono, 24 kbit/s.
    const JFK: &[u8] = include_bytes!("testdata/jfk.ogg");
    /// A second of 440 Hz in stereo.
    const TONE: &[u8] = include_bytes!("testdata/tone.ogg");

    fn loud(s: &[f32]) -> f32 {
        (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
    }

    /// How much of `hz` is in `s`.
    fn at(s: &[f32], hz: f32) -> f32 {
        let step = std::f32::consts::TAU * hz / RATE as f32;
        let (mut a, mut b) = (0f32, 0f32);
        for (i, x) in s.iter().enumerate() {
            a += x * (i as f32 * step).cos();
            b += x * (i as f32 * step).sin();
        }
        (a * a + b * b).sqrt() * 2.0 / s.len() as f32
    }

    #[test]
    fn a_voice_note_is_read_as_whisper_wants_it() {
        let s = decode(JFK).unwrap();
        let secs = s.len() as f32 / RATE as f32;
        assert!((10.95..11.1).contains(&secs), "{secs}");
        assert!(s.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
        // Speech, with the pause after "Americans".
        assert!(loud(&s) > 0.05, "{}", loud(&s));
        let quiet = s.chunks(RATE as usize / 5).map(loud).fold(1.0, f32::min);
        assert!(quiet < loud(&s) / 10.0, "{quiet}");
    }

    #[test]
    fn stereo_becomes_mono_at_the_right_pitch() {
        let s = decode(TONE).unwrap();
        let mid = &s[4000..12_000];
        assert!((15_900..16_400).contains(&s.len()), "{}", s.len());
        // ffmpeg's tone, a quarter of full loudness less 6 dB, in two channels: their middle.
        assert!((0.08..0.1).contains(&at(mid, 440.0)), "{}", at(mid, 440.0));
        assert!(at(mid, 440.0) > 20.0 * at(mid, 880.0));
        assert!((loud(mid) * std::f32::consts::SQRT_2 - at(mid, 440.0)).abs() < 0.01);
    }

    #[test]
    fn what_is_no_voice_note_is_said() {
        assert_eq!(decode(b""), Err(Unread::Damaged));
        assert_eq!(decode(b"ID3 an mp3 file"), Err(Unread::Damaged));
        assert_eq!(decode(&vec![0; BYTES_MAX + 1]), Err(Unread::TooLong));
        // Only its header came.
        assert_eq!(decode(&JFK[..60]), Err(Unread::Damaged));
        // Cut short: the part that is there.
        let half = decode(&JFK[..JFK.len() / 2]).unwrap();
        assert!(half.len() > RATE as usize * 3);
        let h = |channels: u8, family: u8| {
            let mut p = b"OpusHead\x01".to_vec();
            p.extend([channels, 0, 0, 0, 0, 0, 0, 0, 0, family]);
            head(&p).is_some()
        };
        assert!(h(1, 0) && h(2, 0));
        assert!(!h(0, 0) && !h(3, 0) && !h(2, 1) && head(b"OpusHead\x01").is_none());
    }

    #[test]
    fn a_long_one_is_refused_before_it_is_all_read() {
        let (h, one) = packets(JFK).unwrap();
        let long: Vec<Vec<u8>> = one.iter().cycle().take(20_000).cloned().collect();
        assert_eq!(play(&h, &long), Err(Unread::TooLong));
    }

    /// Damaged in every which way inside a sound container: never more than an error.
    #[test]
    fn damaged_sound_does_no_harm() {
        let (h, good) = packets(JFK).unwrap();
        let mut seed = 1u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        for _ in 0..40 {
            let bad: Vec<Vec<u8>> = (0..40)
                .map(|_| {
                    let mut p = good[next(good.len())].clone();
                    for _ in 0..=next(6) {
                        let i = next(p.len());
                        p[i] = next(256) as u8;
                    }
                    p.truncate(1 + next(p.len()));
                    p
                })
                .collect();
            if let Ok(Ok(s)) = catch_unwind(|| play(&h, &bad)) {
                assert!(s.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
            }
        }
    }
}
