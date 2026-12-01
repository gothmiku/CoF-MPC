# NAT lab: measured path selection

How to reproduce, and what has actually been measured so far.

## Status

**Not run yet.** The scripts exist and pass `bash -n`, but the machine this was
developed on had no Linux Rust toolchain, so no numbers have been produced. The
table below is a placeholder with the expected shape; it must be replaced with
real output before anything is claimed about NAT traversal.

| host NAT | client NAT | runs | loss % | p50 ms | p95 ms | direct | direct_after_ms |
| -------- | ---------- | ---- | ------ | ------ | ------ | ------ | --------------- |
| cone | cone | 0 | – | – | – | – | – |
| cone | symmetric | 0 | – | – | – | – | – |
| symmetric | cone | 0 | – | – | – | – | – |
| symmetric | symmetric | 0 | – | – | – | – | – |
| cgnat | cone | 0 | – | – | – | – | – |
| cone | cgnat | 0 | – | – | – | – | – |

## Method

```bash
cargo build --release -p gs-transport-iroh --example tunnel_bench
cargo install iroh-relay --version 1.5.0 --features server --locked

RUNS=5 sudo ./lab/matrix.sh              # every pair, 5 runs each
sudo ./lab/matrix.sh cone symmetric      # one pair
```

Topology (`lab/netns.sh`), all inside network namespaces:

```
gsrelay   10.0.0.4                        iroh-relay on :443, throw-away cert
gsrouter  10.0.0.1 / 192.168.10.1 / 192.168.20.1
gshost    192.168.10.2   NAT "host"
gsclient  192.168.20.2   NAT "client"
```

NAT kinds are one `nft` postrouting rule per LAN:

| kind | rule | emulates |
| ---- | ---- | -------- |
| `cone` | `masquerade` | endpoint-independent mapping |
| `symmetric` | `masquerade fully-random` | per-packet random source port |
| `cgnat` | `masquerade fully-random` | symmetric, and nothing is ever port-forwarded |

The bench is the tunnel only (`tunnel_bench host` echoes, `tunnel_bench client`
sends `--count` datagrams of `--size` bytes at `--interval-ms`). It reports:

```
RESULT {"sent":300,"echoed":300,"loss_percent":0.00,"elapsed_ms":...,"p50_ms":...,
        "p95_ms":...,"direct":true,"direct_after_ms":...,
        "path_changes":1,"fragments_sent":0,"fragments_received":0,
        "reassembled":0,"reassembly_timeouts":0}
```

`direct:true` plus `direct_after_ms` is the relay-to-direct upgrade the engine
shows as a path badge; `direct:false` means the connection stayed on the relay,
which is still a working tunnel.

## Reproducing a fragmenting run

`--size` above the QUIC datagram budget forces tunnel fragmentation:

```bash
sudo ./lab/matrix.sh cone cone   # edit SIZE=4000 in the environment instead
SIZE=4000 COUNT=200 sudo ./lab/matrix.sh cone cone
```

`fragments_sent`, `fragments_received` and `reassembled` then become non-zero,
and `loss_percent` starts reflecting per-fragment loss (one lost fragment loses
one application datagram; the reassembler never blocks the stream).

## Caveats

* `masquerade fully-random` is a stand-in for symmetric NAT, not a bit-exact
  clone of a consumer router. Treat the results as relative, not absolute.
* The relay is local, so relay-path RTT is loopback-fast. The lab measures path
  selection, loss and reassembly, not internet latency.
* The lab relay is plain HTTP (`http://relay.gslab`) because the lab has no
  PKI; iroh only uses TLS for `https`/`wss` relay URLs. Do not copy that to a
  public deployment.
* `netem` is not applied by default. To add delay and loss:
  `ip netns exec gsrouter tc qdisc add dev v-router-a root netem delay 40ms loss 1%`.
* The lab needs root, `nft` and `iproute2`, and creates and deletes four network
  namespaces per run.
