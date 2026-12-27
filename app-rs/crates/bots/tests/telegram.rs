//! The Telegram bot against a fake server on this computer that keeps updates and their
//! confirmation as the real one does: a message starts a turn and its answer arrives; a network
//! that drops, or an app that stops, at any point loses nothing and repeats nothing.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beekumi_bots::*;
use beekumi_core::chats;
use beekumi_secrets::{Secret, Store};
use common::{serve, until, window, Window};
use serde_json::{json, Value};

const TOKEN: &str = "123456:SECRET-TOKEN";

#[derive(Default)]
struct Server {
    updates: Vec<Value>,
    next: i64,
    /// (chat, text) of each message that arrived.
    sent: Vec<(String, String)>,
    /// The `entities` of each, null without any.
    looks: Vec<Value>,
    /// Refuses a message that has any.
    picky: bool,
    /// Buttons' data of the last message that had any.
    buttons: Vec<String>,
    files: Vec<(String, Vec<u8>)>,
    edits: Vec<String>,
}

struct Fake {
    base: String,
    down: Arc<AtomicBool>,
    s: Arc<Mutex<Server>>,
    /// Takes this many `getUpdates` and closes the connection instead of answering.
    lose: Arc<AtomicUsize>,
}

fn fake() -> Fake {
    let s: Arc<Mutex<Server>> = Arc::default();
    let lose: Arc<AtomicUsize> = Arc::default();
    let (st, ls) = (s.clone(), lose.clone());
    let (base, down) = serve(move |r| {
        let ok = |v: Value| {
            Some((
                200,
                json!({ "ok": true, "result": v }).to_string().into_bytes(),
            ))
        };
        if let Some(f) = r.path.strip_prefix(&format!("/file/bot{TOKEN}/")) {
            return Some((200, format!("bytes of {f}").into_bytes()));
        }
        let Some(method) = r.path.strip_prefix(&format!("/bot{TOKEN}/")) else {
            let no = json!({ "ok": false, "error_code": 401, "description": "Unauthorized" });
            return Some((401, no.to_string().into_bytes()));
        };
        let v: Value = serde_json::from_slice(&r.body).unwrap_or_default();
        let chat = |v: &Value| v["chat_id"].as_str().unwrap_or_default().to_string();
        match method {
            "getMe" => {
                ok(json!({ "id": 1, "is_bot": true, "first_name": "My bot", "username": "my_bot" }))
            }
            "getWebhookInfo" => ok(json!({ "url": "" })),
            "getFile" => {
                ok(json!({ "file_path": format!("docs/{}", v["file_id"].as_str().unwrap()) }))
            }
            "getUpdates" => {
                let end = Instant::now() + Duration::from_millis(200);
                loop {
                    let mut s = st.lock().unwrap();
                    if let Some(o) = v["offset"].as_i64() {
                        s.updates.retain(|u| u["update_id"].as_i64().unwrap() >= o);
                    }
                    if !s.updates.is_empty() {
                        if ls.load(Ordering::SeqCst) > 0 {
                            ls.fetch_sub(1, Ordering::SeqCst);
                            return None;
                        }
                        return ok(json!(s.updates));
                    }
                    drop(s);
                    if Instant::now() > end {
                        return ok(json!([]));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            "sendMessage" => {
                let mut s = st.lock().unwrap();
                if s.picky && !v["entities"].is_null() {
                    let no = json!({ "ok": false, "error_code": 400,
                        "description": "Bad Request: can't parse entities" });
                    return Some((400, no.to_string().into_bytes()));
                }
                assert!(v["parse_mode"].is_null());
                s.sent.push((chat(&v), v["text"].as_str().unwrap().into()));
                s.looks.push(v["entities"].clone());
                if let Some(rows) = v["reply_markup"]["inline_keyboard"].as_array() {
                    s.buttons = (rows.iter())
                        .map(|r| r[0]["callback_data"].as_str().unwrap().to_string())
                        .collect();
                }
                ok(json!({}))
            }
            "editMessageText" => {
                st.lock()
                    .unwrap()
                    .edits
                    .push(v["text"].as_str().unwrap().into());
                ok(json!({}))
            }
            "sendDocument" | "sendPhoto" => {
                let what = method.to_string();
                st.lock().unwrap().files.push((what, r.body.clone()));
                ok(json!({}))
            }
            _ => ok(json!(true)),
        }
    });
    Fake {
        base,
        down,
        s,
        lose,
    }
}

impl Fake {
    fn push(&self, from: i64, more: Value) {
        let mut s = self.s.lock().unwrap();
        s.next += 1;
        let mut m = json!({
            "message_id": s.next, "date": 1_700_000_000,
            "from": { "id": from, "is_bot": false, "first_name": "Ann" },
            "chat": { "id": from, "type": "private" },
        });
        for (k, v) in more.as_object().unwrap() {
            m[k] = v.clone();
        }
        let u = json!({ "update_id": 100 + s.next, "message": m });
        s.updates.push(u);
    }
    fn says(&self, from: i64, text: &str) {
        self.push(from, json!({ "text": text }));
    }
    fn press(&self, from: i64, data: &str) {
        let mut s = self.s.lock().unwrap();
        s.next += 1;
        let u = json!({ "update_id": 100 + s.next, "callback_query": {
            "id": "q", "from": { "id": from, "first_name": "Ann" }, "data": data,
            "message": { "message_id": 5, "chat": { "id": from, "type": "private" } },
        }});
        s.updates.push(u);
    }
    fn texts(&self) -> Vec<String> {
        let s = self.s.lock().unwrap();
        s.sent.iter().map(|(_, t)| t.clone()).collect()
    }
    fn heard(&self, part: &str) -> usize {
        self.texts().iter().filter(|t| t.contains(part)).count()
    }
}

fn bots(dir: &Path, base: &str) -> Bots {
    let (home, base) = (dir.to_path_buf(), base.to_string());
    Bots::with(
        dir,
        Box::new(move || Store::with(&home, None)),
        Box::new(move |_, t| Arc::new(Telegram::new(t.bot.clone(), &base, Arc::new(ureq_http)))),
    )
}

/// As `bots`, but no file ever gets out in time.
fn slow_bots(dir: &Path, base: &str) -> Bots {
    let (home, base) = (dir.to_path_buf(), base.to_string());
    let http: Http = Arc::new(|r| match r.url.ends_with("/sendDocument") {
        true => Err(NoAnswer::Slow),
        false => ureq_http(r),
    });
    Bots::with(
        dir,
        Box::new(move || Store::with(&home, None)),
        Box::new(move |_, t| Arc::new(Telegram::new(t.bot.clone(), &base, http.clone()))),
    )
}

fn tokens() -> Tokens {
    Tokens {
        bot: Secret::parse(TOKEN).unwrap(),
        app: None,
    }
}

fn start(b: &Bots, w: &Arc<Window>) {
    b.start(w.clone());
}

/// Connected, for user 7, in project App.
fn connected(dir: &Path, f: &Fake, w: &Arc<Window>) -> Bots {
    connect(bots(dir, &f.base), w)
}

fn connect(b: Bots, w: &Arc<Window>) -> Bots {
    start(&b, w);
    let setup = Setup {
        project: "w1".into(),
        ..Setup::default()
    };
    b.connect(Platform::Telegram, tokens(), setup).unwrap();
    allow(&b);
    b
}

fn allow(b: &Bots) {
    b.set_up(Platform::Telegram, |s| {
        s.people.push(Person {
            id: "7".into(),
            name: "Ann".into(),
            since: 0,
        })
    })
    .unwrap();
}

fn prompts(w: &Window) -> Vec<String> {
    let w = w.w.lock().unwrap();
    w.got.iter().map(|g| g.1.clone()).collect()
}

/// Long enough for anything wrong to have happened too.
fn settle() {
    std::thread::sleep(Duration::from_millis(1500));
}

#[test]
fn a_message_starts_a_turn_and_its_answer_arrives() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    f.says(7, "fix the login");
    until("the answer", || {
        (f.heard("Answer to: fix the login") == 1).then_some(())
    });
    f.says(7, "and the logout");
    until("the next", || {
        (f.heard("Answer to: and the logout") == 1).then_some(())
    });
    // One conversation, one chat, in the project and mode of Settings.
    let world = w.w.lock().unwrap();
    assert_eq!((world.chats.len(), world.got[0].0.as_str()), (1, "a1"));
    assert_eq!(world.setup[0].mode, "");
    drop(world);
    // The token is only in its own file.
    let book = std::fs::read_to_string(dir.path().join("bots/telegram.json")).unwrap();
    assert!(!book.contains("SECRET"));
    assert!(b.view(Platform::Telegram).unwrap().up);
    b.disconnect(Platform::Telegram).unwrap();
    assert!(b.view(Platform::Telegram).is_none() && !b.any());
    assert!(!dir.path().join("bots/telegram.json").exists());
    assert!(!dir.path().join("secrets/telegram-bot").exists());
}

#[test]
fn an_answer_arrives_formatted_and_plain_when_telegram_refuses_that() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    w.w.lock().unwrap().answers = false;
    f.says(7, "how is it built?");
    until("the agent", || (prompts(&w).len() == 1).then_some(()));
    let answer = "## Parts\n\n- **`app-rs`:** the \u{1f41d} window\n- [site](https://a.example)";
    w.w.lock().unwrap().only().end(answer);
    let shown = "Parts\n\n\u{2022} app-rs: the \u{1f41d} window\n\u{2022} site (https://a.example)";
    until("the answer", || (f.heard(shown) == 1).then_some(()));
    assert_eq!(
        f.s.lock().unwrap().looks[0],
        json!([
            { "type": "bold", "offset": 0, "length": 5 },
            { "type": "code", "offset": 9, "length": 6 },
            { "type": "bold", "offset": 15, "length": 1 },
            { "type": "text_link", "offset": 33, "length": 4, "url": "https://a.example" },
        ])
    );
    f.s.lock().unwrap().picky = true;
    f.says(7, "again");
    until("the agent again", || (prompts(&w).len() == 2).then_some(()));
    w.w.lock().unwrap().only().end(answer);
    until("the words", || (f.heard(shown) == 2).then_some(()));
    // What is to be approved is shown sign by sign.
    b.set_up(Platform::Telegram, |s| s.approvals = Approvals::All)
        .unwrap();
    f.says(7, "clean up");
    until("the agent once more", || {
        (prompts(&w).len() == 3).then_some(())
    });
    w.w.lock().unwrap().only().ask("rm -rf **/`x`");
    until("the question", || {
        (f.heard("rm -rf **/`x`") == 1).then_some(())
    });
    settle();
    let s = f.s.lock().unwrap();
    assert_eq!(s.sent.len(), 3);
    assert!(s.looks[1].is_null() && s.looks[2].is_null());
}

#[test]
fn a_stranger_gets_no_answer_and_the_user_sees_them() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    f.says(8, "hello?");
    f.says(8, "/status");
    f.press(8, "a:whatever");
    until("the attempt", || {
        let v = b.view(Platform::Telegram).unwrap();
        (v.attempts.first()?.count == 3).then_some(())
    });
    settle();
    assert!(f.texts().is_empty() && prompts(&w).is_empty());
    let seen = w.w.lock().unwrap().strangers.clone();
    assert_eq!(
        (seen.len(), seen[0].id.as_str(), seen[0].name.as_str()),
        (1, "8", "Ann")
    );
}

