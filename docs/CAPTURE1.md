# Real Cry of Fear traffic: capture measurements

Analysis-only record. Two packet captures were taken on the machine that hosts the
Cry of Fear listen server (Windows 11, UDP 27015), with no proxy, no tunnel and no
VPN in the path: this is the unmodified game's own traffic on a LAN. Files:
`captures/1.pcapng` and `captures/2.pcapng`. No code was changed and no live capture
was run for this document.

Purpose: this is the first measurement of what GoldSrc/CoF actually puts in a UDP
datagram, which `docs/ASSUMPTIONS.md` item 2 has been guessing at ("~1.2-1.4 KB").
It is *not* a proxy benchmark and it does not validate the tunnel.

## Tooling and definitions

- TShark (Wireshark) 4.6.10, driven from WSL against the Windows install at
  `C:\Program Files\Wireshark\tshark.exe`.
- **Payload** everywhere below = `udp.length - 8` (UDP header removed).
- **On-wire bytes** = `frame.len` (Ethernet II, 14-byte header, no VLAN tag, IPv4).
- **Relative time** is relative to the first frame of that file. Absolute timestamps
  are the capture clock, local time UTC+03:00 (date 2026-11-21).
- **Packets per second** means UDP packets on the game flow. Averages are
  `packets / (last game packet - first game packet)`; peaks are reported both as the
  busiest integer-aligned second and as the busiest sliding 1.000 s window.

## Traffic identification

| Role | Endpoint | Evidence |
|---|---|---|
| Game client | `192.168.1.116:27005` | standard GoldSrc client port, only peer of 27015 |
| Game server (host) | `192.168.1.102:27015` | listens on 27015, same host does SSDP/STUN/Steam traffic |

Both captures contain exactly one game flow; nothing else talks to port 27015, and no
other source address appears on it (verified per file). Everything else in the files
was excluded from the numbers below:

| Capture | File frames | File duration | UDP frames | Game-flow UDP frames | Non-game UDP |
|---|---|---|---|---|---|
| `1.pcapng` | 587 | 18.343 s | 517 | 502 | 15 (8 STUN to `20.202.1.1:3478`, 7 Steam to `146.66.155.54:27017`) |
| `2.pcapng` | 566 | 15.602 s | 470 | 450 | 20 (6 STUN, 8 SSDP/`239.255.255.250`, 4 SSDP replies from `192.168.1.100`, 2 Steam) |

The files also contain Steam TCP/TLS, ARP and ICMPv6 frames; none of that is game
traffic. The game flow itself spans 11.882 s in capture 1 and 12.766 s in capture 2.

Both files start *mid-connection*: there are zero connectionless `FF FF FF FF`
packets anywhere (checked over all UDP in both files), so no A2S_INFO query, no
connect challenge and no `queryport` traffic is present. That is why item 4 of
`ASSUMPTIONS.md` stays unverified.

## 1. Packet counts per direction

| Capture | Direction | Packets | On-wire bytes | UDP payload bytes |
|---|---|---|---|---|
| `1.pcapng` | client -> server | 270 | 21,633 | 10,293 |
| `1.pcapng` | server -> client | 232 | 124,206 | 114,462 |
| `1.pcapng` | **total** | **502** | **145,839** | **124,755** |
| `2.pcapng` | client -> server | 266 | 20,509 | 9,337 |
| `2.pcapng` | server -> client | 184 | 32,732 | 25,004 |
| `2.pcapng` | **total** | **450** | **53,241** | **34,341** |

First thing to note: the client sends *more packets*, the server sends *far more
data* - in capture 1 the server->client direction carries 5.7x the on-wire bytes
(124,206 vs 21,633) and 11.1x the UDP payload (114,462 vs 10,293) with 38 fewer
packets.

## 2. Max UDP payload size per direction

| Capture | Direction | min | mean | max | max at frame |
|---|---|---|---|---|---|
| `1.pcapng` | client -> server | 21 | 38.12 | **72** | 76 |
| `1.pcapng` | server -> client | 37 | 493.37 | **740** | 66 |
| `2.pcapng` | client -> server | 16 | 35.10 | **88** | 528 |
| `2.pcapng` | server -> client | 16 | 135.89 | **1042** | 408 |

