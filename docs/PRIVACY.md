# Telemetry

**Off by default. Nothing is sent unless you turn it on.**

## What the switch does

The setting lives in the app's config directory
(`%APPDATA%\dev.goldsrc.p2p\telemetry.json` on Windows,
`~/.config/dev.goldsrc.p2p/telemetry.json` on Linux) and is written only when
you toggle it. It carries a single field:

```json
{ "enabled": true }
```

With it off (the default, and also the state when the file is missing or
unreadable), the app never constructs an HTTP client for telemetry and never
opens a socket. That is enforced in code (`gs-telemetry`), not by convention: a
disabled reporter holds no sink at all, and a test asserts the disabled path
cannot call one.

Turning it on takes effect immediately; turning it off also drops any session
record in flight, so the rest of that session is not reported.

## What is sent

One report per finished session, at most. The complete payload:

| Field | Type | Example |
| ----- | ---- | ------- |
| `schema` | integer | `1` |
| `appVersion` | string | `"0.1.0"` |
| `os` | enum | `windows`, `linux`, `macOs`, `other` |
| `arch` | enum | `x86_64`, `aarch64`, `other` |
| `transport` | enum | `iroh`, `devUdp` |
| `role` | enum | `host`, `join` |
| `path` | enum | `direct`, `relay`, `plainUdp`, `unknown` |
| `outcome` | enum | `completed`, `degraded`, `noGame`, `connectFailed`, `abandoned` |
| `durationBucket` | integer | `log2` of the session length in seconds (`6` = 64-127 s) |
| `peersBucket` | integer | `log2` of the peak peer count |

That is the whole list, and it is a closed set: the serialized type rejects
unknown fields, and a test fails if a new field is added without this table
being reconsidered.

## What is never sent

No IP address, port, endpoint ID, ticket, room code, peer ID, hostname,
username, file path, game data, packet contents, error message, or identifier
stable across runs. There is no installation ID and no cookie. Durations and
peer counts are bucketed by `log2` so two reports cannot be correlated by their
exact traffic.

## Transport

One HTTPS `POST` to the endpoint compiled into the build
(`GS_TELEMETRY_ENDPOINT` at build time). An `http://` endpoint is refused
outright. The request has a 10 s timeout and is never retried: the first failure
turns reporting off for the rest of the process, so a broken collector cannot
turn into a retry loop or a battery drain.

A build compiled without an endpoint reports nothing even when the switch is on,
and the settings row says so.

## Turning it off completely

Toggle it off in the app, or delete `telemetry.json` (the absence of the file
means off). On Windows, uninstalling with **delete application data** removes the
file; see `docs/PACKAGING.md`.