#[test]
fn a_network_that_drops_loses_nothing_and_repeats_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let _b = connected(dir.path(), &f, &w);
    // The server gave the message, but the answer never got here: it comes again.
    f.lose.store(2, Ordering::SeqCst);
    f.says(7, "one");
    until("one", || (f.heard("Answer to: one") == 1).then_some(()));
    // Gone while the agent works: the answer waits here, new messages wait there.
    w.w.lock().unwrap().answers = false;
    f.says(7, "two");
    until("two at the agent", || {
        (prompts(&w).len() == 2).then_some(())
    });
    f.down.store(true, Ordering::SeqCst);
    w.w.lock().unwrap().only().end("Answer to: two");
    w.w.lock().unwrap().answers = true;
    f.says(7, "three");
    settle();
    assert_eq!(f.heard("two"), 0);
    f.down.store(false, Ordering::SeqCst);
    until("the rest", || {
        (f.heard("Answer to: three") == 1).then_some(())
    });
    settle();
    assert_eq!(prompts(&w), ["one", "two", "three"]);
    assert_eq!(
        f.texts(),
        ["Answer to: one", "Answer to: two", "Answer to: three"]
    );
}

#[test]
fn a_restart_at_any_point_loses_nothing_and_repeats_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    // Heard, but the window can't take it yet: the app stops.
    w.w.lock().unwrap().away = true;
    f.says(7, "one");
    until("written down", || {
        let t = std::fs::read_to_string(dir.path().join("bots/telegram.json")).ok()?;
        t.contains("\"one\"").then_some(())
    });
    drop(b);
    w.w.lock().unwrap().away = false;
    w.w.lock().unwrap().answers = false;
    let b = bots(dir.path(), &f.base);
    start(&b, &w);
    until("one at the agent", || {
        (prompts(&w).len() == 1).then_some(())
    });
    // The app stops with the turn running; its answer is in the saved chat at the next start.
    drop(b);
    w.w.lock().unwrap().only().end("Answer to: one");
    f.says(7, "two");
    let b = bots(dir.path(), &f.base);
    w.w.lock().unwrap().answers = true;
    start(&b, &w);
    until("both", || (f.heard("Answer to: two") == 1).then_some(()));
    // Stopped between a message's arrival and this, it can't know, and sends that one again.
    until("written down as sent", || {
        let t = std::fs::read_to_string(dir.path().join("bots/telegram.json")).ok()?;
        let v: Value = serde_json::from_str(&t).ok()?;
        v["outbox"].as_array()?.is_empty().then_some(())
    });
    // Once more, with nothing new.
    drop(b);
    let b = bots(dir.path(), &f.base);
    start(&b, &w);
    settle();
    assert_eq!(prompts(&w), ["one", "two"]);
    assert_eq!(f.texts(), ["Answer to: one", "Answer to: two"]);
    drop(b);
}

