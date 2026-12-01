# Self-hosting the signal server

`gs-signal-server` turns a long `endpoint…` ticket into an 8-character room
code. It never relays game traffic; it only maps a short code to a ticket, and
only **after the host approves** that specific join.

## Running it

```bash
cargo install --path crates/gs-signal-server --locked
gs-signal-server --bind 0.0.0.0:8080 --tls-cert /etc/gs/cert.pem --tls-key /etc/gs/key.pem
```

Without `--tls-cert/--tls-key` it serves plain HTTP and warns: terminate TLS at
Caddy/nginx or point it at certificates, but never expose plain HTTP to the
internet.

State is in memory only. A restart drops every room; hosts re-register, which is
what the 120 s room TTL already assumes.

## Room codes in the app

The desktop app can share an **8-character room code** instead of a long ticket.
It needs a signal server both players can reach; the ticket path keeps working
with no server at all (Join → Ticket).

The app resolves the server URL in this order, first match wins:

1. `signal.conf` in the app config directory — one line with the base URL
   (`https://signal.example.org`), optionally followed by a second line
   `token <shared server token>`. This file lets an installed app be pointed at
   a self-hosted server without a rebuild.
2. The `GS_SIGNAL_URL` environment variable (same `url [token]` format).
3. The `GS_SIGNAL_URL` value baked in at build time.

With none of these, the Host panel says room codes are off and offers the
ticket instead.

**Join approval is automatic** while the host window is hosting: the host
registers its ticket under a code, renews the code every 30 s, and approves each
join request as it arrives. The server still only releases a ticket for a join it
recorded, the code expires 120 s after the host stops renewing it, and stopping
the session deletes the room immediately. Auto-approval does not make the tunnel
open: a joiner still needs a live code.

### Pointing at a self-hosted relay

`GS_RELAY_URL` (one URL, or several separated by commas) baked in at build time
switches the iroh endpoint from iroh's public relays to yours:

```bash
GS_SIGNAL_URL=https://signal.example.org GS_RELAY_URL=https://relay.example.org \
  cargo tauri build --config crates/gs-app/tauri.release.conf.json
```

## The server token

By default the server is open (fine for a LAN or for a reverse proxy that
authenticates). To require a shared secret:

```bash
printf '%s' "$(head -c 32 /dev/urandom | base64)" > /etc/gs/signal-token
chmod 640 /etc/gs/signal-token
gs-signal-server --api-token-file /etc/gs/signal-token --api-token-reload-secs 60
```

Clients present it on every guarded route:

```bash
gs host --iroh --signal https://signal.example.org --signal-token-file ~/.config/gs/signal-token
gs join --iroh --signal https://signal.example.org --signal-token-file ~/.config/gs/signal-token --room ABCD-EFGH
```

`--api-token` (a literal) exists for quick tests and logs a warning; it appears
in the process list, so a file is the supported form.

### Which routes need it

| Route | Token |
| ----- | ----- |
| `GET /healthz`, `GET /metrics` | none |
| `GET /v1/rooms/{code}` | none: a joiner must resolve a code first; rate limited, never returns a ticket |
| `POST /v1/rooms` | server token |
| `POST /v1/rooms/{code}/join` | server token |
| `POST /v1/rooms/{code}/renew`, `DELETE /v1/rooms/{code}` | server token |
| `GET /v1/rooms/{code}/joins` (host long poll) | server token |
| `POST /v1/joins/{id}/approve` | server token |
| `GET /v1/joins/{id}` (joiner poll) | join secret (`X-GS-Join-Secret`), not the server token |

## Expiry and rotation

Two different lifetime questions, two different mechanisms:

* **The server token** is an operator secret with no `exp` claim of its own.
  Its lifetime is enforced by rotation: the server re-reads the file every
  `--api-token-reload-secs` seconds (60 by default) and uses the new value
  immediately, with no restart and no dropped connections. To expire tokens on a
  schedule, reissue the file on that schedule (a systemd timer or cron job) and
  distribute it to clients. An empty or unreadable file keeps the previous
  value, so an interrupted write cannot lock everyone out.
* **Approval grants** do expire, inside the protocol: a host approval releases
  the ticket for `--join-ttl-secs` (30 s by default). After that the ticket
  cannot be fetched any more and the joiner must ask again. Room codes expire
  after `--room-ttl-secs` (120 s) unless the host renews them.

## Rate limits and capacity

All limits are per client IP unless noted, over a 60 s window:

| Flag | Default | What it bounds |
| ---- | ------- | -------------- |
| `--create-per-min` | 5 | room creation |
| `--join-per-min` | 10 | join requests |
| `--lookup-per-min` | 30 | room lookups |
| `--approve-per-min` | 60 | host approve/deny decisions (bounds a stolen room token) |
| `--max-pending` | 8 | pending joins per room |
| `--max-rooms` | 10000 | live rooms server-wide |
| `--max-waiters` | 512 | long polls parked at once, server-wide |

`--max-waiters` matters most: a long poll parks a task for up to 25 s and costs
an anonymous client almost nothing, so the cap is what keeps a handful of
clients from exhausting the server. A request beyond the cap gets
`429 too_many_waiters` instead of being parked.

Behind a reverse proxy, every request appears to come from the proxy, which
collapses the per-IP limits into a global one. Terminate TLS *and* forward the
client address, or rely on the proxy's own rate limiting.

## Metrics

```bash
gs-signal-server --metrics-bind 127.0.0.1:9090
```

serves Prometheus text at `/metrics` on its own listener (loopback by default,
unauthenticated, never on the public port unless you choose to). Series:
`gs_signal_rooms`, `gs_signal_pending_joins`, `gs_signal_waiters`,
`gs_signal_rate_limited_total`, `gs_signal_waiter_refusals_total`.

## systemd unit sketch

```ini
[Unit]
Description=GoldSrc P2P signal server
After=network-online.target

[Service]
ExecStart=/usr/local/bin/gs-signal-server \
  --bind 127.0.0.1:8080 --api-token-file /etc/gs/signal-token \
  --metrics-bind 127.0.0.1:9090
DynamicUser=yes
StateDirectory=gs-signal
ProtectSystem=strict
ProtectHome=yes
NoNewPrivileges=yes

[Install]
WantedBy=multi-user.target
```

Run it unelevated behind Caddy (`signal.example.org { reverse_proxy
127.0.0.1:8080 }`): it needs no privileged port and no root.
