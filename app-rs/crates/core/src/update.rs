//! Updates from the public GitHub releases (`src/main/update-check.ts`, `update-install.ts`):
//! check for a newer version, download the file for this install's package type, verify it
//! against the release's `SHA256SUMS.txt`, and install it in place (#166 phase 6). URLs are
//! built here from the fixed repo and the asset name, never taken from config or the UI.
//! macOS builds are ad-hoc signed, so there the release page opens instead, as today.

use beekumi_i18n::{mark, t};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const RELEASES_REPO: &str = "cachewraith/wraithgrid";
const LATEST_URL: &str = "https://api.github.com/repos/cachewraith/wraithgrid/releases/latest";
/// The newest releases, prereleases among them (the beta channel).
const RECENT_URL: &str = "https://api.github.com/repos/cachewraith/wraithgrid/releases?per_page=10";
const MAX_BODY_BYTES: usize = 1_000_000;
const MAX_NOTES: usize = 8000;
/// The PR list / full changelog the workflow appends; the app cuts the notes here.
pub const NOTES_FOOTER_MARKER: &str = "<!-- wraithgrid:footer -->";

// ---- Versions ------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<String>,
}

/// `v1.2.3`, `1.2.3-beta.1`, `1.2.3+build` (build metadata is ignored).
pub fn parse_version(s: &str) -> Option<Version> {
    let s = s.trim();
    let s = s.strip_prefix('v').unwrap_or(s);
    let (core, build) = match s.split_once('+') {
        Some((c, b)) => (c, Some(b)),
        None => (s, None),
    };
    let ident_ok = |x: &str| {
        (1..=64).contains(&x.len())
            && x.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    };
    if build.is_some_and(|b| !ident_ok(b)) {
        return None;
    }
    let (nums, pre) = match core.split_once('-') {
        Some((n, p)) => (n, Some(p)),
        None => (core, None),
    };
    if pre.is_some_and(|p| !ident_ok(p)) {
        return None;
    }
    let parts: Vec<&str> = nums.split('.').collect();
    let num = |x: &str| {
        (1..=9)
            .contains(&x.len())
            .then(|| x.parse::<u64>().ok())
            .flatten()
            .filter(|_| x.chars().all(|c| c.is_ascii_digit()))
    };
    if parts.len() != 3 {
        return None;
    }
    Some(Version {
        major: num(parts[0])?,
        minor: num(parts[1])?,
        patch: num(parts[2])?,
        pre: pre
            .map(|p| p.split('.').map(String::from).collect())
            .unwrap_or_default(),
    })
}

/// Semver precedence; a release outranks its own prereleases (1.2.0 > 1.2.0-beta.1).
pub fn compare_versions(a: &Version, b: &Version) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    let core = (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch));
    if core != Equal {
        return core;
    }
    match (a.pre.is_empty(), b.pre.is_empty()) {
        (true, true) => return Equal,
        (true, false) => return Greater,
        (false, true) => return Less,
        _ => {}
    }
    for i in 0..a.pre.len().max(b.pre.len()) {
        let (Some(x), Some(y)) = (a.pre.get(i), b.pre.get(i)) else {
            return if a.pre.len() < b.pre.len() {
                Less
            } else {
                Greater
            };
        };
        if x == y {
            continue;
        }
        let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
        return match (digits(x), digits(y)) {
            (true, true) => x
                .parse::<u64>()
                .unwrap_or(0)
                .cmp(&y.parse::<u64>().unwrap_or(0)),
            (true, false) => Less,
            (false, true) => Greater,
            _ => x.cmp(y),
        };
    }
    Equal
}

// ---- GitHub's answer -----------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    /// Rebuilt from the tag, not trusted from the answer.
    pub url: String,
    pub notes: String,
    pub published_at: Option<String>,
    /// Asset file names in the release.
    pub assets: Vec<String>,
}

pub fn clean_release_body(body: &str, max: usize) -> String {
    let text = body.replace("\r\n", "\n");
    let cut = text
        .find(NOTES_FOOTER_MARKER)
        .map_or(text.as_str(), |i| &text[..i]);
    cut.trim().chars().take(max).collect()
}

pub fn release_page_url(tag: &str) -> String {
    let encoded: String = tag
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("https://github.com/{RELEASES_REPO}/releases/tag/{encoded}")
}