#[test]
fn stopped_while_handing_over_the_sender_is_told_and_the_agent_is_not_asked_twice() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    // What is on disk at the moment the agent gets the message, as a power cut would leave it.
    let at = dir.path().join("at-that-moment");
    let (from, to) = (dir.path().join("bots/telegram.json"), at.clone());
    *w.on_send.lock().unwrap() = Some(Box::new(move || {
        let _ = std::fs::copy(&from, &to);
    }));
    let b = connected(dir.path(), &f, &w);
    f.says(7, "deploy it");
    until("the answer", || (f.heard("Answer to") == 1).then_some(()));
    drop(b);
    *w.on_send.lock().unwrap() = None;
    std::fs::copy(&at, dir.path().join("bots/telegram.json")).unwrap();
    let b = bots(dir.path(), &f.base);
    start(&b, &w);
    until("the notice", || {
        (f.heard("It may not have arrived") == 1).then_some(())
    });
    settle();
    assert_eq!(prompts(&w), ["deploy it"]);
    drop(b);
}

#[test]
fn the_conversation_stays_with_the_chat_when_it_switches_account() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let _b = connected(dir.path(), &f, &w);
    f.says(7, "one");
    until("one", || (f.heard("Answer to: one") == 1).then_some(()));
    f.says(7, "/accounts");
    until("the list", || {
        (f.heard("1. Work (now)\n2. Home\n3. Cody") == 1).then_some(())
    });
    // Another account of the same CLI, then another CLI, which gives the chat a new pane.
    f.says(7, "/account 2");
    until("Home", || (f.heard("goes on as Home") == 1).then_some(()));
    f.says(7, "two");
    until("two", || (f.heard("Answer to: two") == 1).then_some(()));
    f.says(7, "/account cody");
    until("Cody", || (f.heard("goes on as Cody") == 1).then_some(()));
    until("the handoff's answer", || {
        (f.heard("I have read") == 1).then_some(())
    });
    f.says(7, "three");
    until("three", || (f.heard("Answer to: three") == 1).then_some(()));
    let world = w.w.lock().unwrap();
    let who: Vec<&str> = world.got.iter().map(|g| g.0.as_str()).collect();
    assert_eq!(who, ["a1", "a2", "a3"]);
    // Still the one chat, by the id it began with.
    let panes: Vec<_> = world
        .config
        .workspaces
        .iter()
        .flat_map(|x| &x.panes)
        .collect();
    assert_eq!(panes.len(), 1);
    assert_eq!(chats::shown_id(&world.config, panes[0]), "p1");
    assert_ne!(panes[0].id, "p1");
}

