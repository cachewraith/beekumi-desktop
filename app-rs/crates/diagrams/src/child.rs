//! The process that draws (#309): the app started again with [`CHILD_ARG`], which reads one
//! request after another on its stdin and writes each picture to its stdout. It starts with the
//! first diagram and ends when none came for a while. A panic, a stack that overflows, memory
//! without end or an endless loop end that process, never the app: the picture that did it is
//! refused, and the next one gets a new process.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use crate::fonts::Fonts;
use crate::{Drawn, Kit, Refusal, Request};

/// The hidden command: `beekumi diagram-draw`.
pub const CHILD_ARG: &str = "diagram-draw";
/// The longest one picture may take; the first of a process also lists the system's fonts.
const LIMIT: Duration = Duration::from_secs(4);
/// How long the process waits for another diagram.
const IDLE: Duration = Duration::from_secs(20);
/// The most a request holds, and the most that comes back: 16M pixels of 4 bytes, and some.
const REQUEST_MAX: u32 = 1024 * 1024;
const DRAWN_MAX: u32 = 72 * 1024 * 1024;
const STACK: usize = 16 * 1024 * 1024;
/// The memory the child may take for itself (Unix).
#[cfg(unix)]
const MEMORY: u64 = 1024 * 1024 * 1024;

/// All the child does: nothing of the app is started. Ends the process with what this returns.
pub fn child_main(kit: Kit) -> i32 {
    limit_self();
    // The same stack on every system: Windows gives a main thread 1 MB.
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || serve(kit))
        .ok()
        .and_then(|serving| serving.join().ok())
        .unwrap_or(1)
}

fn serve(kit: Kit) -> i32 {
    let fonts = Arc::new(Fonts::new(kit.fonts));
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    // The app ends a child that is too slow. If the app is gone, nobody would.
    let (busy, watched) = mpsc::channel::<bool>();
    std::thread::spawn(move || loop {
        match watched.recv() {
            Ok(true) => match watched.recv_timeout(LIMIT * 2) {
                Ok(_) => {}
                Err(_) => std::process::exit(3),
            },
            Ok(false) => {}
            Err(_) => return,
        }
    });
    while let Ok(sent) = read_frame(&mut input, REQUEST_MAX) {
        let _ = busy.send(true);
        let drawn = match serde_json::from_slice::<Request>(&sent) {
            Ok(request) => {
                let draw = || crate::draw(&request, &fonts, kit.icon);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(draw))
                    .unwrap_or(Err(Refusal::Wrong))
            }
            Err(_) => Err(Refusal::Wrong),
        };
        let _ = busy.send(false);
        if write_drawn(&mut output, &drawn).is_err() {
            return 1;
        }
    }
    0
}

/// A ceiling on its own memory, and no core dump of a source that crashed it. Only Linux holds
/// it to the ceiling: macOS takes the call but counts little of what is allocated as data, and
/// Windows has no such call. There it is the limits on the source, its nodes and the picture's
/// size, and the 4 seconds after which the app ends it.
fn limit_self() {
    #[cfg(unix)]
    {
        use rustix::process::{setrlimit, Resource, Rlimit};
        let both = |v| Rlimit {
            current: Some(v),
            maximum: Some(v),
        };
        // Data, not the address space: that one counts every library the app links.
        let _ = setrlimit(Resource::Data, both(MEMORY));
        let _ = setrlimit(Resource::Core, both(0));
    }
}

fn write_frame(to: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    to.write_all(&(bytes.len() as u32).to_le_bytes())?;
    to.write_all(bytes)
}

fn read_frame(from: &mut impl Read, max: u32) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    from.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if len > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Grows with what comes, not with what was announced.
    let mut bytes = vec![];
    from.take(u64::from(len)).read_to_end(&mut bytes)?;
    if bytes.len() as u32 != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

fn write_drawn(to: &mut impl Write, drawn: &Result<Drawn, Refusal>) -> io::Result<()> {
    write_frame(to, &serde_json::to_vec(drawn)?)?;
    if let Ok(drawn) = drawn {
        write_frame(to, &drawn.bytes)?;
    }
    to.flush()
}