/// Validates GitHub's answer; drafts, odd tags and junk are None.
pub fn parse_release(raw: &Value) -> Option<ReleaseInfo> {
    let tag = raw.get("tag_name")?.as_str().filter(|t| t.len() <= 128)?;
    if raw.get("draft").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    parse_version(tag)?;
    let assets = raw
        .get("assets")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.get("name")?.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Some(ReleaseInfo {
        version: tag.trim_start_matches('v').to_string(),
        tag: tag.to_string(),
        url: release_page_url(tag),
        notes: clean_release_body(
            raw.get("body").and_then(Value::as_str).unwrap_or(""),
            MAX_NOTES,
        ),
        published_at: raw
            .get("published_at")
            .and_then(Value::as_str)
            .filter(|p| p.len() <= 64)
            .map(String::from),
        assets,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum CheckResult {
    Available {
        current: String,
        latest: ReleaseInfo,
    },
    Current {
        current: String,
        latest: ReleaseInfo,
    },
    Error {
        current: String,
        error: String,
    },
}

/// What the HTTP layer answers: status and body, or a transport failure.
pub enum Fetched {
    Response { status: u16, body: Vec<u8> },
    TimedOut,
    Failed,
}

/// The highest version of GitHub's list, releases and prereleases alike.
fn newest(raw: &Value) -> Option<ReleaseInfo> {
    raw.as_array()?
        .iter()
        .filter_map(parse_release)
        .filter_map(|r| parse_version(&r.version).map(|v| (v, r)))
        .max_by(|(a, _), (b, _)| compare_versions(a, b))
        .map(|(_, r)| r)
}

/// Asks GitHub for the latest release (`beta`: prereleases count too) and compares it with
/// `current`. What is downloaded later is checked the same way on both channels.
pub fn check(current: &str, beta: bool, fetch: &dyn Fn(&str) -> Fetched) -> CheckResult {
    let error = |e: &str| CheckResult::Error {
        current: current.into(),
        error: e.into(),
    };
    let body = match fetch(if beta { RECENT_URL } else { LATEST_URL }) {
        Fetched::TimedOut => return error(t!("GitHub did not answer in time.")),
        Fetched::Failed => return error(t!("Could not reach GitHub. Check your connection.")),
        Fetched::Response { status: 404, .. } => {
            return error(t!("No release has been published yet."))
        }
        Fetched::Response {
            status: 403 | 429, ..
        } => {
            return error(t!(
                "GitHub is rate-limiting update checks. Try again in a while."
            ))
        }
        Fetched::Response { status, .. } if !(200..300).contains(&status) => {
            return error(&t!(
                "GitHub answered with status {status}.",
                status = status
            ))
        }
        Fetched::Response { body, .. } => body,
    };
    if body.len() > MAX_BODY_BYTES {
        return error(t!("GitHub sent an unexpected answer."));
    }
    let Some(latest) = serde_json::from_slice::<Value>(&body)
        .ok()
        .as_ref()
        .and_then(if beta { newest } else { parse_release })
    else {
        return error(t!("GitHub sent an unexpected answer."));
    };
    let (Some(theirs), Some(mine)) = (parse_version(&latest.version), parse_version(current))
    else {
        return error(t!("GitHub sent an unexpected answer."));
    };
    if compare_versions(&theirs, &mine).is_gt() {
        CheckResult::Available {
            current: current.into(),
            latest,
        }
    } else {
        CheckResult::Current {
            current: current.into(),
            latest,
        }
    }
}

// ---- Which file to install -----------------------------------------------------------------

/// How this copy was installed, which decides the file and the install step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageKind {
    AppImage,
    Deb,
    Rpm,
    Pacman,
    /// The Windows installer.
    Nsis,
    /// An installed `Beekumi.app`: the release's zip replaces it (update_mac.rs, #188).
    Mac,
    /// A build from source: the release page opens instead.
    Manual,
}

/// The NSIS uninstaller beside `Beekumi.exe`, named as electron-builder names it (both
/// the Electron installer and `app-rs/packaging/windows` write it).
pub const NSIS_UNINSTALLER: &str = "Uninstall Beekumi.exe";

/// The packaging writes `package-type` (deb, rpm, pacman) beside the binary, as
/// electron-builder does; an AppImage is recognised by `$APPIMAGE`, an NSIS install by its
/// uninstaller.
pub fn package_kind(exe: &Path, env: impl Fn(&str) -> Option<String>) -> PackageKind {
    if cfg!(target_os = "macos") {
        // Run from an .app (ad-hoc signed is enough, #188); from `target/` it stays manual.
        return if crate::update_mac::bundle_of(exe).is_some() {
            PackageKind::Mac
        } else {
            PackageKind::Manual
        };
    }
    if cfg!(windows) {
        return if exe
            .parent()
            .is_some_and(|d| d.join(NSIS_UNINSTALLER).is_file())
        {
            PackageKind::Nsis
        } else {
            PackageKind::Manual
        };
    }
    if env("APPIMAGE").is_some_and(|p| !p.is_empty()) {
        return PackageKind::AppImage;
    }
    let marker = exe
        .parent()
        .map(|d| d.join("package-type"))
        .and_then(|f| std::fs::read_to_string(f).ok())
        .unwrap_or_default();
    match marker.trim() {
        "deb" => PackageKind::Deb,
        "rpm" => PackageKind::Rpm,
        "pacman" => PackageKind::Pacman,
        _ => PackageKind::Manual,
    }
}

/// The release file for a package kind, named as the existing releases name them.
pub fn asset_name(kind: PackageKind, version: &str, arm: bool) -> Option<String> {
    Some(match kind {
        PackageKind::Deb => format!(
            "beekumi-{version}-{}.deb",
            if arm { "arm64" } else { "amd64" }
        ),
        PackageKind::Rpm => format!(
            "beekumi-{version}-{}.rpm",
            if arm { "aarch64" } else { "x86_64" }
        ),
        PackageKind::Pacman => format!(
            "beekumi-{version}-{}.pacman",
            if arm { "aarch64" } else { "x64" }
        ),
        PackageKind::AppImage => format!(
            "Beekumi-{version}-{}.AppImage",
            if arm { "arm64" } else { "x86_64" }
        ),
        PackageKind::Nsis => format!(
            "Beekumi-Setup-{version}-{}.exe",
            if arm { "arm64" } else { "x64" }
        ),
        PackageKind::Mac => crate::update_mac::asset_name(version, arm),
        PackageKind::Manual => return None,
    })
}

pub fn download_url(tag: &str, asset: &str) -> String {
    format!("https://github.com/{RELEASES_REPO}/releases/download/{tag}/{asset}")
}

/// The hash `sha256sum` printed for `file` in a SHA256SUMS.txt, lower case.
pub fn expected_sha256(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.trim().split_once(char::is_whitespace)?;
        let name = name.trim().trim_start_matches('*');
        (name == file && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| hash.to_lowercase())
    })
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

// ---- Downloading and installing ------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Checking,
    Downloading { version: String, percent: u8 },
    Ready { version: String },
    Installing { version: String },
}