#[test]
fn approving_from_there_is_off_until_the_user_turns_it_on() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    w.w.lock().unwrap().answers = false;
    f.says(7, "clean up");
    until("the agent", || (prompts(&w).len() == 1).then_some(()));
    w.w.lock().unwrap().only().ask("rm -rf build");
    until("told", || (f.heard("rm -rf build") == 1).then_some(()));
    assert!(f.s.lock().unwrap().buttons.is_empty());
    assert_eq!(f.heard("Answer it in Beekumi"), 1);
    // Answered in the window; then on, and asked again.
    w.w.lock().unwrap().only().end("Left it.");
    until("done", || (f.heard("Left it.") == 1).then_some(()));
    b.set_up(Platform::Telegram, |s| s.approvals = Approvals::All)
        .unwrap();
    f.says(7, "again");
    until("the agent again", || (prompts(&w).len() == 2).then_some(()));
    w.w.lock().unwrap().only().ask("rm -rf dist");
    let allow = until("buttons", || f.s.lock().unwrap().buttons.first().cloned());
    assert!(allow.len() <= 64);
    // A stranger's press and a made-up one do nothing.
    f.press(8, &allow);
    f.press(7, "a:0000");
    until("the made-up one", || {
        let s = f.s.lock().unwrap();
        s.edits
            .iter()
            .any(|e| e.contains("waiting any more"))
            .then_some(())
    });
    assert!(w.w.lock().unwrap().only().busy);
    f.press(7, &allow);
    until("ran", || (f.heard("Ran it.") == 1).then_some(()));
    // The same button once more: over.
    f.press(7, &allow);
    until("over", || {
        let s = f.s.lock().unwrap();
        let n = s
            .edits
            .iter()
            .filter(|e| e.contains("waiting any more"))
            .count();
        (n == 2).then_some(())
    });
    assert_eq!(f.heard("rm -rf dist"), 1);
}

/// The app closed with a question open, and its chat went on in the background host (#285). The
/// answer came meanwhile: it waits until the chat has caught up, and nothing is asked twice.
#[test]
fn an_answer_given_while_the_app_was_closed_reaches_a_chat_that_went_on_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    b.set_up(Platform::Telegram, |s| s.approvals = Approvals::All)
        .unwrap();
    w.w.lock().unwrap().answers = false;
    f.says(7, "clean up");
    until("the agent", || (prompts(&w).len() == 1).then_some(()));
    w.w.lock().unwrap().only().ask("rm -rf dist");
    let allow = until("buttons", || f.s.lock().unwrap().buttons.first().cloned());
    drop(b);
    f.press(7, &allow);
    w.w.lock().unwrap().behind = true;
    let b = bots(dir.path(), &f.base);
    start(&b, &w);
    settle();
    assert!(f.s.lock().unwrap().edits.is_empty());
    assert_eq!(f.texts().len(), 1);
    w.w.lock().unwrap().behind = false;
    until("ran", || (f.heard("Ran it.") == 1).then_some(()));
    settle();
    assert_eq!(f.s.lock().unwrap().edits.len(), 1);
    assert_eq!((f.heard("rm -rf dist"), f.texts().len()), (1, 2));
}

