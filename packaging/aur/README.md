# goldsrc-p2p (AUR)

```bash
git clone https://aur.archlinux.org/goldsrc-p2p-git.git
cd goldsrc-p2p-git
makepkg -si
```

## Why this package exists

Arch users should get the launcher from `pacman`, not from the in-app updater.
The app detects that it lives in `/usr/bin` and refuses to replace itself; the
settings card then tells you to run `pacman -Syu`.

## Dependencies

The package pulls in `webkit2gtk-4.1`, `gtk3`, `libayatana-appindicator` and
`openssl`. `nodejs` and `npm` are needed **at build time** because the Svelte UI
is compiled by the crate's build script.

## Tray icon

On GNOME 45 and older the tray needs the AppIndicator extension; see
`docs/LINUX.md` in the upstream repository.

## Maintaining this PKGBUILD

* `sha256sums` is a placeholder (`SKIP`). Replace it with `updpkgsums` output
  before publishing, and regenerate `.SRCINFO` with
  `makepkg --printsrcinfo > .SRCINFO`.
* Rename the package to `goldsrc-p2p` once tagged releases exist and take
  `pkgver` from the tag; the `-git` suffix is only honest for a VCS source.
* `url` and the source URL use the `OWNER` placeholder: update them when the
  repository gets a public home.

## Uninstalling

`pacman -R goldsrc-p2p` removes exactly the files this package installed
(`/usr/bin/goldsrc-p2p`, the `.desktop` file, the icons). The telemetry
preference lives in `~/.config/dev.goldsrc.p2p/telemetry.json` and is not a
package file; delete it by hand if you want it gone.
