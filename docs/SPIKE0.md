# SPIKE0 — Cry of Fear on two real machines

Status: **manual test plan, not yet executed.** Nothing in this document has been
verified against the real game. It defines exactly what to do and what to record
so the results can be added to `docs/ASSUMPTIONS.md` without guesswork.

Scope: Phase 1 only — the `gs` CLI, the unauthenticated UDP development
transport, and the local UDP proxy. No iroh, no relay, no Tauri UI.

## Safety and scope

- `--insecure-dev-transport` is unauthenticated and unencrypted. Anyone who can
  reach the tunnel port can inject or read game traffic. Use it only on a
  trusted network, and stop the processes and remove the port mapping when the
  test ends.
- The host proxy only forwards to `127.0.0.1`; the host must run the game
  server on the same machine as `gs host`.
- Do not run any part of this test in automated CI.

## Prerequisites

- Two machines (physical or VMs with real, separate network stacks). Do not use
  two processes on one machine for this test; the point is NAT and a real path.
- Cry of Fear (Steam app **223710**) installed on both machines, same branch and
  ideally the same build number.
- The exact `gs` build under test: record the git commit and/or binary hash.
- Host: either a UPnP gateway or the ability to add a manual UDP port forward
  for the tunnel port (default **27050**). If the ISP uses CGNAT, the test will
  report `needs relay` and Phase 1 cannot complete the internet path.
- Client: outbound UDP allowed. Client proxy listens only on `127.0.0.1`.

## Build and locate the binary

From the workspace root:

```text
cargo build --release -p gs-cli
```

- Windows: `target\release\gs.exe`
- Linux: `target/release/gs`

Optional but recommended for diagnosis, in a second terminal on each machine:

```text
RUST_LOG=debug <path-to-gs> ... > gs-debug.log 2>&1
```

(PowerShell: `$env:RUST_LOG="debug"; .\target\release\gs.exe ... *> gs-debug.log`)

## Record sheet (fill this in during the test)

Copy this table into a new file (for example `docs/SPIKE0-results.md`) and fill
in measured values. Do not summarize from memory.

| Field | Host | Client |
|---|---|---|
| Date / time | | |
| OS and version | | |
| `gs` commit / build | | |
| Cry of Fear build | | |
| Network: wired / Wi-Fi | | |
| ISP / NAT type | | |
| Public IP (host only) | | |
| `sv_lan` value used | | n/a |
| Tunnel endpoint used | | |
| Client proxy port shown by `gs join` | n/a | |
| A2S_INFO reply | | n/a |
| Max datagram, game→tunnel | | |
| Max datagram, tunnel→game | | |
| Histogram buckets seen | | |
| Oversize dropped count | | |
| Disconnects (count + when) | | |
| Game console errors (exact text) | | |
| Map change result | | |
| Reconnect result | | |
| Mapping deleted on shutdown | | n/a |

Attach the full `--stats` output and both debug logs.

## Step 1 — start the host's game server

1. Launch Cry of Fear on the host.
2. Start a co-op server/map using the game's own menu. Do not rely on a
   dedicated-server setup unless you have one; record which you used.
3. Open the developer console (`~`) and check the effective settings:
   - `sv_lan` (record 0 or 1)
   - the port the server is using (normally **27015**; if different, use it as
     `--game-port` below)
4. Confirm the server accepts connections from the host itself (`connect
   127.0.0.1:27015` in the console if needed), then leave it running.

If `sv_lan` is changed later, expect that the server may need to be restarted or
the map reloaded for the change to take effect. Record exactly what you did.

## Step 2 — verify A2S_INFO before involving the proxy

On the host, with the game server running:

```text
gs probe --game-port 27015
```

Record:

- whether a reply arrived (assumption 4),
- the printed byte count,
- the full hex line and the text preview.

This tests the game server directly, not the proxy. A timeout here means either
the server does not answer A2S_INFO or it is not listening on that port; report
which was observed.


## Step 3 — start `gs host`

On the host, with the game server still running:

```text
gs host --game-port 27015 --tunnel-port 27050 --stats --insecure-dev-transport
```

Add `--upnp` if the router supports UPnP and you want automatic mapping:

```text
gs host --game-port 27015 --tunnel-port 27050 --stats --upnp --insecure-dev-transport
```

Record the printed lines:

- `tunnel listening on ...`
- `forwarding UDP to the game server at ...`
- with `--upnp`: `[upnp] LAN address ...` and the status line
  (`mapped ...`, `mapped ... permanent lease`, `needs a relay: ...`, or
  `not available: ...`).

Without a successful mapping, add the manual forward on the router:
**UDP, external 27050 -> host LAN IPv4, internal 27050**. Record the external
IP. Do not continue to the internet step until the client can reach this port
(see Step 4).

Leave the host running with `--stats`. The stats line prints every 5 s and
contains, per direction: `pkts`, `bytes`, `max`, `oversize_dropped`, and the six
size buckets (`0-128`, `129-512`, `513-1024`, `1025-1200`, `1201-1400`,
`>1400`). Keep the full log.

## Step 4 — verify the host endpoint from outside

Use a third network (for example a phone hotspot on the client before starting
the game) to confirm the endpoint is reachable. There is no external checker in
Phase 1, so record one of:

- the mapping line from `gs host --upnp`, or
- the manual router rule plus a successful `gs join` in Step 5.

If `gs host` reported `needs a relay`, the Phase 1 internet path is not expected
to work; record the reason and stop (Phase 3 adds the relay).

## Step 5 — start `gs join` on the client

On the client:

```text
gs join --host <host-public-ip>:27050 --listen-port 27016 --stats --insecure-dev-transport
```

Record:

- `tunnel target: ...`
- `client proxy listening on ...` — use the exact port printed; it may have
  auto-incremented if 27016 was busy.
- `in the game console run: connect ...`

Keep this process running with `--stats`.

## Step 6 — connect the game

On the client:

1. Launch Cry of Fear and open the console (`~`).
2. Run the exact `connect 127.0.0.1:<port>` line printed by `gs join`.
3. Record the game console output verbatim:
   - successful connection / loading,
   - or the exact error text (for example any message about LAN servers being
     restricted to local clients).

Do not paraphrase errors. Copy them.

## Step 7 — `sv_lan 1` run

If not already set, on the host console run `sv_lan 1`, then restart the map if
required (record whether a restart was needed). Repeat Steps 5–6 if the client
was disconnected.

While playing, watch both `--stats` streams. Record at least:

- the largest `max` seen in each direction,
- which histogram buckets are non-zero,
- any `oversize_dropped` value above zero,
- the first timestamp of any disconnect.

Play for at least 10 minutes, including movement, shooting, and at least one
death/respawn if possible.

## Step 8 — `sv_lan 0` run

Stop the client's `gs join` and the game's connection (keep `gs host` running).
On the host console set `sv_lan 0`, restart the map if required, and repeat
Steps 5–7 with a fresh `gs join`.

Record the outcome separately from the `sv_lan 1` run, including:

- whether the client could connect at all,
- any Steam authentication message,
- whether the connection dropped after authentication,
- any difference in datagram sizes or disconnects.

This is the main test for `docs/ASSUMPTIONS.md` item 1. A result from one
`sv_lan` value says nothing about the other.

## Step 9 — map change

Keep both `gs` processes and the client connected.

1. On the host console, change the map with `changelevel <map>` (or the game's
   own next-map flow). Record the exact command and map name.
2. On the client, record whether:
   - the client stayed connected and loaded the new map,
   - it briefly froze and recovered,
   - it disconnected and needed the `connect` command again.
3. In both `--stats` streams, record:
   - the `max` datagram size around the change,
   - whether any datagram went over 1400 bytes (`>1400` bucket or
     `oversize_dropped`),
   - the peer counters (`active`, `closed`) on the host.

A map change is the most likely moment for oversized GoldSrc datagrams
(assumption 2). This step is the evidence.

## Step 10 — client quit and reconnect

1. Quit Cry of Fear on the client, or disconnect it from the server. Keep
   `gs join` running.
2. Wait **longer than 5 seconds** (the client proxy's source re-learn window,
   assumption 8).
3. Relaunch the game and run the same `connect 127.0.0.1:<port>` line.
4. Record whether the client proxy accepted the new game source, the time to
   reconnect, and any errors.

Also test restarting `gs join` itself and reconnecting, and record whether the
host's `active`/`closed` peer counts change as expected.

## Step 11 — shutdown and cleanup

1. Press Ctrl+C in `gs join`; record whether it prints `shutting down client`
   and exits without a stack trace.
2. Press Ctrl+C in `gs host`; record the same, plus the host proxy's final stats.
3. If `--upnp` was used, record whether `[upnp] mapping deleted` was printed.
4. Check the router's port-mapping table and confirm the entry is gone. If it is
   still there, record its lease and remove it manually.
5. Confirm no `gs` process is left running and the tunnel port is free
   (`netstat -ano | findstr 27050` on Windows, `ss -lunp | grep 27050` on
   Linux).

## Step 12 — collect evidence

Attach to the results:

- the full host and client `--stats` output (all 5 s lines),
- both debug logs if `RUST_LOG=debug` was used,
- the exact `gs probe` output,
- the exact game-console errors,
- router model and firmware, NAT/UPnP status,
- whether the client was on Wi-Fi or wired.

## Pass / fail criteria for Phase 1

Treat the spike as a **pass** only if all of these hold for at least one
`sv_lan` setting:

- the client connects through `gs join` and can play for 10 minutes,
- no datagram is silently lost by the proxies (`oversize_dropped` stays 0); a
  non-zero value must be reported as a failure of the current size limit,
- the map change completes without a permanent disconnect,
- the client can quit and reconnect after the re-learn window,
- Ctrl+C shuts both sides down and removes the UPnP mapping,
- the exact settings, sizes, and errors are recorded.

Anything else is a partial result. Do not report "works with the real game"
from a run that only reached the main menu or only passed A2S_INFO.

## Failure triage

| Symptom | Check first |
|---|---|
| Client cannot connect to the server | host `gs host` running, router/UDP mapping, firewall on 27050, `gs join` target IP:port |
| Game says the server is LAN-only | which `sv_lan` value is active, whether the map was restarted after changing it |
| Connects then drops | host/client `--stats` for `oversize_dropped`, peer `closed` count, both debug logs |
| Map change disconnects | `max` size and `>1400` bucket at the change; capture both logs |
| `gs probe` times out | is the game server actually on 27015, does it implement A2S_INFO, firewall on loopback |
| `--upnp` reports `needs a relay` | ISP CGNAT / double NAT; Phase 1 cannot fix this, record the external address |
| `--upnp` reports `not available` | gateway discovery, UPnP disabled on router, record the exact reason |

## Not covered by this spike

- iroh transport, relay fallback, direct hole punching (Phase 3),
- the Tauri UI (Phase 2),
- more than one remote player against the same host,
- Linux hosts or clients (run the same steps and record the OS; nothing here is
  Windows-specific by design).

