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
# (this needs the signing key in the environment; see "Building a signed
#  release locally" below for the PowerShell/Linux incantations)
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

`release.yml` does not rely on that: `tauri build` embeds `ui/dist`, and the
build script only runs after Tauri has already accepted the config, so the
release job builds the bundle explicitly before invoking `tauri-action`:

```bash
# in crates/gs-app/ui, on both the Windows and the Ubuntu runner
npm ci --no-audit --no-fund
npm run build
test -f dist/index.html          # index.html plus a non-empty dist/assets
```

`tauri-action` then runs with `projectPath: crates/gs-app`, so the app's
`tauri.conf.json` and its `frontendDist: "ui/dist"` are what Tauri resolves.
npm is the only package manager in the tree (`crates/gs-app/ui/package-lock.json`,
lockfileVersion 3); there is no pnpm or yarn metadata.

The action's `args` is `--config tauri.release.conf.json` — relative to
`projectPath`, and **without** a leading `--`. `tauri-action` inserts its own
`--` only when it drives the CLI through npm (`src/runner.ts`); here the runner
is a plain `tauri`, so a leading `--` would hand the rest of the line to Cargo
instead of the Tauri CLI. The effective command is:

```
tauri build --config tauri.release.conf.json      # cwd: crates/gs-app
```

## AppImage bundling and `NO_STRIP`

`release.yml` sets `NO_STRIP: "true"` on the `tauri-apps/tauri-action` step.
linuxdeploy ships its own `strip`, and on Ubuntu 24.04's newer toolchain that
strip fails on ELF `.relr.dyn` relocation sections
(`Strip call failed: ... unknown type [0x13] section '.relr.dyn'`). The failure
surfaces as the bare `failed to run linuxdeploy`, because tauri-bundler does not
name the failing step. This is the documented failure in
[tauri-apps/tauri#8929](https://github.com/tauri-apps/tauri/issues/8929).

Consequences worth knowing:

* Skipping strip only makes the AppImage **larger**. It does not change deb,
  rpm, the NSIS installer, the signature, or the updater manifest.
* It is Linux-only in effect: linuxdeploy never runs during a Windows build, so
  the variable is inert there.
* A local `cargo tauri build` that produces an AppImage needs the same variable.
  Linux:

  ```bash
  NO_STRIP=true cargo tauri build --config crates/gs-app/tauri.release.conf.json
  ```

  If it still fails, add `--verbose` (it goes through the CLI, not through the
  environment) and read the linuxdeploy output before adding another
  workaround; the bare error names no step by design.

If a future tauri-bundler replaces linuxdeploy (the new AppImage bundler), this
variable stops mattering and should be removed rather than left as folklore.

### The icon name in the desktop file (`dev.goldsrc.p2p` vs `goldsrc-p2p`)

The launcher entry is generated by `packaging/desktop/dev.goldsrc.p2p.desktop`,
wired into **deb and rpm** through `bundle.linux.{deb,rpm}.desktopTemplate`
(tauri-bundler 2.10.6 gives every Linux bundle the deb template:
`bundle/linux/debian.rs::generate_data`, which the AppImage bundler reuses via
`bundle/linux/appimage/linuxdeploy.rs`). The template is not a Handlebars file,
so the bundler's `{{icon}}` capacitor is never substituted and the literal

```
Icon=dev.goldsrc.p2p
StartupWMClass=goldsrc-p2p
```

is what ends up in `/usr/share/applications/GoldSrc P2P.desktop`.

`Icon=dev.goldsrc.p2p` is deliberate: the value is the app id, which is what the
freedesktop/GNOME convention and the AUR PKGBUILD
(`packaging/aur/PKGBUILD`) and the Flatpak manifest
(`packaging/flatpak/dev.goldsrc.p2p.yml`) install — both place
`dev.goldsrc.p2p.png` under `hicolor/<size>/apps/`. The value must therefore be
the app id for deb, rpm, AUR and Flatpak alike.

Tauri, however, installs its own icons as
`usr/share/icons/hicolor/<W>x<H>/apps/<main binary name>.png`, i.e. as
`goldsrc-p2p.png` (`freedesktop::list_icon_files`). There is no config field
that renames the installed icon, and `bundle.icon` cannot express a target name.

That mismatch is invisible to deb and rpm (`dpkg`/`rpm` and the AUR package ship
`dev.goldsrc.p2p.png` next to the entry) but fatal for the AppImage:
linuxdeploy reads the entry, cannot find `dev.goldsrc.p2p` in the AppDir and
aborts with

```
ERROR: Could not find suitable icon for Icon entry: dev.goldsrc.p2p
failed to bundle project: `failed to run .../linuxdeploy-...-x86_64.AppImage`
```

`crates/gs-app/tauri.release.conf.json` therefore adds the icons under the id
name through `bundle.linux.appimage.files` (*package path → source file*, copied
into the AppDir before it is built):

```json
"linux": {
  "appimage": {
    "files": {
      "usr/share/icons/hicolor/256x256/apps/dev.goldsrc.p2p.png": "icons/icon.png",
      "usr/share/icons/hicolor/128x128/apps/dev.goldsrc.p2p.png": "icons/128x128.png",
      "usr/share/icons/hicolor/64x64/apps/dev.goldsrc.p2p.png": "icons/icon.png",
      "usr/share/icons/hicolor/48x48/apps/dev.goldsrc.p2p.png": "icons/icon.png",
      "usr/share/icons/hicolor/32x32/apps/dev.goldsrc.p2p.png": "icons/32x32.png"
    }
  }
}
```

Notes, all read from tauri-bundler 2.10.6:

* The mapping lives in the **release** config, so a plain
  `cargo tauri build` still reproduces the failure. Use
  `--config tauri.release.conf.json` when bundling Linux locally.
* `icons/icon.png` is the 512×512 placeholder and is **not** in `bundle.icon`
  (the deb/rpm icon set is 32/128/256), so it is used as the source for every
  size that has no matching file. The AppImage consequently has no 512 px icon.
* `icons/128x128@2x.png` is **not** used: `list_icon_files` files retina icons
  under `128x128@2/`, not `256x256/`, so it could not be installed as 256×256.
* The AppDir's *root* launcher entry (`/GoldSrc P2P.desktop`, written by
  `linuxdeploy.rs` from the product name) is not covered by this: tauri-bundler
  hard-codes that file to reference `<productName>.png`. Desktop integration
  picks up the `usr/share/applications` entry above, which is the one that
  matters.
