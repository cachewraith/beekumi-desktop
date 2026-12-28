//! Updates an installed Beekumi as the app itself does, without its window (CI, update-check.yml):
//! `update_try <the installed version> <where it is: Beekumi.app, unused on Windows>`.
use beekumi_core::{update, update_mac};
use std::path::Path;

// The relaunch command waits for this process to end, so nobody can wait for it here.
#[allow(clippy::zombie_processes)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let ua = format!("Beekumi/{}", args[1]);
    let release = match update::check(&args[1], false, &|url| update::fetch(url, &ua)) {
        update::CheckResult::Available { latest, .. } => latest,
        other => panic!("no update offered: {other:?}"),
    };
    println!("offered: {}", release.version);
    let kind = if cfg!(windows) {
        update::PackageKind::Nsis
    } else {
        update::PackageKind::Mac
    };
    let dir = std::env::temp_dir().join("beekumi-update");
    let file = update::fetch_update(&release, kind, &dir, &ua, &mut |_| {}, &|| false)
        .expect("download and checksum");
    println!("downloaded: {}", file.display());
    if kind == update::PackageKind::Nsis {
        let (cmd, args) = update::install_command(kind, &file).unwrap();
        println!(
            "installer: {}",
            std::process::Command::new(cmd).args(args).status().unwrap()
        );
    } else {
        let bundle = Path::new(&args[2]);
        update_mac::install(&file, bundle, &update_mac::run).expect("install");
        let (sh, args) = update_mac::relaunch_command(std::process::id(), bundle);
        std::process::Command::new(sh).args(args).spawn().unwrap();
        println!("replaced");
    }
}