/// What the child sent. It ran someone else's source, so it is believed only as far as it adds up.
fn read_drawn(from: &mut impl Read) -> io::Result<Result<Drawn, Refusal>> {
    let head = read_frame(from, REQUEST_MAX)?;
    let mut drawn: Drawn = match serde_json::from_slice(&head)? {
        Ok(drawn) => drawn,
        Err(refusal) => return Ok(Err(refusal)),
    };
    drawn.bytes = read_frame(from, DRAWN_MAX)?;
    let (w, h) = drawn.pixels;
    let size = |v: f32| v.is_finite() && v > 0. && v < 100_000.;
    let whole = w == 0
        || drawn.bytes.starts_with(b"\x89PNG")
        || (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            == Some(drawn.bytes.len());
    if !whole || !size(drawn.width) || !size(drawn.height) || !drawn.smallest.is_finite() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Ok(drawn))
}

type Done = Box<dyn FnOnce(Result<Drawn, Refusal>) + Send>;

/// The app's end: takes requests on any thread and draws them one after another. Its own thread
/// and the process start with the first.
#[derive(Clone)]
pub struct Painter(Sender<(Request, Done)>);

impl Painter {
    /// `program`: the app itself.
    pub fn new(program: PathBuf) -> Self {
        Self::with(
            move || beekumi_process::alone(&program, CHILD_ARG),
            LIMIT,
            IDLE,
        )
    }

