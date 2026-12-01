# Design constraints derived from the first real-game capture

Analysis only, no code changed. Source of every number below: `docs/CAPTURE1.md`
(two packet captures of unmodified Cry of Fear on a 1500-byte-MTU LAN, no proxy,
2026-11-21, files `captures/1.pcapng` and `captures/2.pcapng`). The classification
rule comes from the Task 1a instruction, with payload = `udp.length - 8` in either
direction. The thresholds (1150 B, 1400 B) are approximate.

## 1. Exact measured numbers used

**From section "## 2. Max UDP payload size per direction"** (payload in bytes,
`max at frame` = frame number of the maximum):

| Capture | Direction | min | mean | max | max at frame |
|---|---|---|---|---|---|
| `1.pcapng` | client -> server | 21 | 38.12 | **72** | 76 |
| `1.pcapng` | server -> client | 37 | 493.37 | **740** | 66 |
| `2.pcapng` | client -> server | 16 | 35.10 | **88** | 528 |
| `2.pcapng` | server -> client | 16 | 135.89 | **1042** | 408 |

The same section states verbatim: "In UDP-header terms the largest datagram seen in
the whole exercise is `udp.length = 1050` (1042 B payload). On the wire that frame is
1084 B. The largest client->server datagram is `udp.length = 96`."

=> **Max payload either direction = 1042 B.**

**From section "## 3. Payload size histogram"** (buckets on the UDP payload, both
captures):

- `1.pcapng`: `1201-1400` = **0**, `>1400` = **0** (of 502 game packets).
- `2.pcapng`: `1201-1400` = **0**, `>1400` = **0** (of 450 game packets).
- Combined: 502 + 450 = 952 game packets, all <= 1042 B payload.

**From section "## 4. IP fragmentation"**:

| Capture | Fragmented packets (`ip.flags.mf == 1` or `ip.frag_offset > 0`) |
|---|---|
| `1.pcapng` | **0** |
| `2.pcapng` | **0** |

Verbatim: "Zero fragments, and zero continuation fragments in the field dumps."

**From section "## Bearing on `ASSUMPTIONS.md` item 2"** (the summary of the same
measurements): "Largest UDP payload anywhere: **1042 B** (server -> client),
`udp.length` 1050, 1084 B on the wire, inside a chunked download burst"; "Largest
gameplay payload: **740 B**, typical 570-643 B"; "Largest client -> server payload:
**88 B**"; "**Zero** packets in the 1201-1400 and >1400 buckets, **zero** IP
fragments."

## 2. Which row applies, and why

Inputs: max payload = **1042 B**, IP-fragmented packets = **0**.

| Row | Predicate | Check | Result |
|---|---|---|---|
| A | max payload < 1150 **and** zero fragments | 1042 < 1150 (margin 108 B) and 0 fragments | **matches** |
| B | 1150 <= max payload <= 1400 **and** zero fragments | 1150 <= 1042 is false | does not match |
| C | any fragments **or** max payload > 1400 | 0 fragments and 1042 <= 1400 | does not match |

**50-byte proximity check:** the nearest threshold is 1150 B, and 1150 - 1042 =
**108 B**, which is more than 50 B, so no cautious override is triggered. The next
nearest is 1400 B (358 B away). No measured value sits within 50 B of a threshold.

=> **Row A applies.** Requirement text for Row A: "No framing change needed. Keep the
Transport trait as designed."

## 3. Exact sentence to append to the Task 1a prompt

Append this one sentence, verbatim, to the Task 1a prompt (deliverable 1 in
`docs/tasks/phase-1.md`, the `Transport` abstraction):

> No framing change needed. Keep the Transport trait as designed.

Nothing from Row B or Row C is added: no fragment index/count reservation, no
fragmentation scheme in the `Transport` doc comment, no 1400-byte fake-server reply
test. The existing trait already reports its own ceiling through
`max_datagram_size`, which is what the proxy uses for its oversize drop-and-count
path, so no design text has to change either.

## 4. Surprises, and what does not fit the rows