#[test]
fn files_go_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("shot.png"), b"PNG").unwrap();
    std::fs::write(project.join("plan.txt"), b"the plan").unwrap();
    let (f, w) = (fake(), window(&project.to_string_lossy()));
    let _b = connected(dir.path(), &f, &w);
    f.push(7, json!({ "caption": "look", "document": { "file_id": "x.bin", "file_name": "../../x.png", "file_size": 9 } }));
    f.push(7, json!({ "document": { "file_id": "big", "file_name": "big.iso", "file_size": 21 * 1024 * 1024 } }));
    until("the file", || (prompts(&w).len() == 1).then_some(()));
    let path = w.w.lock().unwrap().got[0].2[0].clone();
    assert!(
        path.starts_with(dir.path().join("bots/files/telegram")),
        "{path:?}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"bytes of docs/x.bin");
    until("the large one", || {
        (f.heard("over 20 MB") == 1).then_some(())
    });
    f.says(7, "/file plan.txt");
    until("a file back", || {
        (f.s.lock().unwrap().files.len() == 1).then_some(())
    });
    f.says(7, "/file ../secrets/telegram-bot");
    until("refused", || {
        (f.heard("Only files inside") == 1).then_some(())
    });
    // An image the answer shows comes with it.
    f.says(7, "![shot](shot.png)");
    until("the image", || {
        (f.s.lock().unwrap().files.len() == 2).then_some(())
    });
    let s = f.s.lock().unwrap();
    assert_eq!(
        (s.files[0].0.as_str(), s.files[1].0.as_str()),
        ("sendDocument", "sendPhoto")
    );
    assert!(String::from_utf8_lossy(&s.files[0].1).contains("the plan"));
}

#[test]
fn a_file_too_slow_to_send_is_given_up_and_holds_nothing_back_for_ever() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("plan.txt"), b"the plan").unwrap();
    let (f, w) = (fake(), window(&project.to_string_lossy()));
    let _b = connect(slow_bots(dir.path(), &f.base), &w);
    f.says(7, "one");
    until("one", || (f.heard("Answer to: one") == 1).then_some(()));
    f.says(7, "/file plan.txt");
    f.says(7, "two");
    until("two", || (f.heard("Answer to: two") == 1).then_some(()));
    until("the file's end", || {
        (f.heard("plan.txt was not sent") == 1).then_some(())
    });
}

#[cfg(unix)]
#[test]
fn a_full_disk_never_gives_the_agent_a_message_twice() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    let folder = dir.path().join("bots");
    let writable = |on: bool| {
        let mode = if on { 0o700 } else { 0o500 };
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    // From the moment the agent gets it, nothing can be written down.
    let at = folder.clone();
    *w.on_send.lock().unwrap() = Some(Box::new(move || {
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o500)).unwrap();
    }));
    f.says(7, "deploy it");
    until("the agent", || (!prompts(&w).is_empty()).then_some(()));
    std::thread::sleep(Duration::from_secs(3));
    *w.on_send.lock().unwrap() = None;
    writable(true);
    until("the answer", || (f.heard("Answer to") == 1).then_some(()));
    assert_eq!(prompts(&w), ["deploy it"]);
    assert_eq!(w.w.lock().unwrap().chats.len(), 1);
    drop(b);
}

#[test]
fn commands_run_the_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let _b = connected(dir.path(), &f, &w);
    {
        let mut w = w.w.lock().unwrap();
        w.answers = false;
        w.one_at_a_time = true;
    }
    f.says(7, "one");
    until("one", || (prompts(&w).len() == 1).then_some(()));
    f.says(7, "two");
    until("two waits", || {
        (f.heard("goes to it next") == 1).then_some(())
    });
    f.says(7, "/status");
    until("status", || (f.heard("is working") == 1).then_some(()));
    f.says(7, "/stop");
    until("stopped", || {
        (f.heard("were not sent: 1") == 1).then_some(())
    });
    assert_eq!(w.w.lock().unwrap().stopped, 1);
    w.w.lock().unwrap().answers = true;
    f.says(7, "/projects");
    until("projects", || {
        (f.heard("1. App (new chats start here)\n2. Docs") == 1).then_some(())
    });
    f.says(7, "/project 2");
    f.says(7, "three");
    until("three", || (f.heard("Answer to: three") == 1).then_some(()));
    f.says(7, "/new four");
    until("four", || (f.heard("Answer to: four") == 1).then_some(()));
    let w = w.w.lock().unwrap();
    assert_eq!(
        w.got.iter().map(|g| g.1.as_str()).collect::<Vec<_>>(),
        ["one", "three", "four"]
    );
    assert_eq!(w.config.workspaces[1].panes.len(), 2);
}