In UDP-header terms the largest datagram seen in the whole exercise is
`udp.length = 1050` (1042 B payload). On the wire that frame is 1084 B. The largest
client->server datagram is `udp.length = 96`.

## 3. Payload size histogram

Buckets on the UDP payload. Both captures, both directions.

**capture 1 (`1.pcapng`)**

| Payload bucket | client -> server | server -> client | total |
|---|---|---|---|
| 0-128 | 270 | 43 | 313 |
| 129-512 | 0 | 2 | 2 |
| 513-1024 | 0 | 187 | 187 |
| 1025-1200 | 0 | 0 | 0 |
| 1201-1400 | 0 | 0 | 0 |
| >1400 | 0 | 0 | 0 |
| **total** | **270** | **232** | **502** |

**capture 2 (`2.pcapng`)**

| Payload bucket | client -> server | server -> client | total |
|---|---|---|---|
| 0-128 | 266 | 166 | 432 |
| 129-512 | 0 | 3 | 3 |
| 513-1024 | 0 | 1 | 1 |
| 1025-1200 | 0 | 14 | 14 |
| 1201-1400 | 0 | 0 | 0 |
| >1400 | 0 | 0 | 0 |
| **total** | **266** | **184** | **450** |

Every client->server datagram in both files is <= 88 B payload. The two empty upper
buckets (1201-1400 and >1400) are the interesting part for item 2 of
`ASSUMPTIONS.md`: nothing in these 952 game packets is close to 1200 B.

## 4. IP fragmentation

| Capture | Fragmented packets (`ip.flags.mf == 1` or `ip.frag_offset > 0`) |
|---|---|
| `1.pcapng` | **0** |
| `2.pcapng` | **0** |

Zero fragments, and zero continuation fragments in the field dumps. On a 1500-byte
LAN MTU there was nothing to fragment, which is consistent with the 1084-byte largest
frame.

## 5. Packets per second

Averages over the game-flow span; peaks as described under "Tooling".

| Capture | Direction | average pps | peak, aligned 1 s | peak, sliding 1 s |
|---|---|---|---|---|
| `1.pcapng` | client -> server | 22.72 | 29 | 29 |
| `1.pcapng` | server -> client | 19.52 | 20 | 21 |
| `1.pcapng` | **combined** | **42.25** | **49** | **50** |
| `2.pcapng` | client -> server | 20.84 | 25 | 31 |
| `2.pcapng` | server -> client | 14.41 | 20 | 20 |
| `2.pcapng` | **combined** | **35.25** | **43** | **45** |

Per-second detail (packet counts match `-z io,stat,1,"udp.port==27015"` exactly; `maxP`
is the largest UDP payload in that second).

**capture 1**

| s | C->S pkts | C->S maxP | S->C pkts | S->C maxP |
|---|---|---|---|---|
| 0 | 29 | 55 | 17 | 674 |
| 1 | 22 | 72 | 18 | 740 |
| 2 | 29 | 63 | 20 | 664 |
| 3 | 28 | 59 | 20 | 649 |
| 4 | 22 | 70 | 19 | 656 |
| 5 | 23 | 69 | 20 | 599 |
| 6 | 27 | 63 | 20 | 589 |
| 7 | 18 | 64 | 20 | 586 |
| 8 | 18 | 59 | 20 | 584 |
| 9 | 17 | 54 | 20 | 584 |
| 10 | 18 | 56 | 20 | 586 |
| 11 | 19 | 56 | 18 | 585 |

**capture 2**

| s | C->S pkts | C->S maxP | S->C pkts | S->C maxP |
|---|---|---|---|---|
| 0 | 21 | 67 | 16 | 74 |
| 1 | 21 | 56 | 16 | 56 |
| 2 | 21 | 70 | 16 | 55 |
| 3 | 21 | 68 | 19 | 139 |
| 4 | 20 | 57 | 20 | 71 |
| 5 | 21 | 68 | 19 | 71 |
| 6 | 21 | 63 | 20 | 73 |
| 7 | 21 | 69 | 19 | 79 |
| 8 | 21 | 69 | 9 | 76 |
| 9 | 25 | 47 | 6 | 1042 |
| 10 | 25 | 16 | 3 | 1042 |
| 11 | 24 | 46 | 19 | 1042 |
| 12 | 4 | 88 | 2 | 39 |