* If `Inspect AppDir on failure` in `release.yml` ever shows linuxdeploy still
  complaining about `Icon entry: GoldSrc P2P`, the remaining fix is on the
  deb/rpm side (drop the custom template so Tauri generates
  `Icon=goldsrc-p2p`), not more entries in `appimage.files`.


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

## Generating the update signing key

The updater refuses to install anything it cannot verify, so a release build
needs a key pair. The private half signs; the public half is baked into
`tauri.conf.json` and is what every installed client trusts.

Generate it **once**, outside the repository, on a machine you trust. The
private key must never be committed, pasted into an issue, or put in a build
log; `.gitignore` blocks `*.key` as a second line of defence, not as the
primary one.

### Windows (PowerShell)

```powershell
New-Item -ItemType Directory -Force -Path "$HOME\.tauri" | Out-Null
& "$HOME\.cargo\bin\cargo-tauri.exe" signer generate -w "$HOME\.tauri\goldsrc-p2p-updater.key"
```

### Linux

```bash
cargo tauri signer generate -w "$HOME/.tauri/goldsrc-p2p-updater.key"
```

Both write two files:

| File | Contents | Safe to publish? |
| ---- | -------- | ---------------- |
| `goldsrc-p2p-updater.key` | the **secret** key, base64 | **never** |
| `goldsrc-p2p-updater.key.pub` | the **public** key, base64 | yes |

If the command prompts for a password, set one. `tauri-cli` stores it in the
minisign secret-key box (`generate_encrypted_keypair`); with no password an
empty one is used, which the CLI also accepts at signing time
(`updater_signature::secret_key` assumes an empty password when stdin is not a
terminal). A password is not a substitute for keeping the file safe: the file
and the password are needed together.

> **Back both up offline.** Losing the key **or** its password makes it
> impossible to sign another update. The only way to introduce a new key is a
> release signed with the old one (see `docs/UPDATES.md`), so a lost key means
> every installed client must be reinstalled by hand.

Then copy the **public** key into the config. `plugins.updater.pubkey` holds
`base64(PublicKeyBox::to_string())`, which is exactly what the `.pub` file
contains, so its single line goes in verbatim:

```powershell
(Get-Content "$HOME\.tauri\goldsrc-p2p-updater.key.pub" -Raw).Trim()
```

An empty `pubkey` disables the updater for every installed client by design.

### Where the key must NOT go

* Not in the repository (`.gitignore` covers `*.key`, `*.key.*`).
* Not in the `plugins.updater.pubkey` field. Only the public half belongs there.
* Not on a command line: `cargo tauri signer generate --password ...` leaks into
  shell history and the process list, which is the same reason the signal
  server's token options take a *file* (`docs/SIGNAL.md`).


## Building a signed release locally

`tauri.release.conf.json` switches on `createUpdaterArtifacts`, and once the
public key is set `tauri-cli` refuses to bundle without the private key:

```
Error A public key has been found, but no private key. Make sure to set
`TAURI_SIGNING_PRIVATE_KEY` environment variable.
```