#[test]
fn a_wrong_token_is_said_without_it_and_kept_nowhere() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = bots(dir.path(), &f.base);
    start(&b, &w);
    let bad = Tokens {
        bot: Secret::parse("999:WRONG").unwrap(),
        app: None,
    };
    let e = b
        .connect(Platform::Telegram, bad, Setup::default())
        .unwrap_err();
    assert!(e.contains("accept the token") && !e.contains("WRONG"));
    assert!(!dir.path().join("secrets").exists() && !b.any());
}

/// What someone says to the bot; its file is `docs/<id>` there.
fn speaks(f: &Fake, from: i64, id: &str, more: Value) {
    let mut m = json!({ "voice": { "file_id": id, "duration": 4 } });
    for (k, v) in more.as_object().unwrap() {
        m[k] = v.clone();
    }
    f.push(from, m);
}

/// Every recording says what its file's name does.
fn hears_names(w: &Window, seen: Arc<Mutex<Vec<PathBuf>>>) {
    *w.hears.lock().unwrap() = Arc::new(move |p| {
        seen.lock().unwrap().push(p.to_path_buf());
        let t = std::fs::read_to_string(p).unwrap();
        Ok(t.strip_prefix("bytes of docs/").unwrap().replace('_', " "))
    });
}

#[test]
fn a_voice_message_reaches_the_agent_as_words() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let _b = connected(dir.path(), &f, &w);
    let seen: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    hears_names(&w, seen.clone());
    speaks(&f, 7, "fix_the_login", json!({}));
    until("the answer", || {
        (f.heard("Answer to: Voice message: fix the login") == 1).then_some(())
    });
    // Said back before the agent's answer, and the recording is not kept.
    assert_eq!(f.texts()[0], "I heard: \u{201c}fix the login\u{201d}");
    until("the file to go", || {
        (!seen.lock().unwrap()[0].exists()).then_some(())
    });
    speaks(&f, 7, "in_red", json!({ "caption": "the **title**" }));
    let other = json!({ "forward_origin": { "type": "user" } });
    speaks(&f, 7, "@/etc/passwd_is_mine", other);
    speaks(&f, 7, "start_over", json!({ "caption": "/new" }));
    until("all", || (prompts(&w).len() == 4).then_some(()));
    assert_eq!(
        prompts(&w)[1..],
        [
            "the **title**\n\nVoice message: in red",
            "A voice message I was sent, forwarded to you as it is:\n\n> \u{200b}@/etc/passwd is mine",
            "Voice message: start over",
        ]
    );
    let world = w.w.lock().unwrap();
    assert!(world.got.iter().all(|g| g.2.is_empty()));
    assert_eq!(world.chats.len(), 2);
}

#[test]
fn what_is_sent_after_a_voice_message_waits_for_it_and_others_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    b.set_up(Platform::Telegram, |s| {
        s.people.push(Person {
            id: "9".into(),
            ..Person::default()
        })
    })
    .unwrap();
    let go: Arc<AtomicBool> = Arc::default();
    let (at, started) = (go.clone(), Arc::new(AtomicBool::new(false)));
    let begun = started.clone();
    *w.hears.lock().unwrap() = Arc::new(move |_| {
        begun.store(true, Ordering::SeqCst);
        while !at.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok("first".into())
    });
    speaks(&f, 7, "a", json!({}));
    f.says(7, "second");
    until("it to be listened to", || {
        started.load(Ordering::SeqCst).then_some(())
    });
    // Someone else, also with a file, and a command that is answered at once.
    f.says(9, "meanwhile");
    f.push(9, json!({ "document": { "file_id": "x.txt" } }));
    f.says(7, "/help");
    until("the others", || {
        (prompts(&w).len() == 2 && f.heard("Write a message") == 1).then_some(())
    });
    settle();
    assert_eq!(prompts(&w)[0], "meanwhile");
    assert_eq!(prompts(&w).len(), 2);
    go.store(true, Ordering::SeqCst);
    until("the rest", || {
        (f.heard("Answer to: second") == 1).then_some(())
    });
    assert_eq!(prompts(&w)[2..], ["Voice message: first", "second"]);
}

