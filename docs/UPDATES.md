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
