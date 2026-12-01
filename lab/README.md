# NAT lab

Two scripts that put the tunnel through real Linux network namespaces with
different NAT behaviours and report measured numbers.

* [`netns.sh`](netns.sh) builds the topology: a relay namespace, a router
  namespace doing NAT for two LANs, and one host and one client namespace.
* [`matrix.sh`](matrix.sh) runs the bench for every NAT pair and prints one
  line per run.

Nothing here touches a physical interface: all links are veth pairs inside
private namespaces, and the relay runs locally over plain HTTP (no PKI in the
lab; production relays use TLS, see `docs/RELAY.md`).

## Requirements

Linux with `iproute2`, `nft`, and root. Then:

```bash
cargo build --release -p gs-transport-iroh --example tunnel_bench
cargo install iroh-relay --version 1.5.0 --features server --locked
```

## Topology

```
gsrelay   10.0.0.4                       iroh-relay on :443 (self-signed)
gsrouter  10.0.0.1 / 192.168.10.1 / 192.168.20.1
gshost    192.168.10.2   NAT "host"
gsclient  192.168.20.2   NAT "client"
```

NAT kinds (applied per LAN in one `nft` postrouting chain):

| kind | nft rule | emulates |
| ---- | -------- | -------- |
| `cone` | `masquerade` | endpoint-independent mapping, symmetric filtering |
| `symmetric` | `masquerade fully-random` | per-packet random source port |
| `cgnat` | `masquerade fully-random` | same as symmetric plus the knowledge that no port is ever forwarded |

## Running

```bash
sudo ./lab/matrix.sh                 # 12 runs: every NAT pair, 1 each
RUNS=5 sudo ./lab/matrix.sh          # 5 runs per pair
sudo ./lab/matrix.sh cone symmetric  # one pair
```

Each run prints a `RESULT {...}` line with:

* `sent` / `echoed` / `loss_percent`
* `p50_ms` / `p95_ms` — tunnel echo latency
* `direct` and `direct_after_ms` — whether the connection migrated to a direct
  path and how long after start
* `path_changes`, `fragments_sent`, `fragments_received`, `reassembled`,
  `reassembly_timeouts`

Teardown is automatic (`trap` in `matrix.sh`, and `sudo ./lab/netns.sh down`).

## Reading the results

`cone`/`cone` should reach `direct: true`. Any pair involving `symmetric` or
`cgnat` may stay on the relay (`direct: false`) — that is the correct outcome,
not a failure: traffic keeps flowing through the relay and the path badge in
the engine shows `Relay`.

## Caveats

* `masquerade fully-random` is a stand-in for symmetric NAT, not a bit-exact
  emulation of a consumer router. Results are relative, not absolute.
* The relay runs on the same machine, so relay RTT is loopback-fast. The lab
  measures path selection and loss, not internet RTT.
* `netem` is not used by default. Add it per interface if you want loss and
  jitter, e.g. `ip netns exec gsrouter tc qdisc add dev v-router-a root netem
  delay 40ms loss 1%`.