    fn with(
        command: impl Fn() -> Command + Send + 'static,
        limit: Duration,
        idle: Duration,
    ) -> Self {
        let (ask, asked) = mpsc::channel::<(Request, Done)>();
        std::thread::spawn(move || {
            let mut running: Option<Running> = None;
            loop {
                // With no process there is nothing to end: wait as long as it takes.
                let next = match &running {
                    Some(_) => asked.recv_timeout(idle),
                    None => asked.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                let (request, done) = match next {
                    Ok(next) => next,
                    Err(RecvTimeoutError::Timeout) => {
                        running = None;
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                if running.is_none() {
                    running = Running::start(command()).ok();
                }
                let Some(child) = &running else {
                    done(Err(Refusal::NoPainter));
                    continue;
                };
                let drawn = child.draw(&request, limit);
                if drawn.is_none() {
                    running = None;
                }
                done(drawn.unwrap_or(Err(Refusal::Stopped)));
            }
        });
        Painter(ask)
    }

    /// Draws `request`; `done` gets the picture on the painter's thread.
    pub fn draw(
        &self,
        request: Request,
        done: impl FnOnce(Result<Drawn, Refusal>) + Send + 'static,
    ) {
        if let Err(mpsc::SendError((_, done))) = self.0.send((request, Box::new(done))) {
            done(Err(Refusal::NoPainter));
        }
    }
}

/// A child and the two threads at its pipes, so nothing here waits for it longer than allowed.
struct Running {
    child: Child,
    requests: Sender<Vec<u8>>,
    drawn: Receiver<Result<Drawn, Refusal>>,
}

impl Running {
    fn start(mut command: Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let (requests, to_write) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let Some(mut pipe) = stdin else { return };
            for request in to_write {
                let sent = write_frame(&mut pipe, &request).and_then(|()| pipe.flush());
                if sent.is_err() {
                    return;
                }
            }
        });
        let (send, drawn) = mpsc::channel();
        std::thread::spawn(move || {
            let Some(mut pipe) = stdout else { return };
            while let Ok(drawn) = read_drawn(&mut pipe) {
                if send.send(drawn).is_err() {
                    return;
                }
            }
        });
        Ok(Running {
            child,
            requests,
            drawn,
        })
    }

    /// None: it crashed, was too slow or sent rubbish, and is to be ended.
    fn draw(&self, request: &Request, limit: Duration) -> Option<Result<Drawn, Refusal>> {
        self.requests.send(serde_json::to_vec(request).ok()?).ok()?;
        self.drawn.recv_timeout(limit).ok()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, Look, Want};

    fn request() -> Request {
        Request {
            kind: Kind::Flowchart,
            code: "flowchart TD".into(),
            look: Look::default(),
            room: 0,
            want: Want::Pixels(1.),
        }
    }

    #[test]
    fn what_the_child_says_comes_back_as_it_was() {
        let good = Drawn {
            width: 2.,
            height: 1.,
            pixels: (2, 1),
            words: "a, b".into(),
            bytes: vec![9; 8],
            ..Default::default()
        };
        for drawn in [Ok(good.clone()), Err(Refusal::TooBig)] {
            let mut sent = vec![];
            write_drawn(&mut sent, &drawn).unwrap();
            assert_eq!(read_drawn(&mut sent.as_slice()).unwrap(), drawn);
        }
        // Fewer pixels than it says, no size, and a frame that never ends.
        for bad in [
            Drawn {
                pixels: (3, 1),
                ..good.clone()
            },
            Drawn {
                width: 0.,
                ..good.clone()
            },
        ] {
            let mut sent = vec![];
            write_drawn(&mut sent, &Ok(bad)).unwrap();
            assert!(read_drawn(&mut sent.as_slice()).is_err());
        }
        assert!(read_drawn(&mut [255u8; 9].as_slice()).is_err());
        assert!(read_drawn(&mut [9u8, 0, 0, 0, 1].as_slice()).is_err());
    }

    /// A child that hangs, crashes, prints rubbish or prints for ever.
    #[cfg(unix)]
    #[test]
    fn a_child_gone_wrong_is_ended_and_the_next_picture_gets_a_new_one() {
        let tmp = tempfile::tempdir().unwrap();
        for does in [
            "exec sleep 30",
            "while :; do :; done",
            "kill -SEGV $$",
            "echo rubbish that is long enough",
            "exec cat /dev/zero",
            "exec >&-; exec sleep 30",
        ] {
            let pids = tmp.path().join("pids");
            let _ = std::fs::remove_file(&pids);
            let file = pids.clone();
            let command = move || {
                let mut sh = Command::new("sh");
                sh.arg("-c")
                    .arg(format!("ulimit -c 0; echo $$ >> \"$0\"; {does}"))
                    .arg(&file);
                sh
            };
            let painter = Painter::with(command, Duration::from_millis(400), IDLE);
            for _ in 0..2 {
                let (send, got) = mpsc::channel();
                painter.draw(request(), move |d| send.send(d).unwrap());
                let got = got.recv_timeout(Duration::from_secs(3)).unwrap();
                assert_eq!(got, Err(Refusal::Stopped), "{does}");
            }
            drop(painter);
            let pids = std::fs::read_to_string(&pids).unwrap();
            assert_eq!(pids.lines().count(), 2, "{does}");
            for pid in pids.lines() {
                let alive = Command::new("kill")
                    .args(["-0", pid])
                    .stderr(Stdio::null())
                    .status()
                    .unwrap();
                assert!(!alive.success(), "{does}: {pid} is still there");
            }
        }
    }

    #[test]
    fn a_child_that_cannot_start_is_said() {
        let tmp = tempfile::tempdir().unwrap();
        let gone = tmp.path().join("no such program");
        let painter = Painter::new(gone);
        let (send, got) = mpsc::channel();
        painter.draw(request(), move |d| send.send(d).unwrap());
        assert_eq!(got.recv().unwrap(), Err(Refusal::NoPainter));
    }

    /// One nobody asks anything of any more goes away by itself.
    #[cfg(unix)]
    #[test]
    fn an_idle_child_is_ended() {
        let tmp = tempfile::tempdir().unwrap();
        let pid = tmp.path().join("pid");
        let refusal = serde_json::to_vec(&Err::<Drawn, _>(Refusal::Wrong)).unwrap();
        let answer = tmp.path().join("answer");
        let mut frame = vec![];
        write_frame(&mut frame, &refusal).unwrap();
        std::fs::write(&answer, frame).unwrap();
        let (file, said) = (pid.clone(), answer.clone());
        let command = move || {
            let mut sh = Command::new("sh");
            sh.arg("-c")
                .arg("echo $$ > \"$0\"; cat \"$1\"; exec sleep 30")
                .args([&file, &said]);
            sh
        };
        let painter = Painter::with(command, Duration::from_secs(2), Duration::from_millis(100));
        let (send, got) = mpsc::channel();
        painter.draw(request(), move |d| send.send(d).unwrap());
        assert_eq!(got.recv().unwrap(), Err(Refusal::Wrong));
        std::thread::sleep(Duration::from_millis(600));
        let id = std::fs::read_to_string(&pid).unwrap();
        let alive = Command::new("kill")
            .args(["-0", id.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!alive.success());
    }
}