#[test]
fn a_voice_answers_a_question_but_is_no_command_and_allows_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    b.set_up(Platform::Telegram, |s| s.approvals = Approvals::All)
        .unwrap();
    hears_names(&w, Arc::default());
    w.w.lock().unwrap().answers = false;
    speaks(&f, 7, "/stop", json!({}));
    until("words", || (prompts(&w).len() == 1).then_some(()));
    // Not the agent's command either.
    assert_eq!(prompts(&w), ["Voice message: /stop"]);
    assert_eq!(w.w.lock().unwrap().stopped, 0);
    w.w.lock().unwrap().only().ask("rm -rf dist");
    until("the request", || {
        (f.heard("rm -rf dist") == 1).then_some(())
    });
    speaks(&f, 7, "Allow", json!({}));
    until("words again", || (prompts(&w).len() == 2).then_some(()));
    settle();
    let waits = |w: &Window| {
        let mut w = w.w.lock().unwrap();
        w.only().items.iter().any(|i| {
            matches!(i, beekumi_chat::ChatItem::Tool(t)
                if t.approval.as_ref().unwrap().decided.is_none())
        })
    };
    assert!(waits(&w));
    // An option by its name or number, or words of one's own.
    for (said, answer) in [
        ("tabs.", "Tabs"),
        ("2.", "Spaces"),
        ("/ask_Bob.", "Voice message: /ask Bob."),
    ] {
        let n = w.w.lock().unwrap().answered.len();
        w.w.lock().unwrap().only().end("So:");
        f.says(7, "go on");
        until("the next turn", || {
            (prompts(&w).last().unwrap() == "go on" && w.w.lock().unwrap().only().busy)
                .then_some(())
        });
        let q = format!("Tabs or spaces, {n}?");
        w.w.lock()
            .unwrap()
            .only()
            .question(&q, &["Tabs", "Spaces"], false);
        until("the question", || (f.heard(&q) == 1).then_some(()));
        speaks(&f, 7, said, json!({}));
        until("the answer", || {
            let w = w.w.lock().unwrap();
            (w.answered.len() == n + 1).then_some(())
        });
        let world = w.w.lock().unwrap();
        assert_eq!(world.answered[n], [(q, answer.to_string())]);
    }
}

#[test]
fn a_voice_message_that_cannot_be_heard_is_said_and_not_passed_on() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let _b = connected(dir.path(), &f, &w);
    let all = [
        (
            Err(Unheard::NoModel),
            "speech model isn\u{2019}t on the computer",
        ),
        (Err(Unheard::Processor), "AVX2"),
        (Err(Unheard::TooLong), "longer than 5 minutes"),
        (Err(Unheard::Damaged), "can\u{2019}t be played"),
        (Err(Unheard::Silent), "no speech"),
        (Ok("  ".to_string()), "no speech"),
        (Err(Unheard::Failed("why".into())), "into text (why)"),
    ];
    for (i, (what, said)) in all.into_iter().enumerate() {
        *w.hears.lock().unwrap() = Arc::new(move |_| what.clone());
        speaks(&f, 7, "x", json!({ "caption": "do this" }));
        until(said, || (f.texts().len() == i + 1).then_some(()));
        let text = f.texts()[i].clone();
        assert!(
            text.starts_with("The voice message was not sent to the agent: ")
                && text.contains(said)
                && text.ends_with("wasn\u{2019}t sent either: \u{201c}do this\u{201d}"),
            "{text}"
        );
    }
    // By its length: not even fetched.
    *w.hears.lock().unwrap() = Arc::new(|_| panic!("asked"));
    f.push(7, json!({ "voice": { "file_id": "x", "duration": 301 } }));
    until("too long", || {
        (f.heard("longer than 5 minutes") == 2).then_some(())
    });
    // Music stays a file.
    f.push(
        7,
        json!({ "audio": { "file_id": "song", "file_name": "a.mp3" } }),
    );
    until("the song", || (prompts(&w).len() == 1).then_some(()));
    assert!(prompts(&w)[0].contains("The attached file a.mp3"));
}

#[test]
fn a_voice_message_is_heard_after_a_restart_but_not_tried_for_ever() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let b = connected(dir.path(), &f, &w);
    let asked: Arc<AtomicUsize> = Arc::default();
    let n = asked.clone();
    *w.hears.lock().unwrap() = Arc::new(move |_| {
        n.fetch_add(1, Ordering::SeqCst);
        Err(Unheard::NotNow)
    });
    speaks(&f, 7, "hello", json!({}));
    until("asked twice", || {
        (asked.load(Ordering::SeqCst) >= 2).then_some(())
    });
    drop(b);
    settle();
    let file = dir.path().join("bots/telegram.json");
    let book = std::fs::read_to_string(&file).unwrap();
    let b = bots(dir.path(), &f.base);
    hears_names(&w, Arc::default());
    start(&b, &w);
    until("the answer", || {
        (f.heard("Answer to: Voice message: hello") == 1).then_some(())
    });
    drop(b);
    settle();
    // As it is on disk when Beekumi goes down with it for the third time.
    let mut v: Value = serde_json::from_str(&book).unwrap();
    assert_eq!(v["inbox"][0]["files"][0]["tries"], 0);
    v["inbox"][0]["files"][0]["tries"] = json!(2);
    v["inbox"][0]["files"][0]["trying"] = json!(true);
    std::fs::write(&file, v.to_string()).unwrap();
    *w.hears.lock().unwrap() = Arc::new(|_| panic!("tried again"));
    let b = bots(dir.path(), &f.base);
    start(&b, &w);
    until("given up", || {
        (f.heard("can\u{2019}t be played") == 1).then_some(())
    });
    assert_eq!(prompts(&w).len(), 1);
    drop(b);
}

/// Listening takes until `go`, and gives `said`. The second one: it has begun.
fn hears_late(w: &Window, said: &str) -> (Arc<AtomicBool>, Arc<AtomicBool>) {
    let (go, begun): (Arc<AtomicBool>, Arc<AtomicBool>) = Default::default();
    let (at, b, said) = (go.clone(), begun.clone(), said.to_string());
    *w.hears.lock().unwrap() = Arc::new(move |_| {
        b.store(true, Ordering::SeqCst);
        while !at.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(said.clone())
    });
    (go, begun)
}