Rates are low and steady: the downstream stream is a 20 Hz snapshot cadence in
capture 1, and the fastest sustained rate anywhere is the 30 Hz (33.3 ms spacing)
client ACK train in capture 2's second 9-12. Peak burst is ~50 pps combined, which is
one to two orders of magnitude below the 1000 pps the proxy bench already covers.

## 6. Ten largest packets

**capture 1 (`1.pcapng`)**: all server -> client, all inside the first ~4.7 s.

| # | payload (B) | udp.length | frame.len | dir | frame | rel time (s) | timestamp |
|---|---|---|---|---|---|---|---|
| 1 | 740 | 748 | 782 | S->C | 66 | 1.183 | 2026-11-21T19:28:50.447191200+0300 |
| 2 | 676 | 684 | 718 | S->C | 83 | 1.673 | 2026-11-21T19:28:50.937079000+0300 |
| 3 | 674 | 682 | 716 | S->C | 23 | 0.500 | 2026-11-21T19:28:49.764051400+0300 |
| 4 | 666 | 674 | 708 | S->C | 85 | 1.723 | 2026-11-21T19:28:50.987093700+0300 |
| 5 | 664 | 672 | 706 | S->C | 129 | 2.523 | 2026-11-21T19:28:51.787077600+0300 |
| 6 | 656 | 664 | 698 | S->C | 229 | 4.193 | 2026-11-21T19:28:53.457202600+0300 |
| 7 | 653 | 661 | 695 | S->C | 254 | 4.703 | 2026-11-21T19:28:53.967277200+0300 |
| 8 | 651 | 659 | 693 | S->C | 234 | 4.293 | 2026-11-21T19:28:53.557212000+0300 |
| 9 | 649 | 657 | 691 | S->C | 207 | 3.833 | 2026-11-21T19:28:53.097231800+0300 |
| 10 | 649 | 657 | 691 | S->C | 249 | 4.543 | 2026-11-21T19:28:53.807223900+0300 |

**capture 2 (`2.pcapng`)**: ten of the fourteen 1042-byte chunks, all inside a 2 s
window at the end of the capture.

| # | payload (B) | udp.length | frame.len | dir | frame | rel time (s) | timestamp |
|---|---|---|---|---|---|---|---|
| 1 | 1042 | 1050 | 1084 | S->C | 408 | 9.450 | 2026-11-21T19:35:22.819790600+0300 |
| 2 | 1042 | 1050 | 1084 | S->C | 422 | 9.816 | 2026-11-21T19:35:23.185778200+0300 |
| 3 | 1042 | 1050 | 1084 | S->C | 425 | 9.876 | 2026-11-21T19:35:23.245497000+0300 |
| 4 | 1042 | 1050 | 1084 | S->C | 429 | 9.964 | 2026-11-21T19:35:23.333312700+0300 |
| 5 | 1042 | 1050 | 1084 | S->C | 453 | 10.759 | 2026-11-21T19:35:24.128592200+0300 |
| 6 | 1042 | 1050 | 1084 | S->C | 464 | 11.113 | 2026-11-21T19:35:24.481984100+0300 |
| 7 | 1042 | 1050 | 1084 | S->C | 467 | 11.173 | 2026-11-21T19:35:24.542123600+0300 |
| 8 | 1042 | 1050 | 1084 | S->C | 471 | 11.243 | 2026-11-21T19:35:24.611988300+0300 |
| 9 | 1042 | 1050 | 1084 | S->C | 475 | 11.313 | 2026-11-21T19:35:24.682162000+0300 |
| 10 | 1042 | 1050 | 1084 | S->C | 480 | 11.413 | 2026-11-21T19:35:24.782045200+0300 |

### Do they line up with connecting or with a map change?

- **Capture 1**: the biggest packets sit at t = 0.06-2.52 s and t = 3.8-4.7 s, i.e.
  right at the start of the in-game stream, and the downstream size drifts down from
  740 B to a ~570-590 B steady state by t ~ 7 s. That is the shape you get when a
  client has *just* connected and the server sends full/baseline snapshot data until
  delta compression has something to diff against. The capture begins mid-connection
  (no `FF FF FF FF` handshake), so the connect burst itself is not in the file.
