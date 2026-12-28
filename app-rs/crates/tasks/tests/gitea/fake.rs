//! A small Gitea in this process: real HTTP on 127.0.0.1, canned answers in the shapes a real
//! 28.5.0 gave, lists in pages with `X-Total-Count`, and everything it was asked written down.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

pub const TOKEN: &str = "4f1c0ffee0123456789abcdef0123456789abcde";

/// What the lists in objects are called.
const LISTS: [&str; 3] = ["statuses", "jobs", "workflow_runs"];

#[derive(Clone, Debug)]
pub struct Asked {
    pub verb: String,
    /// Path and query as they came, with the server's own path before them.
    pub path: String,
    pub auth: Option<String>,
    pub body: Value,
}

#[derive(Default)]
struct State {
    routes: HashMap<String, (u16, Value)>,
    texts: HashMap<String, String>,
    redirect: Option<String>,
    asked: Vec<Asked>,
}

#[derive(Clone)]
pub struct Fake {
    /// `http://127.0.0.1:port/path`.
    pub base: String,
    pub under: String,
    state: Arc<Mutex<State>>,
}

impl Fake {
    /// A server under `under` (`/git`, or '' for the root).
    pub fn new(under: &str) -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Fake {
            base: format!("http://{}{under}", l.local_addr().unwrap()),
            under: under.into(),
            state: Arc::default(),
        };
        fake.json("GET /version", json!({"version": "28.5.0"}));
        fake.json("GET /user", json!({"id": 1, "login": "boss"}));
        fake.json("GET /repos/search", json!({"ok": true, "data": []}));
        fake.json("GET /repos/issues/search", json!([]));
        let me = fake.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let me = me.clone();
                std::thread::spawn(move || me.talk(s));
            }
        });
        fake
    }

    /// What `verb path` (under `/api/v1`, without the query) answers from now on.
    pub fn answer(&self, what: &str, status: u16, body: Value) -> &Fake {
        let mut s = self.state.lock().unwrap();
        s.routes.insert(what.into(), (status, body));
        self
    }

    pub fn json(&self, what: &str, body: Value) -> &Fake {
        self.answer(what, 200, body)
    }

    pub fn text(&self, what: &str, body: &str) -> &Fake {
        let mut s = self.state.lock().unwrap();
        s.texts.insert(what.into(), body.into());
        self
    }

    /// Every request is sent on to `to` from now on.
    pub fn redirects(&self, to: &str) {
        self.state.lock().unwrap().redirect = Some(to.into());
    }

    pub fn asked(&self) -> Vec<Asked> {
        self.state.lock().unwrap().asked.clone()
    }

    /// The requests as `GET /version`, without the server's path and `/api/v1`.
    pub fn log(&self) -> Vec<String> {
        let api = format!("{}/api/v1", self.under);
        let short = |a: &Asked| format!("{} {}", a.verb, a.path.replacen(&api, "", 1));
        self.asked().iter().map(short).collect()
    }

    pub fn forget(&self) {
        self.state.lock().unwrap().asked.clear();
    }

    /// `host:port` of the address.
    pub fn at(&self) -> &str {
        let at = self.base.split_once("://").unwrap().1;
        at.split('/').next().unwrap()
    }

    fn talk(&self, s: TcpStream) {
        let mut read = BufReader::new(s.try_clone().unwrap());
        let mut write = s;
        loop {
            let mut first = String::new();
            if read.read_line(&mut first).unwrap_or(0) == 0 {
                return;
            }
            let mut parts = first.split_whitespace();
            let (verb, path) = (
                parts.next().unwrap_or("").to_string(),
                parts.next().unwrap_or("").to_string(),
            );
            let (mut auth, mut len) = (None, 0);
            loop {
                let mut h = String::new();
                if read.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                    break;
                }
                let (k, v) = h.split_once(':').unwrap();
                match k.to_ascii_lowercase().as_str() {
                    "authorization" => auth = Some(v.trim().to_string()),
                    "content-length" => len = v.trim().parse().unwrap(),
                    _ => {}
                }
            }
            let mut body = vec![0; len];
            read.read_exact(&mut body).unwrap();
            let asked = Asked {
                verb,
                path,
                auth,
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            };
            let out = self.reply(&asked);
            self.state.lock().unwrap().asked.push(asked);
            if write.write_all(out.as_bytes()).is_err() {
                return;
            }
        }
    }

    fn reply(&self, a: &Asked) -> String {
        let http = |status: u16, more: &str, body: &str| {
            format!(
                "HTTP/1.1 {status} X\r\ndate: Mon, 28 Dec 2026 04:00:00 GMT\r\n{more}content-length: {}\r\n\r\n{body}",
                body.len()
            )
        };
        let s = self.state.lock().unwrap();
        if let Some(to) = &s.redirect {
            return http(302, &format!("location: {to}{}\r\n", a.path), "");
        }
        let no = |status: u16, m: &str| http(status, "", &json!({ "message": m }).to_string());
        let (path, query) = a.path.split_once('?').unwrap_or((&a.path, ""));
        let Some(path) = path.strip_prefix(&format!("{}/api/v1", self.under)) else {
            return http(404, "", "<html>not found</html>");
        };
        let key = format!("{} {path}", a.verb);
        // The version is for everyone; a wrong token isn't.
        match a.auth.as_deref() {
            Some(t) if t == format!("token {TOKEN}") => {}
            None if key == "GET /version" => {}
            _ => return no(401, "invalid username, password or token"),
        }
        if let Some(t) = s.texts.get(&key) {
            return http(200, "content-type: text/plain\r\n", t);
        }
        let Some((status, body)) = s.routes.get(&key) else {
            return no(404, "The target couldn't be found.");
        };
        let of = |k: &str| {
            let found = query
                .split('&')
                .find_map(|p| p.strip_prefix(k)?.strip_prefix('='));
            found.and_then(|v| v.parse::<usize>().ok())
        };
        match body {
            Value::Array(rows) => {
                // Like a server whose admin allows less than asked for.
                let limit = of("limit").unwrap_or(30).min(20);
                let from = of("page").unwrap_or(1).saturating_sub(1) * limit;
                let page: Vec<&Value> = rows.iter().skip(from).take(limit).collect();
                let page = if query.contains("page=") {
                    json!(page)
                } else {
                    json!(rows)
                };
                // A timeline counts the page only.
                let all = if path.ends_with("/timeline") {
                    page.as_array().map_or(0, Vec::len)
                } else {
                    rows.len()
                };
                let more = format!("x-total-count: {all}\r\n");
                http(*status, &more, &page.to_string())
            }
            // A commit's checks, a run's jobs: the list in an object whose own count is the page's.
            Value::Object(o) if query.contains("page=") => {
                let mut o = o.clone();
                let mut more = String::new();
                if let Some(Value::Array(rows)) = LISTS.iter().find_map(|k| o.get(*k)) {
                    let limit = of("limit").unwrap_or(30).min(20);
                    let from = of("page").unwrap_or(1).saturating_sub(1) * limit;
                    more = format!("x-total-count: {}\r\n", rows.len());
                    let all = rows.iter().enumerate().map(|(n, row)| {
                        let mut row = row.clone();
                        // Every commit counts its own checks from 1.
                        if path.ends_with("/status") {
                            row["id"] = json!(n + 1);
                        }
                        row
                    });
                    let page: Vec<Value> = all.skip(from).take(limit).collect();
                    o.insert("total_count".into(), json!(page.len()));
                    let key = LISTS.iter().find(|k| o.contains_key(**k)).unwrap();
                    o.insert((*key).into(), json!(page));
                }
                http(*status, &more, &Value::Object(o).to_string())
            }
            Value::Null => http(*status, "", ""),
            body => http(*status, "", &body.to_string()),
        }
    }
}
