Implement Phase 1: core networking proof of concept. Goal: two machines can complete a Cry of Fear co-op session (including a map change) through a CLI-driven UDP proxy.

## Deliverables

1. **gs-core**: a `Transport` abstraction for datagram transports. Requirements: peer-keyed send/receive of datagrams (`Bytes`), peer up/down events, and a method exposing the transport's maximum datagram size. It must be implementable by both a plain UDP transport now and iroh later without changing gs-proxy. Design the trait yourself and justify it in 5 lines.

2. **gs-transport-udp** (dev-only): plain UDP implementation of `Transport`. Host listens on a tunnel port and identifies peers by source address; client sends to host. Peer-down by explicit BYE message plus keepalive timeout. Unauthenticated, so gate behind `--insecure-dev-transport`.

3. **gs-proxy**:
   - Host mode: per-peer upstream sockets to 127.0.0.1:27015 (configurable), bidirectional forwarding, teardown on peer-down.
   - Client mode: loopback listener, learns the game's source address, forwards both ways, port auto-increment if busy, prints the matching in-game command `connect 127.0.0.1:<port>`.
   - Oversized datagrams (larger than transport max): count, log once per size bucket, and drop. (Fallback comes in Phase 3.)
   - Optional `--stats` flag: every 5 s print per-direction packet count, byte count, max datagram size, and a size histogram (0-128, 129-512, 513-1024, 1025-1200, 1201-1400, >1400). This is for running against the real game.

4. **gs-portmap**: UPnP via `igd-next`. Discover gateway, call GetExternalIPAddress and classify it (private / 100.64.0.0/10 CGNAT / public). If CGNAT or private, skip mapping and report "needs relay". Otherwise add a UDP mapping for the tunnel port with a finite lease, renew before expiry, and delete on shutdown (Ctrl+C and normal exit). Handle UPnP errors 718 (conflict: try another port), 725 (only permanent leases: fall back), and 729 explicitly. Return a status enum: Mapped(external_addr), MappedUnverified, NotAvailable(reason), NeedsRelay(reason).

5. **gs-cli** (`gs`, using clap):
   - `gs host --game-port 27015 --tunnel-port 27050 [--upnp] [--stats] --insecure-dev-transport`
   - `gs join --host <ip:port> --listen-port 27016 [--stats] --insecure-dev-transport`
   - `gs probe --game-port 27015`: send an A2S_INFO query to 127.0.0.1:<port> and print the reply (or timeout). This tests unknown #4.

6. **gs-testkit**:
   - A fake GoldSrc server: UDP echo with configurable reply sizes up to 1400 bytes, answers A2S_INFO with a canned reply, and records the set of distinct source addresses it sees.
   - A traffic generator: N concurrent fake clients at a configurable packet rate and size.
   - A latency bench: measure latency added by the proxy path (client -> client proxy -> transport -> host proxy -> fake server and back) at 1000 pps for 60 s, reporting p50/p95/p99 and loss.

7. **Tests**:
   - Integration test: 4 concurrent clients, each with a distinct source tuple observed by the fake server, with no cross-talk between peers.
   - Peer disconnect cleans up its upstream socket.
   - Oversize packets are counted and dropped, not crashed on.
   - Port-busy auto-increment on the client.
   - Unit tests for CGNAT/private/public classification.

8. **docs/ASSUMPTIONS.md** and **docs/SPIKE0.md**: SPIKE0.md is a step-by-step manual test plan for running two real machines with Cry of Fear. It must cover how to host, which settings to try (sv_lan 1 and sv_lan 0), how to run with `--stats`, a map-change test, and what to record (max datagram size, any disconnects, errors shown in the game console).

## Definition of done
- Everything builds on Windows 11 and Linux (state which you actually tested).
- `cargo fmt`, `cargo clippy -- -D warnings`, `cargo test` are clean.
- The latency bench runs and you report the numbers you measured. Do not estimate them.
- Part A's "Not verified" list is filled in honestly.

Stop after Phase 1 and wait for my review.