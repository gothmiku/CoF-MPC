//! Wire framing for the development transport.
//!
//! Every tunnel packet is a small header followed by an opaque payload:
//!
//! ```text
//! magic: u32 = b"GSUD" | version: u8 | kind: u8 | payload...
//! ```
//!
//! Framing keeps control messages (BYE, KEEPALIVE) unambiguous while leaving
//! the payload untouched. It is intentionally minimal: this transport is
//! unauthenticated and has no integrity protection.

/// Largest UDP payload for IPv4 (65535 minus the IPv4 and UDP headers).
pub(crate) const MAX_UDP_PAYLOAD: usize = 65_507;

/// Size of the frame header in bytes.
pub(crate) const FRAME_HEADER_LEN: usize = 6;

/// Largest application payload the development transport accepts.
///
/// This is the UDP payload limit minus the frame header, rounded down. It is
/// far above the ~1.4 KB GoldSrc datagrams; the relevant limit for the game is
/// the transport reported through [`gs_core::Transport::max_datagram_size`].
pub const MAX_DATAGRAM_SIZE: usize = MAX_UDP_PAYLOAD - FRAME_HEADER_LEN;

const MAGIC: [u8; 4] = *b"GSUD";
const VERSION: u8 = 1;

/// What a frame carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameKind {
    /// An opaque application datagram.
    Data,
    /// The sender is leaving; the recipient should emit `PeerDown(Closed)`.
    Bye,
    /// Refresh peer liveness without delivering an application datagram.
    Keepalive,
    /// Round-trip probe; the payload is an opaque 8-byte nonce.
    Ping,
    /// Reply to a [`FrameKind::Ping`]; the payload is the same nonce.
    Pong,
}

impl FrameKind {
    const fn as_byte(self) -> u8 {
        match self {
            Self::Data => 0,
            Self::Bye => 1,
            Self::Keepalive => 2,
            Self::Ping => 3,
            Self::Pong => 4,
        }
    }

    const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Data),
            1 => Some(Self::Bye),
            2 => Some(Self::Keepalive),
            3 => Some(Self::Ping),
            4 => Some(Self::Pong),
            _ => None,
        }
    }
}

/// Encodes one frame into a fresh buffer.
///
/// The development transport is a debugging aid, not a throughput target, so a
/// per-packet allocation here is acceptable; the proxy reuses its receive buffer
/// and hands out reference-counted `Bytes` on the hot path.
pub(crate) fn encode(kind: FrameKind, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    frame.extend_from_slice(&MAGIC);
    frame.push(VERSION);
    frame.push(kind.as_byte());
    frame.extend_from_slice(payload);
    frame
}

/// Decodes a frame, returning its kind and payload.
///
/// Returns `None` for anything that is not a well-formed frame of this version.
/// Stray or foreign packets are ignored by the transport rather than treated as
/// errors, because the socket is unauthenticated.
pub(crate) fn decode(frame: &[u8]) -> Option<(FrameKind, &[u8])> {
    if frame.len() < FRAME_HEADER_LEN {
        return None;
    }
    if frame[..4] != MAGIC || frame[4] != VERSION {
        return None;
    }
    let kind = FrameKind::from_byte(frame[5])?;
    Some((kind, &frame[FRAME_HEADER_LEN..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_kind() {
        for kind in [
            FrameKind::Data,
            FrameKind::Bye,
            FrameKind::Keepalive,
            FrameKind::Ping,
            FrameKind::Pong,
        ] {
            let frame = encode(kind, b"payload");
            assert_eq!(frame.len(), FRAME_HEADER_LEN + 7);
            assert_eq!(decode(&frame), Some((kind, &b"payload"[..])));
        }
    }

    #[test]
    fn empty_payload_is_valid() {
        let frame = encode(FrameKind::Keepalive, b"");
        assert_eq!(decode(&frame), Some((FrameKind::Keepalive, &b""[..])));
    }

    #[test]
    fn rejects_short_and_foreign_frames() {
        assert_eq!(decode(b""), None);
        assert_eq!(decode(b"GSUD"), None);
        assert_eq!(decode(b"GSUD\x01"), None);
        assert_eq!(decode(b"GSUD\x02\x00"), None);
        assert_eq!(decode(b"XXXX\x01\x00"), None);
        assert_eq!(decode(b"GSUD\x01\x09"), None);
        assert_eq!(decode(b"\xFF\xFF\xFF\xFFTSource Engine Query\0"), None);
    }

    #[test]
    fn max_datagram_size_leaves_room_for_the_header() {
        assert_eq!(MAX_DATAGRAM_SIZE + FRAME_HEADER_LEN, MAX_UDP_PAYLOAD);
    }
}