pub const MANUAL: &str =
    mark!("This copy of Beekumi can’t update itself. Download the new version instead.");

/// How far a download is: About shows "18 MB / 42 MB" (`AboutView.tsx`), the bars the
/// percent. `total` is None when the server sent no length (then `percent` stays 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    pub percent: u8,
    pub done: u64,
    pub total: Option<u64>,
}

/// Why a copy ended early.
#[derive(Debug, PartialEq)]
enum Stop {
    Cancelled,
    /// The connection broke or went quiet: worth going on from where it was.
    Dropped,
    /// This side failed (a full disk): trying again would not help.
    Failed(String),
}

/// Copies `reader` into `writer`, which already holds `done` bytes, reporting after every
/// chunk; a `cancel` that returns true stops it.
fn copy_with_progress(
    reader: &mut dyn Read,
    writer: &mut dyn std::io::Write,
    mut done: u64,
    total: Option<u64>,
    on_progress: &mut dyn FnMut(DownloadProgress),
    cancel: &dyn Fn() -> bool,
) -> Result<(), Stop> {
    let total = total.filter(|t| *t > 0);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        if cancel() {
            return Err(Stop::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(|_| Stop::Dropped)?;
        if n == 0 {
            break;
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| Stop::Failed(e.to_string()))?;
        done += n as u64;
        on_progress(DownloadProgress {
            percent: total.map_or(0, |t| (done * 100 / t).min(100) as u8),
            done,
            total,
        });
    }
    match total {
        Some(t) if done < t => Err(Stop::Dropped),
        _ => Ok(()),
    }
}

/// How long a connection may stay quiet, and how long a download goes on without one new byte
/// (long enough for a laptop that has just woken up to change networks).
const QUIET: Duration = Duration::from_secs(15);
const GIVE_UP: Duration = Duration::from_secs(120);

/// Downloads `url` to `dest`, reporting progress; a `cancel` that returns true stops it. A
/// connection that breaks or stalls is opened again and goes on after the bytes already here.
pub fn download(
    url: &str,
    dest: &Path,
    on_progress: &mut dyn FnMut(DownloadProgress),
    cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    download_within(url, dest, on_progress, cancel, QUIET, GIVE_UP)
}

fn download_within(
    url: &str,
    dest: &Path,
    on_progress: &mut dyn FnMut(DownloadProgress),
    cancel: &dyn Fn() -> bool,
    quiet: Duration,
    give_up: Duration,
) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_resolve(Some(quiet))
        .timeout_connect(Some(quiet))
        .timeout_per_read(Some(quiet))
        .build()
        .into();
    let mut file = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut most = 0;
    let mut last_byte = Instant::now();
    let mut pause = Duration::from_millis(500);
    loop {
        match download_rest(&agent, url, &mut file, on_progress, cancel) {
            Ok(()) => return Ok(()),
            Err(Stop::Cancelled) => return Err("cancelled".into()),
            Err(Stop::Failed(e)) => return Err(e),
            Err(Stop::Dropped) => {}
        }
        let have = file.metadata().map_err(|e| e.to_string())?.len();
        if have > most {
            most = have;
            last_byte = Instant::now();
            pause = Duration::from_millis(500);
        } else if last_byte.elapsed() >= give_up {
            return Err(t!(
                "The download stopped before it was done. Check your connection and try again."
            )
            .into());
        }
        let until = Instant::now() + pause;
        while Instant::now() < until {
            if cancel() {
                return Err("cancelled".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        pause = (pause * 2).min(Duration::from_secs(8));
    }
}

/// One connection: asks for what `file` does not have yet and appends it.
fn download_rest(
    agent: &ureq::Agent,
    url: &str,
    file: &mut std::fs::File,
    on_progress: &mut dyn FnMut(DownloadProgress),
    cancel: &dyn Fn() -> bool,
) -> Result<(), Stop> {
    let failed = |e: std::io::Error| Stop::Failed(e.to_string());
    let mut have = file.metadata().map_err(failed)?.len();
    let mut request = agent.get(url);
    if have > 0 {
        request = request.header("Range", format!("bytes={have}-"));
    }
    let response = request.call().map_err(|e| match e {
        // The server's own trouble passes; "not found" does not.
        ureq::Error::StatusCode(code) if code < 500 && code != 408 && code != 429 => {
            Stop::Failed(e.to_string())
        }
        _ => Stop::Dropped,
    })?;
    // A server that ignores the range sends the whole file again.
    if have > 0 && response.status().as_u16() != 206 {
        file.set_len(0).map_err(failed)?;
        file.rewind().map_err(failed)?;
        have = 0;
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        .map(|rest| have + rest);
    let mut reader = response.into_body().into_reader();
    copy_with_progress(&mut reader, file, have, total, on_progress, cancel)
}

/// Fetches a small text file (SHA256SUMS.txt) or the API answer.
pub fn fetch(url: &str, user_agent: &str) -> Fetched {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .into();
    match agent
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", user_agent)
        .call()
    {
        Ok(mut r) => {
            let status = r.status().as_u16();
            let body = r
                .body_mut()
                .with_config()
                .limit(MAX_BODY_BYTES as u64 + 1)
                .read_to_vec()
                .unwrap_or_default();
            Fetched::Response { status, body }
        }
        Err(ureq::Error::Timeout(_)) => Fetched::TimedOut,
        Err(_) => Fetched::Failed,
    }
}

/// Downloads the release's file for this install, checks it against SHA256SUMS.txt, and
/// returns where it is. Nothing runs before the hash matches.
pub fn fetch_update(
    release: &ReleaseInfo,
    kind: PackageKind,
    dir: &Path,
    user_agent: &str,
    on_progress: &mut dyn FnMut(DownloadProgress),
    cancel: &dyn Fn() -> bool,
) -> Result<PathBuf, String> {
    let asset = asset_name(kind, &release.version, cfg!(target_arch = "aarch64")).ok_or(MANUAL)?;
    if !release.assets.is_empty() && !release.assets.contains(&asset) {
        return Err(t!(
            "This release has no {asset}. Download the new version instead.",
            asset = asset
        ));
    }
    let sums = match fetch(&download_url(&release.tag, "SHA256SUMS.txt"), user_agent) {
        Fetched::Response {
            status: 200..=299,
            body,
        } => String::from_utf8_lossy(&body).into_owned(),
        _ => return Err(t!("Could not reach GitHub to fetch the update.").into()),
    };
    let expected = expected_sha256(&sums, &asset)
        .ok_or(t!("The download failed or did not match its checksum."))?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&asset);
    download(
        &download_url(&release.tag, &asset),
        &dest,
        on_progress,
        cancel,
    )?;
    let actual = sha256_file(&dest).map_err(|e| e.to_string())?;
    if actual != expected {
        let _ = std::fs::remove_file(&dest);
        return Err(t!("The download failed or did not match its checksum.").into());
    }
    Ok(dest)
}

/// The command that installs a downloaded file (system packages ask for the password through
/// pkexec, as electron-updater does). An AppImage is swapped in place instead (`install_appimage`).
pub fn install_command(kind: PackageKind, file: &Path) -> Option<(String, Vec<String>)> {
    let f = file.to_string_lossy().into_owned();
    let pk = |args: &[&str]| {
        Some((
            "pkexec".to_string(),
            args.iter()
                .map(|s| s.to_string())
                .chain([f.clone()])
                .collect(),
        ))
    };
    match kind {
        PackageKind::Deb => pk(&["dpkg", "-i"]),
        // Our packages are not signed, which rpm 6 (Fedora 43) refuses; the file's SHA-256 was
        // checked before this.
        PackageKind::Rpm => pk(&[
            "rpm",
            "-U",
            "--nosignature",
            "--replacepkgs",
            "--replacefiles",
        ]),
        PackageKind::Pacman => pk(&["pacman", "-U", "--noconfirm"]),
        // The NSIS installer updates silently and starts the app again.
        PackageKind::Nsis => Some((
            f,
            vec!["/S".into(), "--updated".into(), "--force-run".into()],
        )),
        PackageKind::AppImage | PackageKind::Mac | PackageKind::Manual => None,
    }
}

/// Replaces the running AppImage file with the downloaded one (same path, executable).
pub fn install_appimage(downloaded: &Path, appimage: &Path) -> std::io::Result<()> {
    let staged = appimage.with_extension("AppImage.new");
    std::fs::copy(downloaded, &staged)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&staged, appimage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cmp::Ordering::*;

    #[test]
    fn a_download_reports_its_bytes_and_share() {
        let data = vec![7u8; 150_000];
        let mut out = Vec::new();
        let mut seen = Vec::new();
        copy_with_progress(
            &mut data.as_slice(),
            &mut out,
            0,
            Some(150_000),
            &mut |p| seen.push(p),
            &|| false,
        )
        .unwrap();
        assert_eq!(out, data);
        // 64 KB chunks: 65536, 131072, 150000.
        assert_eq!(seen.len(), 3);
        assert_eq!(
            seen[0],
            DownloadProgress {
                percent: 43,
                done: 65_536,
                total: Some(150_000)
            }
        );
        assert_eq!((seen[2].percent, seen[2].done), (100, 150_000));

        // No length from the server: bytes only, the share stays 0.
        let mut seen = Vec::new();
        copy_with_progress(
            &mut data.as_slice(),
            &mut Vec::new(),
            0,
            None,
            &mut |p| seen.push(p),
            &|| false,
        )
        .unwrap();
        assert!(seen.iter().all(|p| p.percent == 0 && p.total.is_none()));
        assert_eq!(seen.last().unwrap().done, 150_000);
        // A zero length counts as unknown, never a division by zero.
        let mut last = None;
        copy_with_progress(
            &mut data.as_slice(),
            &mut Vec::new(),
            0,
            Some(0),
            &mut |p| last = Some(p),
            &|| false,
        )
        .unwrap();
        assert_eq!(last.unwrap().total, None);
    }

    #[test]
    fn a_cancelled_download_stops_before_writing_more() {
        let data = vec![1u8; 200_000];
        let mut out = Vec::new();
        let calls = std::cell::Cell::new(0);
        let err = copy_with_progress(
            &mut data.as_slice(),
            &mut out,
            0,
            Some(200_000),
            &mut |_| {},
            &|| {
                calls.set(calls.get() + 1);
                calls.get() > 1
            },
        )
        .unwrap_err();
        assert_eq!(err, Stop::Cancelled);
        assert_eq!(out.len(), 65_536);
    }

    /// Serves `data` once per entry of `sends`: that many bytes after the asked start, then the
    /// connection closes. `ranges` false ignores the asked start. Returns the address and the
    /// starts it was asked for.
    fn flaky_server(
        data: Vec<u8>,
        sends: Vec<usize>,
        ranges: bool,
    ) -> (String, std::thread::JoinHandle<Vec<usize>>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let job = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for send in sends {
                let (mut stream, _) = listener.accept().unwrap();
                let mut start = 0;
                for line in std::io::BufReader::new(stream.try_clone().unwrap()).lines() {
                    let line = line.unwrap().to_lowercase();
                    if let Some(r) = line.strip_prefix("range: bytes=") {
                        start = r.trim_end_matches('-').parse().unwrap();
                    }
                    if line.is_empty() {
                        break;
                    }
                }
                asked.push(start);
                let (status, from) = match start {
                    s if s > 0 && ranges => ("206 Partial Content", s),
                    _ => ("200 OK", 0),
                };
                let rest = &data[from..];
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    rest.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&rest[..send.min(rest.len())]).unwrap();
            }
            asked
        });
        (url, job)
    }

    /// A path for one test's download; the test removes the file.
    fn scratch_file(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("wg-download-{name}-{}", std::process::id()))
    }

    fn bytes(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn a_dropped_download_goes_on_where_it_stopped() {
        let dest = scratch_file("goes-on");
        let data = bytes(300_000);
        let (url, server) = flaky_server(data.clone(), vec![100_000, 0, 50_000, 300_000], true);
        let mut last = None;
        download(&url, &dest, &mut |p| last = Some(p), &|| false).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        let _ = std::fs::remove_file(&dest);
        assert_eq!(server.join().unwrap(), [0, 100_000, 100_000, 150_000]);
        let whole = DownloadProgress {
            percent: 100,
            done: 300_000,
            total: Some(300_000),
        };
        assert_eq!(last, Some(whole));
    }

    #[test]
    fn a_server_without_ranges_starts_the_download_again() {
        let dest = scratch_file("no-ranges");
        let data = bytes(200_000);
        let (url, server) = flaky_server(data.clone(), vec![90_000, 200_000], false);
        download(&url, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        let _ = std::fs::remove_file(&dest);
        assert_eq!(server.join().unwrap(), [0, 90_000]);
    }

    #[test]
    fn a_download_that_stays_stuck_says_so_and_can_be_cancelled() {
        let dest = scratch_file("stuck");
        // Accepts the connection and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", silent.local_addr().unwrap());
        let quiet = Duration::from_millis(100);
        let err = download_within(&url, &dest, &mut |_| {}, &|| false, quiet, quiet).unwrap_err();
        assert!(
            err.starts_with("The download stopped before it was done."),
            "{err}"
        );
        // Cancelled while it waits to try again.
        let start = Instant::now();
        let cancel = || start.elapsed() > Duration::from_millis(200);
        let err = download_within(&url, &dest, &mut |_| {}, &cancel, quiet, GIVE_UP).unwrap_err();
        let _ = std::fs::remove_file(&dest);
        assert_eq!(err, "cancelled");
    }

    #[test]
    fn a_missing_file_is_not_asked_for_again() {
        use std::io::Write;
        let dest = scratch_file("missing");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.read(&mut [0; 2048]);
            s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        let err = download(&url, &dest, &mut |_| {}, &|| false).unwrap_err();
        assert!(err.contains("404"), "{err}");
        let _ = std::fs::remove_file(&dest);
        server.join().unwrap();
    }

    fn v(s: &str) -> Version {
        parse_version(s).unwrap()
    }

    #[test]
    fn versions() {
        assert_eq!(
            v("v1.26.0"),
            Version {
                major: 1,
                minor: 26,
                patch: 0,
                pre: vec![]
            }
        );
        assert_eq!(v("2.0.0-beta.3+abc").pre, vec!["beta", "3"]);
        assert!(
            parse_version("1.2").is_none()
                && parse_version("1.2.3.4").is_none()
                && parse_version("x1.2.3").is_none()
        );
        assert_eq!(compare_versions(&v("1.2.0"), &v("1.2.0-beta.1")), Greater);
        assert_eq!(
            compare_versions(&v("1.2.0-beta.2"), &v("1.2.0-beta.10")),
            Less
        );
        assert_eq!(
            compare_versions(&v("1.2.0-alpha"), &v("1.2.0-alpha.1")),
            Less
        );
        assert_eq!(compare_versions(&v("1.2.0-1"), &v("1.2.0-a")), Less);
        assert_eq!(compare_versions(&v("1.10.0"), &v("1.9.9")), Greater);
        assert_eq!(compare_versions(&v("1.2.3+x"), &v("v1.2.3")), Equal);
    }

    #[test]
    fn releases() {
        let r = parse_release(&json!({
            "tag_name": "v2.0.0", "html_url": "https://evil.example", "body": "notes\n<!-- wraithgrid:footer -->\nPRs",
            "published_at": "2026-12-01T00:00:00Z", "assets": [{ "name": "SHA256SUMS.txt" }]
        }))
        .unwrap();
        assert_eq!(
            r.url,
            "https://github.com/cachewraith/wraithgrid/releases/tag/v2.0.0"
        );
        assert_eq!(r.notes, "notes");
        assert_eq!(r.assets, vec!["SHA256SUMS.txt"]);
        assert!(parse_release(&json!({ "tag_name": "v2.0.0", "draft": true })).is_none());
        assert!(parse_release(&json!({ "tag_name": "latest" })).is_none());
        let long =
            parse_release(&json!({ "tag_name": "1.0.0", "body": "x".repeat(9000) })).unwrap();
        assert_eq!(long.notes.len(), MAX_NOTES);
    }

    #[test]
    fn checking() {
        let answer = |body: Value| {
            move |_: &str| Fetched::Response {
                status: 200,
                body: body.to_string().into_bytes(),
            }
        };
        assert!(matches!(
            check("1.26.0", false, &answer(json!({ "tag_name": "v2.0.0" }))),
            CheckResult::Available { .. }
        ));
        assert!(matches!(
            check("2.0.0", false, &answer(json!({ "tag_name": "v2.0.0" }))),
            CheckResult::Current { .. }
        ));
        // The final release is newer than a prerelease build of it.
        assert!(matches!(
            check(
                "2.0.0-beta.1",
                false,
                &answer(json!({ "tag_name": "v2.0.0" }))
            ),
            CheckResult::Available { .. }
        ));
        let err = |f: Fetched| match check("1.0.0", false, &move |_| match &f {
            Fetched::Response { status, body } => Fetched::Response {
                status: *status,
                body: body.clone(),
            },
            Fetched::TimedOut => Fetched::TimedOut,
            Fetched::Failed => Fetched::Failed,
        }) {
            CheckResult::Error { error, .. } => error,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            err(Fetched::Failed),
            "Could not reach GitHub. Check your connection."
        );
        assert_eq!(err(Fetched::TimedOut), "GitHub did not answer in time.");
        assert_eq!(
            err(Fetched::Response {
                status: 404,
                body: vec![]
            }),
            "No release has been published yet."
        );
        assert_eq!(
            err(Fetched::Response {
                status: 429,
                body: vec![]
            }),
            "GitHub is rate-limiting update checks. Try again in a while."
        );
        assert_eq!(
            err(Fetched::Response {
                status: 200,
                body: b"junk".to_vec()
            }),
            "GitHub sent an unexpected answer."
        );
    }

    #[test]
    fn the_beta_channel_takes_the_highest_of_the_list() {
        let list = json!([
            { "tag_name": "v2.1.0-beta.2", "prerelease": true },
            { "tag_name": "v9.9.9", "draft": true },
            { "tag_name": "nightly" },
            { "tag_name": "v2.1.0-beta.10", "prerelease": true },
            { "tag_name": "v2.0.3" }
        ]);
        let answer = |url: &str| {
            assert!(url.ends_with("/releases?per_page=10"), "{url}");
            Fetched::Response {
                status: 200,
                body: list.to_string().into_bytes(),
            }
        };
        match check("2.0.3", true, &answer) {
            CheckResult::Available { latest, .. } => assert_eq!(latest.tag, "v2.1.0-beta.10"),
            other => panic!("{other:?}"),
        }
        // Back on a newer stable build: nothing older is offered.
        assert!(matches!(
            check("2.1.0", true, &answer),
            CheckResult::Current { .. }
        ));
        let empty = |_: &str| Fetched::Response {
            status: 200,
            body: b"[]".to_vec(),
        };
        assert!(matches!(
            check("2.0.0", true, &empty),
            CheckResult::Error { .. }
        ));
    }

    #[test]
    fn assets_and_sums() {
        assert_eq!(
            asset_name(PackageKind::Deb, "1.26.0", false).unwrap(),
            "beekumi-1.26.0-amd64.deb"
        );
        assert_eq!(
            asset_name(PackageKind::Pacman, "1.26.0", false).unwrap(),
            "beekumi-1.26.0-x64.pacman"
        );
        assert_eq!(
            asset_name(PackageKind::AppImage, "1.26.0", false).unwrap(),
            "Beekumi-1.26.0-x86_64.AppImage"
        );
        assert_eq!(
            asset_name(PackageKind::Nsis, "1.26.0", false).unwrap(),
            "Beekumi-Setup-1.26.0-x64.exe"
        );
        assert_eq!(asset_name(PackageKind::Manual, "1.26.0", false), None);
        assert_eq!(
            asset_name(PackageKind::Mac, "1.26.0", true).unwrap(),
            "Beekumi-1.26.0-mac-arm64.zip"
        );
        assert_eq!(
            asset_name(PackageKind::Mac, "1.26.0", false).unwrap(),
            "Beekumi-1.26.0-mac-x64.zip"
        );
        let hash = "a".repeat(64);
        let sums = format!(
            "{hash}  beekumi-1.26.0-amd64.deb\n{}  *Beekumi-1.26.0-x86_64.AppImage\n",
            "B".repeat(64)
        );
        assert_eq!(
            expected_sha256(&sums, "beekumi-1.26.0-amd64.deb"),
            Some(hash)
        );
        assert_eq!(
            expected_sha256(&sums, "Beekumi-1.26.0-x86_64.AppImage"),
            Some("b".repeat(64))
        );
        assert_eq!(expected_sha256(&sums, "other"), None);
        assert_eq!(
            install_command(PackageKind::Pacman, Path::new("/t/w.pacman"))
                .unwrap()
                .1,
            vec!["pacman", "-U", "--noconfirm", "/t/w.pacman"]
        );
        let (_, rpm) = install_command(PackageKind::Rpm, Path::new("/t/w.rpm")).unwrap();
        assert!(rpm.contains(&"--nosignature".to_string()));
    }

    #[test]
    fn hashing_and_appimage_swap() {
        let dir = std::env::temp_dir().join(format!("wg-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x");
        std::fs::write(&f, "hello").unwrap();
        assert_eq!(
            sha256_file(&f).unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        let app = dir.join("Beekumi.AppImage");
        std::fs::write(&app, "old").unwrap();
        install_appimage(&f, &app).unwrap();
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "hello");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn package_kinds() {
        let dir = std::env::temp_dir().join(format!("wg-pkg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("beekumi");
        if cfg!(target_os = "linux") {
            assert_eq!(package_kind(&exe, |_| None), PackageKind::Manual);
            std::fs::write(dir.join("package-type"), "pacman\n").unwrap();
            assert_eq!(package_kind(&exe, |_| None), PackageKind::Pacman);
            assert_eq!(
                package_kind(&exe, |k| (k == "APPIMAGE").then(|| "/x.AppImage".into())),
                PackageKind::AppImage
            );
        }
        if cfg!(windows) {
            assert_eq!(package_kind(&exe, |_| None), PackageKind::Manual);
            std::fs::write(dir.join(NSIS_UNINSTALLER), "").unwrap();
            assert_eq!(package_kind(&exe, |_| None), PackageKind::Nsis);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