- **Capture 2**: the large packets are *not* at the start. They form one burst at
  t = 9.45-11.77 s of a 12.77 s flow, with a 953 B tail packet at 11.773 s, and
  during that burst the downstream packet rate drops (S->C 20 pps -> 6, 3) while the
  client stops sending game data and emits only 16-byte packets at 30 Hz.
  That is not a snapshot stream, it is a rate-limited chunked transfer: 14 identical
  1042-byte chunks plus a short tail, acked packet by packet. In GoldSrc terms the
  usual cause is a reliable resource download (signon / map-change precache) at the
  client's `rate` limit. See the next section for the evidence.

## Size clusters, and what the 1042-byte burst is

Most-frequent payload sizes (count x size) per direction:

| Capture | dir | clusters |
|---|---|---|
| 1 | C->S | 34 x32, 32 x28, 36 x22, 33 x21, 29 x20, 40 x19 - a tight 29-41 B band |
| 1 | S->C | **571 x52**, 627 x11, 575 x9, 628 x8, 572 x8, 570 x7 - a 570-643 B band |
| 2 | C->S | 16 x65, 34 x23, 32 x20, 30 x20, 48 x14 - the 16 B ones are ACK-only |
| 2 | S->C | 51 x14, **1042 x14**, 16 x10, then 64, 55, 54, 45, 52 - bimodal |

Evidence that capture 2's 1042-byte packets are one chunked stream, not snapshots:

1. Payload size is *identical* on all 14 (1042 B, then a 953 B final chunk).
   Snapshots vary with entity deltas; a chunked transfer fills a fixed chunk size.
2. The first 4 payload bytes are a little-endian counter that increments by exactly
   1 per chunk: `b0 01 00 c0`, `b1 01 00 c0`, `b2 01 00 c0`, `b3 01 00 c0`,
   `b4 01 00 c0`, then `b9`, `ba`, `bc`, `be`, `c0`, `c1`, `c3`, `c5`, `c7`,
   `c8 01 00 c0` (the gaps are where other frames interleave, not loss).
3. The client goes quiet and answers with 65 packets of exactly 16 B payload, one
   every 33.3 ms (30 Hz), spanning t = 9.462-11.804 s - the same window as the
   chunks. Their second 4-byte field tracks the server counter (`b0 01 00 00` acks
   `b0 01 00 c0`), so they are pure ACKs, not `usercmd`s. Capture 1 has zero client
   packets that small, because there the client is actually playing.
4. Chunk spacing is 60-100 ms at 1042 B, i.e. ~11-17 KB/s, averaging ~15 KB/s over
   the burst - the signature of a rate cap, not of a fixed tick.

So the single biggest datagram in the dataset is a download/metadata chunk, not a
gameplay snapshot. Gameplay snapshots top out at 740 B (capture 1), with a steady
state of ~570-640 B at 20 Hz.

## Cross-checks

The awk reduction of the raw field dumps was cross-checked against independent
tshark aggregations; the numbers agree exactly:

- `-z conv,udp` and `-z endpoints,udp`: 270 / 232 (capture 1), 266 / 184 (capture 2).
- `udp.srcport==27005` vs `udp.srcport==27015` frame counts: the same four numbers.
- `udp.length` sorted per direction: 748 (S->C, cap 1), 80 (C->S, cap 1),
  1050 (S->C, cap 2), 96 (C->S, cap 2), i.e. 740 / 72 / 1042 / 88 B payload.
- `-z io,stat,1,"udp.port==27015"` per-second frame counts match the per-second
  tables row for row (46, 40, 49, 48, 41, 43, 47, 38, 38, 37, 38, 37 for capture 1;
  37, 37, 37, 40, 40, 40, 41, 40, 30, 31, 28, 43, 6 for capture 2).
- Fragmentation numbers come straight from tshark display filters, not from awk.

## Surprising findings

