# Packaging, signing, and uninstall behaviour

Everything here is about installing the launcher on a normal user account.
**Nothing in this document requires administrator or root rights**, and nothing
the installer does requests them.

## What gets built, and where

| Platform | Artifact | Built by | Self-updates? |
| -------- | -------- | -------- | ------------- |
| Windows 11 | `GoldSrc P2P_<version>_x64-setup.exe` (NSIS, per-user) | `release.yml` | yes, via the signed manifest |
| Linux | `goldsrc-p2p_<version>_amd64.AppImage` + `.sig` | `release.yml` | yes, via the signed manifest |
| Linux | `goldsrc-p2p_<version>_amd64.deb` | `release.yml` | no, `apt upgrade` |
| Linux | `goldsrc-p2p-<version>-1.x86_64.rpm` | `release.yml` | no, `dnf upgrade` |
| Arch | `packaging/aur/PKGBUILD` | makepkg | no, `pacman -Syu` |
| Linux (optional) | `packaging/flatpak/dev.goldsrc.p2p.yml` | flatpak-builder | no, `flatpak update` |

### There is no MSI, on purpose

The Windows bundler's WiX target is per-machine only (`WixConfig` in
tauri-utils 2.10.2 has no per-user field), so an MSI install must elevate.
"Never ask for administrator rights" wins over "ship both installer formats",
so `bundle.targets` lists `nsis` only for Windows. An MSI would have to be a
deliberate policy change, not a config tweak.

### NSIS is configured as `currentUser`

`bundle.windows.nsis.installMode` is `currentUser`: the installer runs with
`RequestExecutionLevel user`, installs under `%LOCALAPPDATA%`, and writes its
uninstall entry to `HKCU`. It cannot elevate, by construction.

## Building locally

```bash
# once
cargo install tauri-cli --version 2.12.6 --locked     # provides `cargo tauri`

# Windows and Linux, with updater artifacts enabled
cargo tauri build --config crates/gs-app/tauri.release.conf.json
```

`tauri.release.conf.json` only switches on `createUpdaterArtifacts`, so plain
`cargo build`/`cargo run` and `cargo tauri build` without it stay unsigned.
Note the `--config` path is resolved from the current directory, so run it from
the repository root and check that the bundler picks up the release override
(`cargo tauri build` prints the merged config with `--verbose`).

Fedora build dependencies: `webkit2gtk4.1-devel gtk3-devel
libappindicator-gtk3-devel librsvg2-devel libxdo-devel openssl-devel` and `rpm`
for the rpm target. Ubuntu/Debian: `libwebkit2gtk-4.1-dev libgtk-3-dev
libayatana-appindicator3-dev librsvg2-dev libxdo-dev rpm`. The `libxdo` header is
needed because tauri's default `linux-libxdo` feature links it.

The frontend bundle is built by `crates/gs-app/build.rs` (it runs
`npm run build` when the UI sources are newer). CI installs the UI dependencies
(`npm ci`) in every test job and lets the build script produce the bundle; source
packages (AUR, Flatpak) build it from source and therefore need Node.js.

## The installer-time firewall rule (Windows)

`crates/gs-app/windows/installer-hooks.nsh` adds one **program-scoped** rule
after installation and removes it on uninstall:

```
netsh advfirewall firewall add rule name="GoldSrc P2P (per-user)" \
  dir=in action=allow program="<install dir>\goldsrc-p2p.exe" \
  protocol=udp profile=private,domain enable=yes
```

* Scope: the one executable, UDP, private and domain networks only. Never the
  public profile, never a port range.
* Elevation: none. A per-user rule for a program the user can already run does
  not need it, and the installer runs unelevated anyway.
* Failure: best effort. If `netsh` fails (policy-managed machine, no firewall
  service), the rule is skipped with a note and the installation still
  succeeds. The app does not need the rule: without a direct path it uses the
  relay, and Windows simply shows its one-time prompt if a direct path is
  attempted.

