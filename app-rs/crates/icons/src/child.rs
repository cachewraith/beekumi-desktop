//! An icon file from outside is read in a process of its own (#295): the app started again with
//! [`CHILD_ARG`], the file on its stdin and the finished PNGs on its stdout. However much a file
//! asks of a parser, what hangs, crashes or fills memory is that process, which is ended after
//! [`LIMIT`]. What it sends back is checked before it is kept (`own.rs`).

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::own::{checked, ImportError, Pngs, FILE_MAX};

/// The hidden command: `beekumi icon-render`.
pub const CHILD_ARG: &str = "icon-render";
const LIMIT: Duration = Duration::from_secs(5);
/// The most the child may send: two 512×512 PNGs, however badly they pack.
const SENT_MAX: u64 = 4 * 1024 * 1024;
/// The memory the child may take for itself (Unix).
#[cfg(unix)]
const MEMORY: u64 = 1024 * 1024 * 1024;

/// What a refusal is on the wire; 0 is a picture.
const REFUSALS: [ImportError; 4] = [
    ImportError::FileTooBig,
    ImportError::PictureTooBig,
    ImportError::NotAnIcon,
    ImportError::TooComplex,
];

/// All the child does: nothing of the app is started. Ends the process with what this returns.
pub fn child_main() -> i32 {
    limit_self();
    let mut bytes = vec![];
    let read = std::io::stdin().take(FILE_MAX + 1).read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > FILE_MAX {
        return 1;
    }
    let out = encode(checked(&bytes));
    let mut stdout = std::io::stdout();
    i32::from(
        stdout
            .write_all(&out)
            .and_then(|()| stdout.flush())
            .is_err(),
    )
}

/// A ceiling on its own memory, and no core dump of a file that crashed it. Windows has
/// neither here: there the limits in `svg.rs` and the time limit hold it.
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

fn encode(done: Result<Pngs, ImportError>) -> Vec<u8> {
    match done {
        Ok((picture, inked)) => {
            let mut out = vec![0];
            for png in [picture, inked.unwrap_or_default()] {
                out.extend((png.len() as u32).to_le_bytes());
                out.extend(png);
            }
            out
        }
        Err(e) => {
            let at = REFUSALS.iter().position(|r| *r == e).unwrap_or(2);
            vec![at as u8 + 1]
        }
    }
}

fn decode(sent: &[u8]) -> Result<Pngs, ImportError> {
    let rubbish = || ImportError::NotAnIcon;
    let (&status, mut rest) = sent.split_first().ok_or_else(rubbish)?;
    if status != 0 {
        return Err(REFUSALS
            .get(status as usize - 1)
            .copied()
            .unwrap_or(ImportError::NotAnIcon));
    }
    let mut next = || {
        let (len, after) = rest.split_first_chunk::<4>().ok_or_else(rubbish)?;
        let (png, after) = after
            .split_at_checked(u32::from_le_bytes(*len) as usize)
            .ok_or_else(rubbish)?;
        rest = after;
        Ok::<_, ImportError>(png.to_vec())
    };
    let (picture, inked) = (next()?, next()?);
    Ok((picture, Some(inked).filter(|p| !p.is_empty())))
}

/// `program` as the child: the one argument, and only the variables that say where the fonts
/// and libraries are.
pub(crate) fn command(program: &Path) -> Command {
    let mut cmd = beekumi_process::background(program);
    cmd.arg(CHILD_ARG).env_clear();
    for name in [
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "SystemRoot",
        "windir",
        "XDG_DATA_HOME",
        "LD_LIBRARY_PATH",
    ] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd
}

/// Runs the child over `bytes`. One that is too slow, sends too much, crashes or sends what
/// can't be read is ended, and the file is no icon. Never leaves it running.
pub(crate) fn run(mut cmd: Command, bytes: Vec<u8>, limit: Duration) -> Result<Pngs, ImportError> {
    let end = Instant::now() + limit;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ImportError::NotAnIcon)?;
    // Both pipes on threads of their own, so neither side waits for the other.
    let stdin = child.stdin.take();
    std::thread::spawn(move || stdin.map(|mut pipe| pipe.write_all(&bytes)));
    let stdout = child.stdout.take();
    let (send, received) = mpsc::channel();
    std::thread::spawn(move || {
        let mut sent = vec![];
        let read = stdout.map(|pipe| pipe.take(SENT_MAX + 1).read_to_end(&mut sent));
        let _ = send.send(matches!(read, Some(Ok(_))).then_some(sent));
    });
    let sent = received
        .recv_timeout(limit)
        .ok()
        .flatten()
        .filter(|s| s.len() as u64 <= SENT_MAX);
    let mut ended = None;
    while sent.is_some() && ended.is_none() && Instant::now() < end {
        ended = child.try_wait().ok().flatten();
        if ended.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if ended.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    match (sent, ended) {
        (Some(sent), Some(status)) if status.success() => decode(&sent),
        _ => Err(ImportError::NotAnIcon),
    }
}

/// [`run`] with the app's own limit.
pub(crate) fn render(program: &Path, bytes: Vec<u8>) -> Result<Pngs, ImportError> {
    run(command(program), bytes, LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_child_says_comes_back_as_it_was() {
        for done in [
            Ok((vec![1, 2], None)),
            Ok((vec![1], Some(vec![2, 3]))),
            Err(ImportError::TooComplex),
            Err(ImportError::PictureTooBig),
        ] {
            assert_eq!(decode(&encode(done.clone())), done);
        }
        for rubbish in [&[][..], &[0], &[0, 9, 0, 0, 0, 1], &[200]] {
            assert_eq!(decode(rubbish), Err(ImportError::NotAnIcon));
        }
    }

    #[test]
    fn the_child_gets_one_argument_and_a_bare_environment() {
        let cmd = command(Path::new("beekumi"));
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), [CHILD_ARG]);
        assert!(cmd.get_envs().all(|(k, _)| k != "PATH"));
    }

    /// A child that hangs, crashes, prints rubbish or prints for ever.
    #[cfg(unix)]
    #[test]
    fn a_child_gone_wrong_is_ended_and_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let pid = tmp.path().join("pid");
        for does in [
            "exec sleep 30",
            "kill -SEGV $$",
            "echo rubbish",
            "exec cat /dev/zero",
            "exec >&-; exec sleep 30",
            "printf '\\000'; exit 3",
        ] {
            let mut sh = Command::new("sh");
            sh.arg("-c")
                .arg(format!("ulimit -c 0; echo $$ > \"$0\"; {does}"))
                .arg(&pid);
            let from = Instant::now();
            // More than a pipe holds, and none of it is read.
            let got = run(sh, vec![7; 1 << 20], Duration::from_secs(1));
            assert_eq!(got, Err(ImportError::NotAnIcon), "{does}");
            assert!(from.elapsed() < Duration::from_secs(4), "{does}");
            let id = std::fs::read_to_string(&pid).unwrap();
            let alive = Command::new("kill")
                .args(["-0", id.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(!alive.success(), "{does}: {id} is still there");
        }
    }
}
