# Self-hosting the iroh relay

The relay is what makes "one click" work when both sides are behind NAT. It never
sees game traffic: iroh always encrypts and authenticates endpoint-to-endpoint
(QUIC + TLS with the endpoints' ed25519 keys), so the relay only forwards
encrypted packets it cannot read or forge.

You need **one** relay for your friend group. Everything below runs on a small
VPS (1 vCPU / 512 MB is plenty for a handful of players).

## What the relay needs

| Port | Protocol | Purpose |
| ---- | -------- | ------- |
| 443  | TCP      | HTTPS/WebSocket relay transport (the only port clients normally use) |
| 80   | TCP      | ACME HTTP-01 challenge + redirect to 443 |
| 3478 | UDP      | QUIC address discovery (QAD), optional but recommended |
| 9090 | TCP      | metrics, bind to localhost only |

A DNS `A`/`AAAA` record pointing at the box is required: iroh verifies the relay's
TLS certificate, and the certificate is for that hostname.

## Option A: Docker

```bash
mkdir -p /opt/iroh-relay && cd /opt/iroh-relay
cat > iroh-relay.toml <<'EOF'
enable_relay = true
http_bind_addr = "[::]:80"
enable_quic_addr_discovery = true

[tls]
# iroh-relay obtains and renews a Let's Encrypt certificate itself.
hostname = "relay.example.org"
contact = "admin@example.org"
cert_mode = "LetsEncrypt"

[limits]
# Per-connection forwarding limits. Raise for larger groups.
max_connections = 512
EOF

docker run -d --name iroh-relay --restart unless-stopped \
  --network host \
  -v /opt/iroh-relay:/data \
  n0computer/iroh-relay:1.5.0 \
  --config-path /data/iroh-relay.toml
```

`--network host` keeps the QUIC/UDP address discovery working; behind Docker's
default bridge it would advertise a private address, which is harmless but makes
direct-path dialing slower.

> Verify the image tag exists before relying on it:
> `docker manifest inspect n0computer/iroh-relay:1.5.0`. If it does not, use
> `n0computer/iroh-relay:latest` or build from the `iroh-relay` crate
> (`cargo install iroh-relay --version 1.5.0 --features server`).

## Option B: systemd, no Docker

```bash
cargo install iroh-relay --version 1.5.0 --features server --locked
```

`/etc/iroh-relay.toml`:

```toml
enable_relay = true
http_bind_addr = "[::]:80"
enable_quic_addr_discovery = true

[tls]
hostname = "relay.example.org"
contact = "admin@example.org"
cert_mode = "LetsEncrypt"

[limits]
max_connections = 512
```

`/etc/systemd/system/iroh-relay.service`:

```ini
[Unit]
Description=iroh relay
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/iroh-relay --config-path /etc/iroh-relay.toml
Restart=always
RestartSec=3
DynamicUser=yes
StateDirectory=iroh-relay
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes

[Install]
WantedBy=multi-user.target
```

```bash
systemctl daemon-reload && systemctl enable --now iroh-relay
journalctl -u iroh-relay -f
```

## Option C: TLS terminated by a reverse proxy

If Caddy/nginx already owns 443, run the relay on plain HTTP behind it and let
the proxy handle certificates:

```toml
enable_relay = true
http_bind_addr = "127.0.0.1:3340"
enable_quic_addr_discovery = false
```

Caddyfile:

```
relay.example.org {
    reverse_proxy 127.0.0.1:3340
}
```

The relay speaks plain WebSocket when TLS is terminated upstream, so this works,
but you lose QUIC address discovery (direct dialing still works via hole
punching).

## Restricting access

Set a shared secret to stop strangers from using your relay for bandwidth:

```bash
export IROH_RELAY_ACCESS_TOKEN="$(head -c 32 /dev/urandom | base64)"
```

and in the config:

```toml
[access]
access_token = { env = "IROH_RELAY_ACCESS_TOKEN" }
```

Both peers then pass the same token:

```bash
gs host --iroh --relay https://relay.example.org --relay-token-file ~/.config/gs/relay-token
gs join --iroh --relay https://relay.example.org --relay-token-file ~/.config/gs/relay-token --ticket "..."
```

Without the token the relay rejects the WebSocket upgrade with 401.

### Token lifetime and rotation

`iroh-relay` 1.5.0 supports **one static `access_token`** per relay process.
There is no per-token expiry claim and no second, overlapping token, so
"expiring" a relay token in this version means **rotating it**:

1. Generate a new value and write it to every client's token file
   (`gs` reads the file at start, so a running session keeps working until it
   restarts; `--relay-token-file` exists precisely so the token is never on a
   command line).
2. Update the relay's secret and restart it
   (`systemctl restart iroh-relay`, or `docker restart iroh-relay`).
   The only reloading machinery in 1.5.0 covers TLS certificates
   (cert_mode = "Reloading", src/server/resolver.rs), not access tokens, so the
   process must be restarted for a new token to take effect.
3. Old clients now get 401; they pick up the new file on their next start.

Because a restart interrupts relayed connections for a few seconds, rotate at a
quiet moment. A short lifetime (a week is plenty for a friend group, and a cron
job or systemd timer can do it) bounds the exposure if one machine leaks the
token.

Clients see a 401 as a connection failure, not as a silent downgrade: the
session stops with an error rather than falling back to an unauthenticated path.

The **signal server** has its own token with a real rotation story that needs no
restart; see `docs/SIGNAL.md`.

## Pointing the app at your relay

Relay URLs are always explicit on the command line (and in the UI's advanced
section). No relay URL anywhere means iroh's public default relays are used,
which is fine for testing but not something to depend on.

```bash
gs host --iroh --relay https://relay.example.org
```

The scheme decides the transport: `https` uses TLS (what you want in
production), `http` connects without TLS. The NAT lab uses `http` deliberately
because it has no PKI; do not run a public relay without TLS.

Verify it works:

```bash
curl -sS -o /dev/null -w '%{http_code}\n' https://relay.example.org/  # expect 200/426
ss -lunp | grep 3478                                                   # optional QAD
```

## Troubleshooting

| Symptom | Cause |
| ------- | ----- |
| Peer stays on `Relay` forever | Expected behind symmetric NAT/CGNAT. Traffic keeps working; the direct path is simply impossible. |
| `handshake failed` both sides | Relay TLS certificate or clock skew on the VPS. |
| 401 on connect | `access_token` set on the relay but not passed by the client. |
| Rooms work but no direct upgrade | UDP 3478 blocked, or the OS firewall drops outbound UDP. |
