//! Voice messages (#293): what is said in one becomes the message. That takes a while, so it runs
//! on a thread of its own: the message waits in its conversation, and the ones after it behind
//! it, while every other conversation goes on. The sender is told what was understood.
//!
//! What was heard is never a command and never allows anything: a word can be misheard. It may
//! answer an agent's question, as typed words do.

use crate::book::{Attached, Book, What};
use crate::brain::{talk_of, PARTS_MAX};
use crate::format::plain;
use crate::net::Fail;
use crate::{Desk, Platform, Unheard, VOICE_MAX_S};

/// A recording that ends Beekumi each time it is read is given up.
const TRIES: u8 = 3;

/// The end of "The voice message was not sent to the agent: …".
pub(crate) fn why(e: &Unheard) -> String {
    match e {
        Unheard::NotNow => "Beekumi can\u{2019}t do it now.".into(),
        Unheard::NoModel => "the speech model isn\u{2019}t on the computer yet. Beekumi downloads it by itself; send the message again in a few minutes, or type it.".into(),
        Unheard::Processor => "the computer\u{2019}s processor can\u{2019}t turn speech into text (that needs AVX2). Type it instead.".into(),
        Unheard::TooLong => format!(
            "it is longer than {} minutes. Send it in shorter ones.",
            VOICE_MAX_S / 60
        ),
        Unheard::Damaged => "the recording can\u{2019}t be played.".into(),
        Unheard::Silent => "no speech was found in it.".into(),
        Unheard::Failed(e) => format!("it could not be turned into text ({e})."),
    }
}

fn each(book: &Book, f: impl Fn(&mut Attached)) {
    let _ = book.change(|s| {
        (s.inbox.iter_mut().flat_map(|l| &mut l.files))
            .filter(|x| x.trying)
            .for_each(f)
    });
}

/// At a start: one that was being read when Beekumi went down may be why it did.
pub(crate) fn recover(book: &Book) {
    each(book, |x| {
        x.trying = false;
        x.tries = x.tries.saturating_add(1);
    });
}

/// Beekumi is closed: what is being read isn't to blame.
pub(crate) fn leave(book: &Book) {
    each(book, |x| x.trying = false);
}

/// Turns the next voice message into text; false when there is none.
pub(crate) fn hear(book: &Book, desk: &dyn Desk, platform: Platform) -> Result<bool, Fail> {
    let next = book.read(|s| {
        s.inbox.iter().find_map(|l| {
            let f = (l.files.iter()).find(|f| f.voice && f.path.is_some() && !f.settled())?;
            Some((l.key.clone(), f.clone()))
        })
    });
    let Some((key, f)) = next else {
        return Ok(false);
    };
    let Some(path) = &f.path else {
        return Ok(false);
    };
    let trying = |on: bool| {
        let set = book.change(|s| {
            let all = s.inbox.iter_mut().filter(|l| l.key == key);
            for x in all.flat_map(|l| &mut l.files).filter(|x| x.id == f.id) {
                x.trying = on;
            }
        });
        set.map_err(Fail::Said)
    };
    let got = if f.tries >= TRIES {
        Err(Unheard::Damaged)
    } else {
        trying(true)?;
        match desk.hear(path).map(|t| t.trim().to_string()) {
            Ok(t) if t.is_empty() => Err(Unheard::Silent),
            r => r,
        }
    };
    if got == Err(Unheard::NotNow) {
        trying(false)?;
        return Err(Fail::Said(why(&Unheard::NotNow)));
    }
    let done = book.change(|s| {
        // `/stop` took it out meanwhile, or its sender is off the list.
        let Some(i) = s.inbox.iter().position(|l| l.key == key) else {
            return;
        };
        let file = (s.inbox[i].files.iter_mut()).find(|x| x.id == f.id && !x.settled());
        let Some(x) = file else { return };
        match &got {
            Err(e) => x.problem = Some(why(e)),
            Ok(said) => {
                x.trying = false;
                x.said = Some(said.clone());
                let l = s.inbox[i].clone();
                // There is a conversation to write to from its first message on.
                talk_of(s, &l);
                let text = format!("I heard: \u{201c}{said}\u{201d}");
                for p in plain(&text, platform.text_max(), PARTS_MAX) {
                    s.put(
                        &l.place,
                        What::Text {
                            text: p.text,
                            entities: p.entities,
                            buttons: vec![],
                        },
                    );
                }
            }
        }
    });
    done.map_err(Fail::Said)?;
    // The words are what counts from here on.
    let _ = std::fs::remove_file(path);
    Ok(true)
}