That message comes from `sign_updaters` in `tauri-cli`, which runs whenever
`settings.updater()` is `Some` and an updatable bundle type (NSIS, AppImage,
deb, rpm) was produced. Provide the key through two environment variables. Both
a **literal base64 string** and a **path to the file** are accepted
(`bundle.rs` checks `Path::new(&private_key).exists()`).

### Windows (PowerShell)

```powershell
$env:TAURI_SIGNING_PRIVATE_KEY = "$HOME\.tauri\goldsrc-p2p-updater.key"
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = Read-Host "update key password"
cargo tauri build --config crates/gs-app/tauri.release.conf.json
```

`Read-Host` without `-AsSecureString` is deliberate: the CLI needs plain text in
the environment, and a `SecureString` would marshal as an unusable blob. The
password ends up in this window's process environment (visible to your own
account only) and never on a command line.

### Linux

```bash
export TAURI_SIGNING_PRIVATE_KEY="$HOME/.tauri/goldsrc-p2p-updater.key"
read -r -s -p "update key password: " TAURI_SIGNING_PRIVATE_KEY_PASSWORD; echo
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD
cargo tauri build --config crates/gs-app/tauri.release.conf.json
```

### Unsigned local builds

`cargo build`, `cargo run`, and `cargo tauri build` **without**
`--config crates/gs-app/tauri.release.conf.json` leave `createUpdaterArtifacts`
off, so they produce no updater artifacts and never ask for a key.

`plugins.updater.windows.installMode` is `passive`: the NSIS update shows
progress without asking anything, which still needs no elevation because the
install is per-user.

## The release workflow and the manifest

`release.yml` passes both secrets to `tauri-action`, which produces the `.sig`
files and a single `latest.json` for the release. Its shape is a **platform
map**, not one file per platform:

```json
{
  "version": "0.1.1",
  "notes": "...",
  "pub_date": "2026-12-01T00:00:00Z",
  "platforms": {
    "windows-x86_64": { "signature": "...", "url": "https://..." },
    "linux-x86_64":   { "signature": "...", "url": "https://..." }
  }
}
```

Because it is one file attached to the release, the endpoint cannot use
`{{target}}`/`{{arch}}`/`{{current_version}}` templating. It points at the
release asset directly:

```
https://github.com/gothmiku/CoF-MPC/releases/latest/download/latest.json
```

Two consequences worth knowing:

* `/releases/latest` is the newest **published, non-prerelease** release. A
  draft created by `workflow_dispatch` is invisible to it, so a draft must be
  published before any client can see it.
* `tauri-action`'s `updaterJsonPreferNsis` input defaults to `false`, which
  ranks `.msi.sig` above `.exe.sig` when choosing the primary `windows-x86_64`
  entry. This project ships no MSI, so `release.yml` sets it to `true`
  explicitly rather than relying on there being nothing to prefer.

## Verifying a signed release by hand

`tauri signer` (tauri-cli 2.12.6) provides only `generate` and `sign`, so a
signature is checked with `minisign`. **`plugins.updater.pubkey` is base64**,
while `minisign -P` expects the raw `RW...` key, so it must be decoded first
(the previous one-liner passed the base64 straight to `-P`, which cannot work).

### Linux

```bash
jq -r '.plugins.updater.pubkey' crates/gs-app/tauri.conf.json \
  | base64 -d > /tmp/goldsrc-pub.key
minisign -V -P "$(cat /tmp/goldsrc-pub.key)" \
  -m GoldSrc*.AppImage -x GoldSrc*.AppImage.sig
```

### Windows (PowerShell)

```powershell
$b64 = (Get-Content crates/gs-app/tauri.conf.json -Raw | ConvertFrom-Json).plugins.updater.pubkey
[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($b64)) |
  Set-Content -NoNewline "$env:TEMP\goldsrc-pub.key"
$raw = (Get-Content "$env:TEMP\goldsrc-pub.key" -Raw).Trim()
minisign -V -P $raw -m "GoldSrc P2P_0.1.1_x64-setup.exe" `
  -x "GoldSrc P2P_0.1.1_x64-setup.exe.sig"

# NSIS installer: Authenticode, when WINDOWS_CERTIFICATE was set.
Get-AuthenticodeSignature .\GoldSrc*.exe | Format-List
```

The `.sig` file is the base64 of a minisign signature box, which `minisign`
accepts directly. An installer whose signature is valid but whose publisher
differs from `bundle.publisher` is not ours: do not run it.

### Checking the key matches the config before tagging a release

`tauri-cli` only warns when the secret's key ID differs from the configured
public key (`sign_updaters` compares `signature.keynum()` against
`public_key.keynum()`) and still writes the artifacts, so catch it earlier by
signing a throwaway file and verifying it with the commands above:

```powershell
"test" | Set-Content "$env:TEMP\gs-probe.txt"
& "$HOME\.cargo\bin\cargo-tauri.exe" signer sign "$env:TEMP\gs-probe.txt"
```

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