## Updating

The app checks only when the user clicks **Check for updates**; there is no
background poller and no silent download.

* Windows (NSIS) and AppImage: the update is downloaded and its minisign
  signature is verified against `plugins.updater.pubkey` before anything runs.
  A build with an empty public key therefore refuses every update, which is the
  safe behaviour for a local, unsigned build.
* `.deb`, `.rpm`, AUR, Flatpak: the app detects the install location
  (`/usr/bin`, `/usr/lib`, `/.flatpak-info`, `$APPIMAGE`) and shows the package
  manager command instead of a download button. Writing over root-owned files
  from a user application would fail anyway.

Generate the signing key pair once, on a machine you trust:

```bash
cargo tauri signer generate -- -w ~/.tauri/goldsrc-p2p.key
```

Put the **public** key into `plugins.updater.pubkey` in `tauri.conf.json` and
the private key into the `TAURI_SIGNING_PRIVATE_KEY` repository secret (plus
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`). The private key never goes into the
repository, an issue, or a build log.

The update endpoint is `plugins.updater.endpoints` in `tauri.conf.json`;
`release.yml` uploads `latest.json` and the `.sig` files to the GitHub release
it creates. `plugins.updater.windows.installMode` is `passive`: the NSIS update
shows progress without asking anything, which still needs no elevation because
the install is per-user.

## What an uninstall leaves behind

Checked against the NSIS template the bundler ships (`tauri-bundler`
`installer.nsi`, `Section Uninstall`) and against what this app actually writes.

| Item | Removed? | Notes |
| ---- | -------- | ----- |
| `goldsrc-p2p.exe` and resources in the install directory | yes | files first, then emptied directories |
| Start-menu and desktop shortcuts | yes | only if the shortcut still points at this install |
| `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\GoldSrc P2P` | yes | nothing is ever written to `HKLM` |
| `HKCU\...\Run` autostart value | yes | the app does not create one, but it is cleared if present |
| Windows firewall rule | yes | removed by our uninstall hooks |
| `%APPDATA%\dev.goldsrc.p2p` (telemetry choice) | with "delete app data" | the uninstaller offers the checkbox; it is unticked by default |
| `%LOCALAPPDATA%\dev.goldsrc.p2p` (update cache, webview data) | with "delete app data" | same checkbox |
| WebView2 **runtime** (if the installer added it) | **no** | Microsoft's component, shared by every WebView2 app |
| Files the user created (captures, exported logs) | no | the app writes nothing outside its config and data directories |

In practice: with the checkbox unticked, an uninstall removes the program, the
shortcuts, the registry entry and the firewall rule, but keeps the two appdata
folders, which also keeps an earlier telemetry opt-in. Tick **delete
application data** for a fully clean removal. The app never touches
`Program Files`, `HKCU\...\Run`, services or drivers.

The other formats remove exactly what their package manager installed
(`/usr/bin/goldsrc-p2p`, the `.desktop` file, the icons). A Flatpak keeps its
sandbox home until `flatpak uninstall --delete-data`.

## Verifying a signed release by hand

`tauri signer` (tauri-cli 2.12.6) provides only `generate` and `sign`, so a
signature is checked with `minisign` and the public key from
`plugins.updater.pubkey`:

```bash
# The .sig file is a detached minisign signature of the artifact.
minisign -V -P "$(jq -r '.plugins.updater.pubkey' crates/gs-app/tauri.conf.json)" \
  -m GoldSrc*.AppImage -x GoldSrc*.AppImage.sig

# NSIS installer: Authenticode, when WINDOWS_CERTIFICATE was set.
powershell -Command "Get-AuthenticodeSignature .\GoldSrc*.exe | Format-List"
```

An installer whose signature is valid but whose publisher differs from
`bundle.publisher` is not ours: do not run it. `minisign` verifies the artifact
signature only; the trusted comment that carries the app version is what binds
it to a version when `requireSignedVersion` is enabled in the updater config.
