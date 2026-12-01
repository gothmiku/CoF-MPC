# Cry of Fear Multiplayer Connect

**CoF-MPC** for short.

Play Cry of Fear with a friend over the internet. No VPN app, no router
settings, no admin rights. One of you clicks **Create room**, sends the code,
the other pastes it in, and you're playing.

> [!WARNING]
> This is early. The code is written and the test suite passes, but nobody has
> finished a real game session with it yet. Read [what's actually been
> tested](#whats-actually-been-tested) before you invite anyone.

## What it actually does

Each side runs a tiny UDP proxy. That's the whole trick — there's no virtual
network adapter and no TUN/TAP device sitting between you and the game.

```text
   YOU (host)                                         YOUR FRIEND (client)

   Cry of Fear  ──►  127.0.0.1:27015          game ──►  127.0.0.1:27016
        ▲                  │                                  │
        └──────────────────┘                                  ▼
                     host proxy  ══════ tunnel ══════  client proxy
                  (talks to the game)               (binds loopback only)
```

The host's proxy talks to your game on `127.0.0.1:27015`. Your friend's proxy
binds `127.0.0.1:27016`, so their game only has to do
`connect 127.0.0.1:27016` — as far as Cry of Fear is concerned, it's talking to
a server on their own machine.

In between, game packets ride an encrypted tunnel. The tunnel tries a direct
connection first and hole-punches through your routers; if that can't work
(double NAT, CGNAT, strict firewall) it falls back to a relay, and the app keeps
playing either way. It can also upgrade from relay to direct mid-session without
dropping you.

The app tells you which one you're on with a small badge: **Direct path**,
**Via relay**, or **Plain UDP (dev)**.

## What's actually been tested

Being straight with you, because "it compiles" and "it works" are different
things:

| Status | Thing |
|:------|:------|
| ✅ | 231 tests pass, `cargo clippy -- -D warnings` is clean on Windows 11 |
| ✅ | Two real iroh endpoints exchange data on loopback, including an 8 KB payload that gets fragmented and reassembled |
| ✅ | Real Cry of Fear traffic was captured and measured: biggest datagram was **1042 bytes** and nothing was IP-fragmented |
| ⚠️ | **No real two-machine game session has ever been played** |
| ⚠️ | The tunnel has never run through a real relay across the internet |
| ⚠️ | The `lab/` NAT scripts have never been executed |
| ⚠️ | Installers, the updater and the CI workflows have never run |

`docs/PROGRESS.md` has the full log and `docs/ASSUMPTIONS.md` lists every
assumption that hasn't been checked yet. Both are worth a read if you're
wondering how much to trust any given feature.

## The quick way (desktop app)

You need **Rust 1.91 or newer** (iroh 1.5 requires it) and **Node 24**.

```bash
git clone https://github.com/gothmiku/CoF-MPC
cd CoF-MPC

cd crates/gs-app/ui && npm ci && cd ../../..
cargo run -p gs-app
```

That's it. The build script notices when the Svelte sources change and rebuilds
the bundle for you, so there's no separate frontend step and no dev server to
keep running. If you don't have Node installed but a bundle already exists,
`GS_SKIP_UI_BUILD=1 cargo run -p gs-app` reuses it.

To build a release:

```bash
cargo install tauri-cli --version 2.12.6 --locked     # once
cargo tauri build --config crates/gs-app/tauri.release.conf.json
```

You get an NSIS `.exe` on Windows (per-user, never asks for admin) and a `.deb`,
`.rpm` and `.AppImage` on Linux. A release build also needs the update signing
key in the environment — `docs/PACKAGING.md` has the PowerShell and bash
commands. Updates are fetched from this repository's GitHub releases.

Details in `docs/PACKAGING.md` and `docs/UPDATES.md`.

## The CLI way

Same engine, without a window. Handy for testing.

```bash
gs host --iroh                      # prints a long ticket
gs host --iroh --signal https://…   # prints a short room code instead
gs join --iroh --ticket endpoint…   # prints your connect line
gs join --iroh --signal https://… --room ABCD-EFGH-JKLM-N
gs probe                            # is the game answering A2S_INFO?
```

`gs host` and `gs join` print the exact `connect 127.0.0.1:<port>` line to paste
into the game console.

There's also a plain-UDP mode for LAN testing, but you have to ask for it:
it's unauthenticated, and `--insecure-dev-transport` makes you say so out loud.

## Building from source

Requirements:

- **Rust 1.91+** — the workspace's MSRV, set by iroh 1.5.0
- **Node 24** — for the Svelte frontend
- On Linux, the usual Tauri packages. Ubuntu:
  `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev pkg-config`.
  Fedora: `webkit2gtk4.1-devel gtk3-devel libappindicator-gtk3-devel librsvg2-devel libxdo-devel pkgconf-pkg-config`.

Before you send a patch, these three need to pass — it's the same gate CI uses:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## How the code is laid out

The engine is a library; the GUI and CLI are thin shells around it. The engine
is an actor: one task owns all the state, commands go in over a channel,
snapshots come out on a watch channel. No shared mutable state across network
tasks.

| Crate | What it's for |
|:------|:--------------|
| `gs-core` | The `Transport` trait, config types, A2S queries |
| `gs-proxy` | The UDP proxies on both sides |
| `gs-portmap` | UPnP port mapping (optional, and never required) |
| `gs-transport-udp` | Plain UDP tunnel — **dev/LAN only**, unauthenticated |
| `gs-transport-iroh` | The real transport: encrypted, hole-punching, relay fallback |
| `gs-signal-server` | Maps a short room code to a host's ticket |
| `gs-engine` | The session actor. All the actual logic lives here |
| `gs-app` | Tauri v2 + Svelte 5 desktop app |
| `gs-cli` | The `gs` command |
| `gs-testkit` | Fake game server, traffic generator, latency bench |
| `gs-telemetry` | Opt-in, content-free usage stats |

## Documentation

| Doc | What's in it |
|:----|:-------------|
| `docs/PROGRESS.md` | What's built, what's next, what's broken |
| `docs/ASSUMPTIONS.md` | Every assumption that hasn't been verified. Long list |
| `docs/CAPTURE1.md` | Measured real-game packet sizes |
| `docs/DESIGN_CONSTRAINTS.md` | What those measurements mean for the design |
| `docs/SPIKE0.md` | Step-by-step two-machine test plan |
| `docs/SIGNAL.md` | Self-hosting the signal server |
| `docs/RELAY.md` | Self-hosting an iroh relay (Docker, systemd) |
| `docs/NATLAB.md` | The Linux namespace NAT lab |
| `docs/PACKAGING.md` | Installers, signing, uninstall behaviour |
| `docs/UPDATES.md` | How updates work, and why packages don't self-update |
| `docs/LINUX.md` | Tray icons and other Linux gotchas |
| `docs/PRIVACY.md` | The exact contents of a telemetry report |

## Privacy

Telemetry is **off by default**. If you turn it on it sends exactly ten small
fields, once per session, with no identifiers and nothing free-form. The whole
payload is written out in `docs/PRIVACY.md`. Nothing else phones home.

## Contributing

Issues and patches are welcome. A couple of house rules that keep the project
honest:

- No `unsafe` without a comment explaining why it's unavoidable.
- No `unwrap()`/`expect()` outside tests.
- Tests must never touch the real internet or a real router. Network bits hide
  behind traits so they can be faked.
- If you didn't actually run it, say so. "Not verified" is a normal thing to
  write in a PR description around here.

A note on the packet captures: `captures/*.pcapng` is gitignored on purpose.
The numbers derived from them are in `docs/CAPTURE1.md`, which is what you
actually want.

## License

MIT. A `LICENSE` file is on its way.
