//! In-app updates for the packages this launcher can update itself.
//!
//! Only two install shapes are updatable in place:
//!
//! * the Windows NSIS installer (`goldsrc-p2p.exe` sits in a per-user
//!   directory the installer can replace), and
//! * the Linux AppImage (the running file *is* the installation).
//!
//! A `.deb`, `.rpm`, AUR or Flatpak install belongs to the package manager, and
//! writing over it from the app would fight that manager (and usually fail:
//! `/usr/bin` is root-owned and a Flatpak runtime is read-only). For those the
//! UI says so instead of pretending, which is why [`InstallKind`] exists.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

/// Where this build is installed from, which decides how it can be updated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum InstallKind {
    /// Windows per-user installer.
    WindowsInstaller,
    /// Linux AppImage.
    AppImage,
    /// A distribution package (deb/rpm), the AUR, or a Flatpak.
    PackageManager,
    /// A development build (`cargo run`, `target/debug`, `target/release`).
    Development,
}

impl InstallKind {
    /// True when the app may download and install an update itself.
    #[must_use]
    pub fn is_self_updatable(self) -> bool {
        matches!(self, Self::WindowsInstaller | Self::AppImage)
    }

    /// The advice shown when the app cannot update itself.
    #[must_use]
    pub fn package_hint(self) -> Option<&'static str> {
        match self {
            Self::PackageManager => Some(
                "This copy was installed by your package manager. Update it with \
                 `pacman -Syu` (Arch), `sudo dnf upgrade` (Fedora) or `apt upgrade` (Debian/Ubuntu).",
            ),
            Self::Development => Some("This is a development build; rebuild it from source."),
            Self::WindowsInstaller | Self::AppImage => None,
        }
    }
}

/// Detects the install shape from the running executable and the environment.
///
/// `APPIMAGE` is set by the AppImage runtime; `/.flatpak-info` only exists
/// inside a Flatpak sandbox.
///
/// The verdict comes from the path's **shape**, not from the build's target OS.
/// That is what makes the rule testable everywhere, and it also means a
/// Windows build that somehow ran from a POSIX path still gets sensible advice.
#[must_use]
pub fn classify(exe: Option<&Path>, appimage_env: Option<&str>, flatpak: bool) -> InstallKind {
    if flatpak {
        return InstallKind::PackageManager;
    }
    if appimage_env.is_some() {
        return InstallKind::AppImage;
    }
    let Some(exe) = exe else {
        return InstallKind::Development;
    };
    let display = exe.to_string_lossy().replace('\\', "/");
    // Cargo's own output directories are never an installation.
    if display.contains("/target/") || display.contains("/target/debug/") {
        return InstallKind::Development;
    }
    // Root-owned package locations on any Linux distribution.
    for prefix in [
        "/usr/bin/",
        "/usr/lib/",
        "/usr/lib64/",
        "/usr/share/",
        "/bin/",
        "/opt/",
        "/nix/store/",
        "/app/bin/",
    ] {
        if display.starts_with(prefix) {
            return InstallKind::PackageManager;
        }
    }
    if is_windows_path(&display) {
        // Anything Windows-ish outside `target\` is a per-user (or per-machine)
        // NSIS install; both are replaceable by the NSIS update mode.
        return InstallKind::WindowsInstaller;
    }
    // Somewhere writable that is not a package: an unpacked AppImage-like build,
    // which the updater can replace.
    InstallKind::AppImage
}

/// True for `C:/...`, `D:/...` and similar drive-qualified paths.
fn is_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

/// Classifies the running build.
#[must_use]
pub fn classify_current() -> InstallKind {
    let exe = std::env::current_exe().ok();
    let appimage = std::env::var("APPIMAGE").ok();
    let flatpak = PathBuf::from("/.flatpak-info").exists();
    classify(exe.as_deref(), appimage.as_deref(), flatpak)
}

/// What the UI needs to show on the update card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    /// The install shape, which decides what the button does.
    pub kind: InstallKind,
    /// Current version.
    pub current_version: String,
    /// Offered version, when one exists.
    pub available_version: Option<String>,
    /// Release notes from the manifest, when one is offered.
    pub notes: Option<String>,
    /// True when the app can install the offered version itself.
    pub can_install: bool,
    /// Why it cannot, or what to do instead.
    pub detail: Option<String>,
}

/// A checked update, kept so `install` does not fetch the manifest again.
struct Pending {
    update: Update,
    view: UpdateView,
}

static PENDING: OnceLock<Mutex<Option<Pending>>> = OnceLock::new();

fn pending_slot() -> &'static Mutex<Option<Pending>> {
    PENDING.get_or_init(|| Mutex::new(None))
}

