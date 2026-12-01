# Updates

## Who updates what

| Install | Mechanism |
| ------- | --------- |
| Windows NSIS installer | in-app, signed manifest (`tauri-plugin-updater`) |
| Linux AppImage | in-app, signed manifest, the AppImage rewrites itself |
| `.deb` / `.rpm` | the distribution's package manager |
| AUR | `pacman -Syu` |
| Flatpak | `flatpak update` |

The app decides from where it is installed (`/usr/bin`, `/usr/lib`,
`/.flatpak-info`, `$APPIMAGE`), not from a build flag, so the same binary
behaves correctly however it was installed. For package-manager installs the
update card shows the command to run instead of a download button.

## Where the manifest lives

The endpoint is a single GitHub release asset:

```
https://github.com/gothmiku/CoF-MPC/releases/latest/download/latest.json
```

`tauri-action` writes one `latest.json` per release containing a **platform
map** (`windows-x86_64`, `linux-x86_64`, ...), so there is no per-platform URL
to template. Consequences:

* `/releases/latest` resolves to the newest **published, non-prerelease**
  release. A draft (`workflow_dispatch` defaults to a draft) is not visible
  there, so it must be published before clients can see it.
* The Windows entry must be the NSIS `.exe`. `tauri-action`'s
  `updaterJsonPreferNsis` input defaults to `false` (it ranks `.msi.sig`
  higher), so `release.yml` sets it to `true` explicitly. This project ships no
  MSI at all, which is why that only *would* work by luck today.

## The signed manifest

A release publishes, per platform, the installer plus a detached minisign
signature and a `latest.json` manifest listing version, notes and the artifact
URL. The app:

1. fetches the manifest from `plugins.updater.endpoints`;
2. compares versions;
3. on request, downloads the artifact and verifies its signature against the
   public key in `plugins.updater.pubkey` **before** executing anything;
4. installs and restarts.

A build with an empty public key (every build made locally from this tree until
someone generates a key) fails step 3 and installs nothing. That is deliberate:
an unsigned updater is an arbitrary-code-execution channel.

Note that a *build* also needs the private key as soon as the public key is
set: `tauri-cli` refuses to bundle updater artifacts without
`TAURI_SIGNING_PRIVATE_KEY`. See `docs/PACKAGING.md` for generating the pair and
for the exact PowerShell/Linux commands.

## Checking, not polling

Updates are checked only when the user asks. There is no background timer, no
pre-download, and no forced restart. The single mechanism is the **Check for
updates** button in the settings card.

## Rotating the update key

1. Generate a new key pair (`cargo tauri signer generate`).
2. Ship one release signed with the **old** key that contains the **new** public
   key in `plugins.updater.pubkey`.
3. From then on sign with the new key.

Clients that skipped the intermediate release will need a manual install; that
is the unavoidable cost of a root of trust change.
