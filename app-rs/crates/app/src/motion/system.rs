//! The system's own "reduce motion" (#300), which wins over the app's and the theme's setting:
//! read at launch and each time a window comes to the front.
//!
//! Linux: GNOME's `enable-animations` (Cinnamon's, Budgie's and GTK's too) through the settings
//! library the app already links; KDE's animation speed at "instant" from its settings file.
//! macOS and Windows: one call each.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::*;

static READING: AtomicBool = AtomicBool::new(false);

/// Reads the setting in the background and takes it into account.
pub fn read(cx: &mut App) {
    if READING.swap(true, Ordering::Relaxed) {
        return;
    }
    // A file and a settings database on Linux; elsewhere one quick call for this thread.
    #[cfg(target_os = "linux")]
    let read = cx.background_spawn(async { reduced() });
    #[cfg(not(target_os = "linux"))]
    let read = std::future::ready(reduced());
    cx.spawn(async move |cx| {
        let on = read.await;
        READING.store(false, Ordering::Relaxed);
        cx.update(|cx| {
            super::set_system_reduced(on);
            // GPUI's own animations, and every window drawn again if it changed.
            cx.set_reduce_motion(on);
        });
    })
    .detach();
}

#[cfg(target_os = "linux")]
fn reduced() -> bool {
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| is_kde(&d));
    if kde {
        let dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .filter(|d| d.is_absolute())
            .unwrap_or_else(|| beekumi_core::paths::home_dir().join(".config"));
        let file = std::fs::read_to_string(dir.join("kdeglobals"));
        if file.is_ok_and(|t| kde_instant(&t)) {
            return true;
        }
    }
    gnome_reduced()
}

/// GNOME's Settings → Accessibility → Reduce animation. Asking for a schema or a key that isn't
/// installed would end the app, so both are looked up first.
#[cfg(target_os = "linux")]
fn gnome_reduced() -> bool {
    use gio::prelude::SettingsExt as _;
    const SCHEMA: &str = "org.gnome.desktop.interface";
    const KEY: &str = "enable-animations";
    gio::SettingsSchemaSource::default()
        .and_then(|s| s.lookup(SCHEMA, true))
        .is_some_and(|s| s.has_key(KEY) && !gio::Settings::new(SCHEMA).boolean(KEY))
}

#[cfg(any(target_os = "linux", test))]
fn is_kde(desktop: &str) -> bool {
    desktop.split(':').any(|d| d.eq_ignore_ascii_case("kde"))
}

/// `kdeglobals`: `[KDE]` with `AnimationDurationFactor=0`, the slider at "Instant".
#[cfg(any(target_os = "linux", test))]
fn kde_instant(file: &str) -> bool {
    let mut here = false;
    let mut found = false;
    for line in file.lines().map(str::trim) {
        if line.starts_with('[') {
            here = line == "[KDE]";
        } else if let (true, Some((k, v))) = (here, line.split_once('=')) {
            if k.trim() == "AnimationDurationFactor" {
                found = v.trim().parse::<f32>().is_ok_and(|f| f <= 0.);
            }
        }
    }
    found
}

/// System Settings → Accessibility → Display → Reduce motion.
#[cfg(target_os = "macos")]
fn reduced() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Settings → Accessibility → Visual effects → Animation effects, off.
#[cfg(windows)]
fn reduced() -> bool {
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut on = BOOL(1);
    // SAFETY: this query writes one BOOL, and `on` is one that outlives the call.
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    asked.is_ok() && !on.as_bool()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn reduced() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::{is_kde, kde_instant};

    #[test]
    fn kde_at_instant_is_reduced() {
        assert!(kde_instant(
            "[General]\nx=1\n\n[KDE]\nAnimationDurationFactor=0\n"
        ));
        assert!(!kde_instant("[KDE]\nAnimationDurationFactor=0.5\n"));
        // Another section's, an unreadable one, none at all.
        assert!(!kde_instant("[Other]\nAnimationDurationFactor=0\n[KDE]\n"));
        assert!(!kde_instant("[KDE]\nAnimationDurationFactor=fast\n"));
        assert!(!kde_instant(""));
    }

    #[test]
    fn the_desktop_is_one_of_a_list() {
        assert!(is_kde("KDE"));
        assert!(is_kde("ubuntu:kde"));
        assert!(!is_kde("GNOME"));
        assert!(!is_kde("Hyprland"));
    }
}