1. **The direction asymmetry is inverted from intuition.** The client sends *more
   packets* (270 vs 232, 266 vs 184) but the server sends 5.7x the on-wire bytes in
   capture 1 (124 KB vs 22 KB; 11x in payload). Any per-packet assumption ("server is
   chatty, client is quiet") is wrong.
2. **The 1201-1400 and >1400 payload buckets are empty.** Nothing in 952 game packets
   came within 150 B of 1200 B. The 1.2-1.4 KB figure in assumption 2 was pessimistic.
3. **The biggest packets are not gameplay.** All 14 packets at 1042 B are one
   rate-limited chunked transfer with a counter incrementing by 1, and during it the
   client sends nothing but 16-byte ACKs at 30 Hz. If Phase 3 sizes its buffers from
   "the largest packet", it is sizing for a download, not for snapshots.
4. **They land mid-flow, not at connect.** In capture 2 the burst starts 9.45 s into a
   12.77 s flow. Anyone expecting the big packets at t = 0 or at a "map change
   moment" would miss it; it is not distinguishable from a snapshot stream by size
   alone, only by the fixed size plus the ACK behavior.
5. **Downstream mean payload differs 3.6x between the two captures** (493 B in capture
   1 vs 136 B in capture 2, at 19.5 vs 14.4 packets/s). Snapshot size tracks how much
   entity state changes, so one capture is not a sizing oracle.
6. **Snapshot sizes cluster tightly**: 52 packets at exactly 571 B and the rest in
   570-643 B, at a clean 20 Hz (50 ms). That looks like a fixed cap/padding at the
   engine's snapshot limit rather than organic variation.
7. **The uplink is tiny**: 29-88 B per datagram, ~35 B mean, ~21 pps. A 6-byte tunnel
   frame plus IPv4/UDP headers is a large fraction of that payload, so proxy overhead
   on the client->host leg is not negligible in relative terms (it is only ~9-10 KB of
   payload per 12 s session in absolute terms).
8. **No connectionless traffic at all.** Zero `FF FF FF FF` packets in either file, so
   these captures say nothing about A2S_INFO (assumption 4) or about the connect
   handshake; both captures start mid-session.

## Bearing on `ASSUMPTIONS.md` item 2

Measured, real Cry of Fear, LAN, one client, 2026-11-21:

- Largest UDP payload anywhere: **1042 B** (server -> client), `udp.length` 1050,
  1084 B on the wire, inside a chunked download burst.
- Largest gameplay payload: **740 B**, typical 570-643 B.
- Largest client -> server payload: **88 B**, typical 29-41 B.
- **Zero** packets in the 1201-1400 and >1400 buckets, **zero** IP fragments.

So "~1.2-1.4 KB" was pessimistic for this dataset: everything fits below 1200 B,
which is the budget a QUIC datagram has after headers on a 1280-byte path. No
app-level fragmentation would have been needed for any packet observed here.

Caveats that keep this from being a proof (see "Not verified"):

- One client, two ~12 s LAN captures, one server configuration.
- The 1042 B chunk size is probably a property of the transfer path (client `rate`,
  `sv_maxrate`, chunk size), not a protocol constant, so a differently configured
  server or a larger download could produce other sizes. Untested.
- No map change *of a map the client did not already have* was captured from its
  first packet; the burst is *inferred* to be a map-change/resource download.

## Not verified

- Whether the 1042 B burst really is a resource download triggered by a map change.
  It is an inference from size constancy, the incrementing chunk counter and the
  ACK-only client behaviour; no game log, console output or `sv_downloadurl` state
  was captured.
- Whether chunk size, snapshot size and rates change with player count, map,
  `rate` / `cl_updaterate` / `cl_cmdrate` / `sv_maxrate` settings.
- Whether any packet ever exceeds 1042 B in real play (longer sessions, bigger maps,
  more players, demo recording, sprays, chat).
- WAN/MTU behaviour: both captures are Ethernet with a 1500-byte MTU, single LAN,
  no router, no NAT.
- Anything about the proxy, the tunnel or QUIC: not exercised here at all. The
  loopback bench (assumption 16) remains the only proxy-path evidence and still says
  nothing about the real game.
- Assumption 4 (A2S_INFO): both captures contain zero connectionless packets, so
  nothing new. Still open.
- The interpretation of the 8-byte per-packet prefix (sequence / ack fields) is
  read from the bytes, not from disassembly of the engine.

## Exact commands run

TShark 4.6.10, `C:\Program Files\Wireshark\tshark.exe`, invoked from the repo root
(`/mnt/c/Users/berka/OneDrive/Desktop/Misc/Code/cof-mp` in WSL).

```
# overview / direction split
tshark -r captures/1.pcapng -q -z io,phs -z conv,udp -z endpoints,udp
tshark -r captures/2.pcapng -q -z io,phs -z conv,udp -z endpoints,udp

# file duration and totals
tshark -r captures/1.pcapng -q -z io,stat,0
tshark -r captures/2.pcapng -q -z io,stat,0

# raw field dump of the game flow (per-direction analysis, histogram, top 10, timeline)
tshark -r captures/1.pcapng -Y "udp and (udp.port==27015 or udp.port==27005)" -T fields -E separator="|" \
  -e frame.number -e frame.time_relative -e frame.time -e ip.src -e ip.dst -e udp.srcport -e udp.dstport \
  -e udp.length -e ip.flags.mf -e ip.frag_offset -e frame.len -e ip.len
tshark -r captures/2.pcapng -Y "udp and (udp.port==27015 or udp.port==27005)" -T fields -E separator="|" \
  -e frame.number -e frame.time_relative -e frame.time -e ip.src -e ip.dst -e udp.srcport -e udp.dstport \
  -e udp.length -e ip.flags.mf -e ip.frag_offset -e frame.len -e ip.len

# IP fragmentation
tshark -r captures/1.pcapng -Y "ip.flags.mf==1 or ip.frag_offset>0" -T fields -e frame.number
tshark -r captures/2.pcapng -Y "ip.flags.mf==1 or ip.frag_offset>0" -T fields -e frame.number

# per-direction counts and max udp.length, independent of the awk reduction
tshark -r captures/1.pcapng -Y "ip.src==192.168.1.116 and udp.srcport==27005" -T fields -e frame.number | wc -l
tshark -r captures/1.pcapng -Y "ip.src==192.168.1.102 and udp.srcport==27015" -T fields -e frame.number | wc -l
tshark -r captures/2.pcapng -Y "ip.src==192.168.1.116 and udp.srcport==27005" -T fields -e frame.number | wc -l
tshark -r captures/2.pcapng -Y "ip.src==192.168.1.102 and udp.srcport==27015" -T fields -e frame.number | wc -l
tshark -r captures/1.pcapng -Y "udp.srcport==27015" -T fields -e udp.length | sort -n | tail -1
tshark -r captures/1.pcapng -Y "udp.srcport==27005" -T fields -e udp.length | sort -n | tail -1
tshark -r captures/2.pcapng -Y "udp.srcport==27015" -T fields -e udp.length | sort -n | tail -1
tshark -r captures/2.pcapng -Y "udp.srcport==27005" -T fields -e udp.length | sort -n | tail -1

# per-second rates
tshark -r captures/1.pcapng -q -z io,stat,1,"udp.port==27015"
tshark -r captures/2.pcapng -q -z io,stat,1,"udp.port==27015"

# who talks to 27015, and connectionless traffic
tshark -r captures/1.pcapng -Y "udp.dstport==27015" -T fields -e ip.src | sort -u
tshark -r captures/2.pcapng -Y "udp.dstport==27015" -T fields -e ip.src | sort -u
tshark -r captures/1.pcapng -Y "udp and udp.payload[0:4]==ff:ff:ff:ff" -T fields -e frame.number | wc -l
tshark -r captures/2.pcapng -Y "udp and udp.payload[0:4]==ff:ff:ff:ff" -T fields -e frame.number | wc -l

# chunk / ACK forensics (headers of the large and the 16-byte packets)
tshark -r captures/2.pcapng -Y "udp.length>=908 and udp.srcport==27015" -T fields -e frame.number -e frame.time_relative -e udp.length -e udp.payload
tshark -r captures/2.pcapng -Y "udp.length==24 and udp.srcport==27005" -T fields -e frame.number -e frame.time_relative -e udp.payload
tshark -r captures/2.pcapng -Y "udp.length==59 and udp.srcport==27015" -T fields -e frame.number -e frame.time_relative -e udp.payload
tshark -r captures/1.pcapng -Y "udp.srcport==27015" -T fields -e frame.number -e frame.time_relative -e udp.length -e udp.payload | sort -t$'\t' -k3 -nr | head -20
tshark -r captures/1.pcapng -Y "frame.number==1 or frame.number==66" -T fields -e frame.number -e udp.payload
```

Payload sizes, byte totals, histograms, per-direction counts, per-second tables,
sliding-window peaks and the top-10 selections were computed with small `awk` scripts
over the two field dumps above; the aggregations were then re-checked against the
`-z` outputs listed here.