1. **The 1042 B maximum is not gameplay.** Section "Size clusters, and what the
   1042-byte burst is" identifies the 15 packets above 900 B as 14 identical 1042 B
   chunks plus a 953 B tail, carrying a 4-byte counter that increments by 1, spaced
   60-100 ms (~11-17 KB/s), while the client sent only 16 B ACKs at 30 Hz. Gameplay
   snapshots top out at 740 B, steady state 570-643 B at 20 Hz. So Row A is satisfied
   by the largest packet in the dataset, but that packet is a rate-limited transfer,
   not a snapshot. If the chunk size follows the client `rate` / `sv_maxrate` rather
   than being a protocol constant (explicitly unverified in the document), a
   differently configured server could move the maximum across the 1150 B line
   without any protocol change. Row A is the correct answer for *this* measurement,
   not a permanent guarantee.
2. **The rows only constrain the largest packet, and the interesting traffic is at
   the other end.** Every client->server datagram in both files is <= 88 B payload
   (means 35-38 B), and in capture 2, 65 of 266 uplink packets are exactly 16 B
   ACKs. Against a 16 B payload, the 6-byte `GSUD` frame header is a 37.5% increase in
   tunnel payload and the 28 bytes of IPv4/UDP headers are 175% of that payload.
   No row says anything about per-packet overhead on the uplink; it is irrelevant to
   the framing decision but relevant to Phase 3 sizing and to any "one datagram per
   packet" assumption.
3. **The two captures disagree by 3.6x on downstream mean payload** (493.37 B in
   capture 1 vs 135.89 B in capture 2, at 19.5 vs 14.4 packets/s). Section
   "Surprising findings" item 5 already flags that snapshot size tracks entity state
   changes, so a single capture is not a sizing oracle. Row A has 108 B of headroom
   here; that headroom is a property of these two sessions.
4. **Snapshot sizes look capped, not organic:** 52 packets at exactly 571 B and the
   rest in a 570-643 B band at a clean 20 Hz. That is consistent with the engine's
   snapshot limit rather than with "how much changed", which makes the 740 B gameplay
   maximum in capture 1 look like a baseline/early-session artifact (the document
   reads the first ~7 s as baseline snapshots drifting down to a 570-590 B steady
   state).
5. **Both files start mid-connection.** Zero connectionless `FF FF FF FF` packets in
   either file, so the connect handshake, any A2S_INFO traffic and the first
   post-connect burst are absent. Everything above describes a session already in
   progress; a real map change was never observed from its first packet.
6. **The capture path is not the tunnel path.** These are Ethernet frames with a
   1500-byte MTU, one LAN, no router and no NAT. Row A decides the *framing*
   question and says nothing about path MTU, QUIC datagram limits or WAN behaviour;
   a 1048-byte tunnel payload (1042 B game payload + 6-byte `GSUD` header) plus the
   28 bytes of IPv4/UDP headers is a 1076-byte IP datagram, i.e. 424 bytes below a
   1500-byte MTU, but whether a given WAN path can carry it inside QUIC is a Phase 3
   question, unresolved here.
7. **No evidence about a joined machine following a map change.** `captures/`
   contains only `1.pcapng` and `2.pcapng`; there are no game console logs or
   `condump` files in it. `CAPTURE1.md` states outright that the 1042 B burst is
   *inferred* to be a map-change/resource download and that "no game log, console
   output or `sv_downloadurl` state was captured". The capture-2 per-second table
   does show the flow's last (partial) second with only 4 client and 2 server
   packets, after the chunk burst ends at 11.773 s in a 12.766 s flow, and the
   server-side max payload there is 39 B; but that second is 0.766 s long and the
   capture simply stops, so it cannot be distinguished from capture-end truncation,
   and the capture is taken on the server host, not on the joining machine. No
   assumption is added to `docs/ASSUMPTIONS.md`, because the observed data does not
   show a failure to follow a map change.

## 5. What Row A does not cover

- Row A was chosen from 952 packets in two ~12 s LAN sessions with one client, one
  server configuration and the default `rate`. A capture with a different client
  `rate`, more players, a bigger map or a download the client does not already have
  could exceed 1150 B; at that point this classification must be re-run (the next
  capture is already queued in `docs/progress.md` under "Next").
- Nothing here validates the tunnel, the proxy or the dev transport. The only
  proxy-path evidence remains the loopback bench (assumption 16).