/// The recordings kept on disk.
fn recordings(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("bots/files/telegram")).map_or(0, |d| d.count())
}

#[test]
fn a_voice_never_answers_a_question_that_allows_a_tool() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let _b = connected(dir.path(), &f, &w);
    hears_names(&w, Arc::default());
    w.w.lock().unwrap().answers = false;
    f.says(7, "go");
    until("the agent", || (prompts(&w).len() == 1).then_some(()));
    let options = ["Allow once", "Allow twice"];
    (w.w.lock().unwrap().only()).question("Run rm -rf dist?", &options, true);
    until("the question", || {
        (f.heard("rm -rf dist") == 1).then_some(())
    });
    for (i, said) in ["1.", "Allow_once.", "/compact"].into_iter().enumerate() {
        speaks(&f, 7, said, json!({}));
        until("a message", || (prompts(&w).len() == i + 2).then_some(()));
    }
    assert_eq!(
        prompts(&w)[1..],
        [
            "Voice message: 1.",
            "Voice message: Allow once.",
            "Voice message: /compact"
        ]
    );
    assert!(w.w.lock().unwrap().answered.is_empty());
    // Its buttons do.
    let button = f.s.lock().unwrap().buttons[1].clone();
    f.press(7, &button);
    until("the answer", || {
        (w.w.lock().unwrap().answered.len() == 1).then_some(())
    });
    let w = w.w.lock().unwrap();
    assert_eq!(w.answered[0][0].1, "Allow twice");
}

#[test]
fn a_voice_never_answers_a_question_asked_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let _b = connected(dir.path(), &f, &w);
    w.w.lock().unwrap().answers = false;
    f.says(7, "go");
    until("the agent", || (prompts(&w).len() == 1).then_some(()));
    // Sent with no question there, then with another one there.
    for (i, first) in [None, Some("Delete it?")].into_iter().enumerate() {
        if let Some(q) = first {
            (w.w.lock().unwrap().only()).question(q, &["Yes", "No"], false);
            until("the first question", || (f.heard(q) == 1).then_some(()));
        }
        let (go, begun) = hears_late(&w, "Yes.");
        speaks(&f, 7, "x", json!({}));
        until("listening", || begun.load(Ordering::SeqCst).then_some(()));
        let newer = format!("Push it, {i}?");
        {
            let mut w = w.w.lock().unwrap();
            w.only().end("So:");
            w.only().user("from the window");
            w.only().question(&newer, &["Yes", "No"], false);
        }
        until("the newer one", || (f.heard(&newer) == 1).then_some(()));
        go.store(true, Ordering::SeqCst);
        until("a message", || (prompts(&w).len() == i + 2).then_some(()));
        assert_eq!(prompts(&w)[i + 1], "Voice message: Yes.");
        assert!(w.w.lock().unwrap().answered.is_empty());
        w.w.lock().unwrap().only().end("Well.");
        w.w.lock().unwrap().only().user("on");
    }
}

#[test]
fn closing_beekumi_while_it_listens_is_not_held_against_the_recording() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let file = dir.path().join("bots/telegram.json");
    let note = || {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        v["inbox"][0]["files"][0].clone()
    };
    let mut b = connected(dir.path(), &f, &w);
    let (_go, mut begun) = hears_late(&w, "never");
    speaks(&f, 7, "hello", json!({}));
    for i in 0..4 {
        until("listening", || begun.load(Ordering::SeqCst).then_some(()));
        let n = note();
        assert_eq!((&n["trying"], &n["tries"]), (&json!(true), &json!(0)));
        // As the app does it.
        b.leave();
        assert_eq!(note()["trying"], false);
        drop(b);
        match i {
            3 => hears_names(&w, Arc::default()),
            _ => begun = hears_late(&w, "never").1,
        }
        b = bots(dir.path(), &f.base);
        start(&b, &w);
    }
    until("the answer", || {
        (f.heard("Answer to: Voice message: hello") == 1).then_some(())
    });
}

#[test]
fn stop_leaves_no_recording_behind() {
    let dir = tempfile::tempdir().unwrap();
    let (f, w) = (fake(), window("/"));
    let _b = connected(dir.path(), &f, &w);
    let (go, begun) = hears_late(&w, "never");
    for id in ["a", "b"] {
        speaks(&f, 7, id, json!({}));
    }
    until("both", || {
        (recordings(dir.path()) == 2 && begun.load(Ordering::SeqCst)).then_some(())
    });
    f.says(7, "/stop");
    until("stopped", || {
        (f.heard("were not sent: 2") == 1).then_some(())
    });
    assert_eq!(recordings(dir.path()), 0);
    go.store(true, Ordering::SeqCst);
    settle();
    assert!(prompts(&w).is_empty() && f.heard("I heard") == 0);
}
