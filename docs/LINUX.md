# Linux notes: tray icon, AppIndicator, and sandboxing

## The GNOME AppIndicator requirement

The launcher puts a status dot and a Show/Stop/Quit menu in the system tray so a
session keeps running while the window is hidden. On Linux the tray is
implemented through the StatusNotifierItem / AppIndicator protocol, and **GNOME
does not show these icons without help**:

| Desktop | What is needed |
| ------- | -------------- |
| GNOME 46 and newer | nothing: AppIndicator support is built in |
| GNOME 45 and older | the `gnome-shell-extension-appindicator` extension, enabled via Extensions or `gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com` |
| KDE Plasma | nothing |
| XFCE, Cinnamon, MATE | nothing (Cinnamon already ships the applet) |
| Flatpak | plus `--talk-name=org.kde.StatusNotifierWatcher` (already in the manifest) |

Runtime packages, by distribution:

* Arch: `libayatana-appindicator` (already a `depends` of the AUR package).
* Fedora: `libappindicator-gtk3`.
* Debian/Ubuntu: `libayatana-appindicator3-1` (the `.deb` pulls it in through
  the webkit/gtk dependencies; if the tray is missing, install it explicitly).

### What happens without it

Nothing breaks. The window is the primary status surface: the tray is created in
`crates/gs-app/src/tray.rs` and a failure to create it is logged, not fatal.
Two consequences worth knowing:

* **Close-to-tray needs a tray.** While a session is running, closing the window
  hides it instead of quitting. Without a tray icon that hidden window has no
  clickable route back, except launching the app again (single-instance
  handling brings the existing window forward). On a GNOME session with no
  AppIndicator support, **stop the session before closing the window**, or
  launch the app again to get the window back.
* The status colour is repeated in the window's badge, so the tray is a
  convenience, never the only source of truth.

`docs/PACKAGING.md` covers how each package declares these dependencies.

## Sandboxing (Flatpak)

The Flatpak manifest requests only what the launcher uses: `--share=network`,
the Wayland/X11 sockets, `--device=dri`, and the AppIndicator talk-name. It
deliberately does **not** request `--filesystem=host`: game data is never
touched, and the client proxy binds `127.0.0.1` inside the sandbox, which is
the same network namespace as the Steam process, so the game can still reach it.

Two Flatpak-specific behaviours:

* the in-app updater refuses to run and points at `flatpak update` (it detects
  `/.flatpak-info`);
* the telemetry preference lives in the sandbox's config directory, so removing
  the app with `--delete-data` also removes it.