/// Checks the configured endpoint for a newer version.
///
/// # Errors
///
/// Returns a message when the updater is not configured or the endpoint fails.
pub async fn check<R: Runtime>(app: &AppHandle<R>) -> Result<UpdateView, String> {
    let kind = classify_current();
    let updater = app
        .updater()
        .map_err(|error| format!("the updater is not configured: {error}"))?;
    let update = updater
        .check()
        .await
        .map_err(|error| format!("could not check for updates: {error}"))?;
    let mut slot = pending_slot()
        .lock()
        .map_err(|_| "update state is unavailable".to_owned())?;
    let Some(update) = update else {
        *slot = None;
        return Ok(UpdateView {
            kind,
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            available_version: None,
            notes: None,
            can_install: false,
            detail: Some("You are on the newest version.".to_owned()),
        });
    };
    let view = UpdateView {
        kind,
        current_version: env!("CARGO_PKG_VERSION").to_owned(),
        available_version: Some(update.version.clone()),
        notes: update.body.clone(),
        can_install: kind.is_self_updatable(),
        detail: kind.package_hint().map(str::to_owned),
    };
    *slot = Some(Pending {
        update,
        view: view.clone(),
    });
    Ok(view)
}

/// Downloads, verifies and installs the update found by [`check`], then restarts.
///
/// The manifest signature is verified by the plugin against the public key in
/// `plugins.updater.pubkey` before anything is executed, so an unsigned build
/// (empty key) fails here by design.
///
/// # Errors
///
/// Returns a message when there is no checked update, the package manager owns
/// this install, or the download or verification fails.
pub async fn install<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let pending = {
        let mut slot = pending_slot()
            .lock()
            .map_err(|_| "update state is unavailable".to_owned())?;
        slot.take()
    };
    let Some(pending) = pending else {
        return Err("check for an update first".to_owned());
    };
    if !pending.view.can_install {
        return Err(pending
            .view
            .detail
            .unwrap_or_else(|| "this install cannot be updated from inside the app".to_owned()));
    }
    let version = pending.view.available_version.clone();
    pending
        .update
        .download_and_install(|_chunk, _total| {}, || {})
        .await
        .map_err(|error| format!("the update could not be installed: {error}"))?;
    tracing::info!(target: "gs_app", version = ?version, "update installed; restarting");
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_manager_installs_are_not_self_updatable() {
        let kind = classify(Some(Path::new("/usr/bin/goldsrc-p2p")), None, false);
        assert_eq!(kind, InstallKind::PackageManager);
        assert!(!kind.is_self_updatable());
        assert!(kind.package_hint().is_some());
    }

    #[test]
    fn a_distro_library_path_is_a_package() {
        let kind = classify(
            Some(Path::new("/usr/lib/goldsrc-p2p/goldsrc-p2p")),
            None,
            false,
        );
        assert_eq!(kind, InstallKind::PackageManager);
    }

    #[test]
    fn an_appimage_is_self_updatable() {
        let kind = classify(
            Some(Path::new("/home/player/Applications/GoldSrc P2P.AppImage")),
            Some("/home/player/Applications/GoldSrc P2P.AppImage"),
            false,
        );
        assert_eq!(kind, InstallKind::AppImage);
        assert!(kind.is_self_updatable());
        assert!(kind.package_hint().is_none());
    }

    #[test]
    fn flatpak_wins_over_everything() {
        let kind = classify(Some(Path::new("/app/bin/goldsrc-p2p")), None, true);
        assert_eq!(kind, InstallKind::PackageManager);
    }

    #[test]
    fn a_cargo_build_is_development() {
        let path = if cfg!(windows) {
            Path::new("C:\\repo\\cof-mp\\target\\release\\goldsrc-p2p.exe")
        } else {
            Path::new("/repo/cof-mp/target/release/goldsrc-p2p")
        };
        assert_eq!(classify(Some(path), None, false), InstallKind::Development);
    }

    #[test]
    fn a_debug_build_under_a_drive_letter_is_development() {
        let path = Path::new("C:\\repo\\cof-mp\\target\\debug\\goldsrc-p2p.exe");
        assert_eq!(classify(Some(path), None, false), InstallKind::Development);
    }

    #[test]
    fn a_windows_per_user_install_is_self_updatable() {
        let path = Path::new("C:\\Users\\berka\\AppData\\Local\\GoldSrc P2P\\goldsrc-p2p.exe");
        assert_eq!(
            classify(Some(path), None, false),
            InstallKind::WindowsInstaller
        );
        assert!(InstallKind::WindowsInstaller.is_self_updatable());
    }

    #[test]
    fn a_flatpak_internal_path_is_a_package() {
        assert_eq!(
            classify(Some(Path::new("/app/bin/goldsrc-p2p")), None, false),
            InstallKind::PackageManager
        );
    }

    #[test]
    fn a_unix_style_debug_path_is_development() {
        let unix = Path::new("/repo/cof-mp/target/debug/goldsrc-p2p");
        assert_eq!(classify(Some(unix), None, false), InstallKind::Development);
    }
}
