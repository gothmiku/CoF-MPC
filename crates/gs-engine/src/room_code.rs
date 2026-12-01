//! Self-contained room codes for the Phase 2 UI.
//!
//! Phase 2 has no signaling server (that lands in Phase 3), so a room code has
//! to carry the host's tunnel endpoint itself. The payload is deliberately
//! small and typeable:
//!
//! ```text
//! byte 0: version (1)
//! bytes 1-4: IPv4 address, most significant octet first
//! bytes 5-6: tunnel port, big endian
//! byte 7: typo checksum over bytes 0-6
//! ```
//!
//! Eight bytes become 13 Crockford base32 symbols (`0-9`, `A-Z` without
//! `I`, `L`, `O`, `U`), displayed as `XXXX-XXXX-XXXX-X`. The decoder accepts
//! lowercase, spaces, and hyphens, plus the usual Crockford aliases
//! (`O` -> `0`, `I`/`L` -> `1`). The checksum catches typos; it is not
//! authentication and must never be treated as one.
//!
//! IPv4 only: the Phase 1 development transport is IPv4-only, and Phase 3
//! replaces room codes with a signaling-server code plus a long ticket.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};

/// Room-code version understood by this build.
pub const ROOM_CODE_VERSION: u8 = 1;

/// Number of symbols in a room code, excluding separators.
pub const ROOM_CODE_LEN: usize = 13;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const PAYLOAD_LEN: usize = 8;

/// Why a room code could not be produced or parsed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RoomCodeError {
    /// The code does not have the expected number of symbols.
    #[error("a room code needs {ROOM_CODE_LEN} characters, got {0}")]
    Length(usize),
    /// The code contains a character outside the alphabet.
    #[error("invalid character {0:?} in the room code")]
    InvalidCharacter(char),
    /// The code was produced by a different version of the format.
    #[error("unsupported room-code version {0}")]
    UnsupportedVersion(u8),
    /// The trailing padding bit was set, so the code is malformed.
    #[error("the room code is malformed")]
    Malformed,
    /// The checksum does not match the rest of the payload.
    #[error("the room code checksum does not match; check for typos")]
    Checksum,
    /// The encoded address cannot be a host endpoint.
    #[error("the room code does not describe a usable IPv4 host address")]
    UnusableAddress,
    /// Only IPv4 endpoints can be encoded.
    #[error("only IPv4 endpoints can be encoded in a room code")]
    NotIpv4,
    /// The port is zero.
    #[error("the room code must include a non-zero port")]
    ZeroPort,
}

/// Encodes a host tunnel endpoint as a room code.
///
/// # Errors
///
/// Returns [`RoomCodeError::NotIpv4`] for an IPv6 endpoint,
/// [`RoomCodeError::ZeroPort`] for port 0, and
/// [`RoomCodeError::UnusableAddress`] for unspecified, loopback, multicast, or
/// broadcast addresses (nobody can join those over a network).
pub fn encode(endpoint: SocketAddr) -> Result<String, RoomCodeError> {
    let SocketAddr::V4(endpoint) = endpoint else {
        return Err(RoomCodeError::NotIpv4);
    };
    if endpoint.port() == 0 {
        return Err(RoomCodeError::ZeroPort);
    }
    if !is_usable_host(*endpoint.ip()) {
        return Err(RoomCodeError::UnusableAddress);
    }

    let mut payload = [0_u8; PAYLOAD_LEN];
    payload[0] = ROOM_CODE_VERSION;
    payload[1..5].copy_from_slice(&endpoint.ip().octets());
    payload[5..7].copy_from_slice(&endpoint.port().to_be_bytes());
    payload[7] = checksum(&payload[..7]);

    let symbols = encode_symbols(&payload);
    let mut text = String::with_capacity(ROOM_CODE_LEN + 3);
    for (index, symbol) in symbols.iter().enumerate() {
        if index > 0 && index % 4 == 0 {
            text.push('-');
        }
        text.push(char::from(ALPHABET[usize::from(*symbol)]));
    }
    Ok(text)
}

/// Parses a room code back into the host tunnel endpoint.
///
/// # Errors
///
/// Returns a [`RoomCodeError`] describing the first problem found. A checksum
/// mismatch is reported as [`RoomCodeError::Checksum`] so the UI can say
/// "check for typos" instead of "invalid code".
pub fn decode(input: &str) -> Result<SocketAddr, RoomCodeError> {
    let mut symbols = Vec::with_capacity(ROOM_CODE_LEN);
    for character in input.chars() {
        if character.is_whitespace() || character == '-' {
            continue;
        }
        let upper = character.to_ascii_uppercase();
        let canonical = match upper {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        };
        let value = ALPHABET
            .iter()
            .position(|candidate| char::from(*candidate) == canonical)
            .ok_or(RoomCodeError::InvalidCharacter(character))?;
        symbols.push(u8::try_from(value).map_err(|_| RoomCodeError::Malformed)?);
    }
    if symbols.len() != ROOM_CODE_LEN {
        return Err(RoomCodeError::Length(symbols.len()));
    }

    let payload = decode_symbols(&symbols)?;
    if payload[0] != ROOM_CODE_VERSION {
        return Err(RoomCodeError::UnsupportedVersion(payload[0]));
    }
    if payload[7] != checksum(&payload[..7]) {
        return Err(RoomCodeError::Checksum);
    }

    let port = u16::from_be_bytes([payload[5], payload[6]]);
    if port == 0 {
        return Err(RoomCodeError::ZeroPort);
    }
    let ip = Ipv4Addr::new(payload[1], payload[2], payload[3], payload[4]);
    if !is_usable_host(ip) {
        return Err(RoomCodeError::UnusableAddress);
    }
    Ok(SocketAddr::from((ip, port)))
}

/// Returns `true` when `text` looks like a complete room code.
///
/// Used by the UI to enable the join button without attempting a join.
#[must_use]
pub fn looks_valid(text: &str) -> bool {
    decode(text).is_ok()
}

fn is_usable_host(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast() && !ip.is_broadcast()
}

/// Typo checksum. Not a MAC and not authentication.
fn checksum(bytes: &[u8]) -> u8 {
    let mut accumulator = 0xA5_u8;
    for byte in bytes {
        accumulator = accumulator.rotate_left(3) ^ byte;
    }
    accumulator
}

fn encode_symbols(payload: &[u8; PAYLOAD_LEN]) -> [u8; ROOM_CODE_LEN] {
    let mut symbols = [0_u8; ROOM_CODE_LEN];
    for (index, slot) in symbols.iter_mut().enumerate() {
        let mut value = 0_u8;
        for bit in 0..5 {
            let position = index * 5 + bit;
            let set = if position < PAYLOAD_LEN * 8 {
                (payload[position / 8] >> (7 - (position % 8))) & 1
            } else {
                0
            };
            value = (value << 1) | set;
        }
        *slot = value;
    }
    symbols
}

fn decode_symbols(symbols: &[u8]) -> Result<[u8; PAYLOAD_LEN], RoomCodeError> {
    let mut payload = [0_u8; PAYLOAD_LEN];
    for (index, &value) in symbols.iter().enumerate() {
        for bit in 0..5 {
            let position = index * 5 + bit;
            let set = (value >> (4 - bit)) & 1;
            if position < PAYLOAD_LEN * 8 {
                if set == 1 {
                    payload[position / 8] |= 1 << (7 - (position % 8));
                }
            } else if set == 1 {
                // 13 symbols carry 65 bits; the last one is padding and must
                // be zero for a canonical code.
                return Err(RoomCodeError::Malformed);
            }
        }
    }
    Ok(payload)
}

/// A room code together with the endpoint it resolved to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomCode {
    text: String,
    endpoint: SocketAddr,
}

impl RoomCode {
    /// Builds a code for `endpoint`.
    ///
    /// # Errors
    ///
    /// See [`encode`].
    pub fn new(endpoint: SocketAddr) -> Result<Self, RoomCodeError> {
        Ok(Self {
            text: encode(endpoint)?,
            endpoint,
        })
    }

    /// The display form, grouped with hyphens.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The endpoint encoded in this code.
    #[must_use]
    pub const fn endpoint(&self) -> SocketAddr {
        self.endpoint
    }
}

impl fmt::Display for RoomCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn addr(octets: [u8; 4], port: u16) -> SocketAddr {
        SocketAddr::from((octets, port))
    }

    #[test]
    fn round_trips_a_public_endpoint() {
        let endpoint = addr([203, 0, 113, 7], 27_050);
        let code = encode(endpoint).unwrap();
        assert_eq!(code.len(), ROOM_CODE_LEN + 3);
        assert_eq!(decode(&code).unwrap(), endpoint);
    }

    #[test]
    fn round_trips_private_and_documentation_addresses() {
        for endpoint in [
            addr([192, 168, 1, 10], 27_050),
            addr([10, 0, 0, 2], 65_535),
            addr([192, 0, 2, 1], 1),
        ] {
            let code = encode(endpoint).unwrap();
            assert_eq!(decode(&code).unwrap(), endpoint);
        }
    }

    #[test]
    fn accepts_lowercase_spaces_and_aliases() {
        let endpoint = addr([192, 168, 1, 10], 27_050);
        let code = encode(endpoint).unwrap();
        let sloppy = code.to_lowercase().replace('-', " ");
        assert_eq!(decode(&sloppy).unwrap(), endpoint);

        // Crockford alias: 'L' decodes as '1'. Find a generated code that
        // actually contains a '1' so the test proves the alias path.
        let mut found = false;
        for last in 1..=32_u8 {
            let candidate = addr([192, 168, 1, last], 27_050);
            let text = encode(candidate).unwrap();
            if text.contains('1') {
                let aliased = text.replacen('1', "l", 1);
                assert_eq!(decode(&aliased).unwrap(), candidate);
                found = true;
                break;
            }
        }
        assert!(found, "expected at least one generated code to contain '1'");
    }

    #[test]
    fn rejects_wrong_length_and_characters() {
        assert_eq!(decode("").unwrap_err(), RoomCodeError::Length(0));
        assert_eq!(
            decode("ABCD-ABCD-ABCD").unwrap_err(),
            RoomCodeError::Length(12)
        );
        assert_eq!(
            decode("ABCD-ABCD-ABCD-U").unwrap_err(),
            RoomCodeError::InvalidCharacter('U')
        );
    }

    #[test]
    fn rejects_unusable_endpoints() {
        assert_eq!(
            encode(addr([0, 0, 0, 0], 27_050)).unwrap_err(),
            RoomCodeError::UnusableAddress
        );
        assert_eq!(
            encode(addr([127, 0, 0, 1], 27_050)).unwrap_err(),
            RoomCodeError::UnusableAddress
        );
        assert_eq!(
            encode(addr([224, 0, 0, 1], 27_050)).unwrap_err(),
            RoomCodeError::UnusableAddress
        );
        assert_eq!(
            encode(addr([192, 0, 2, 1], 0)).unwrap_err(),
            RoomCodeError::ZeroPort
        );
        let ipv6: SocketAddr = "[::1]:27050".parse().unwrap();
        assert_eq!(encode(ipv6).unwrap_err(), RoomCodeError::NotIpv4);
    }

    #[test]
    fn detects_checksum_typos() {
        let endpoint = addr([203, 0, 113, 7], 27_050);
        let code = encode(endpoint).unwrap();
        // Swap two address symbols; both stay in the alphabet, so only the
        // checksum can catch it. Symbols 2 and 3 live inside the address
        // bytes, not the version byte.
        let mut characters: Vec<char> = code.chars().collect();
        characters.swap(2, 3);
        let typo: String = characters.into_iter().collect();
        assert_eq!(decode(&typo).unwrap_err(), RoomCodeError::Checksum);
    }

    #[test]
    fn rejects_a_set_padding_bit() {
        // `ZZZZ-ZZZZ-ZZZZ-Z` sets all 65 bits, including the padding bit, so it
        // can never be a canonical code.
        assert_eq!(
            decode("ZZZZ-ZZZZ-ZZZZ-Z").unwrap_err(),
            RoomCodeError::Malformed
        );
    }

    #[test]
    fn wrapper_exposes_text_and_endpoint() {
        let endpoint = addr([198, 51, 100, 4], 27_050);
        let code = RoomCode::new(endpoint).unwrap();
        assert_eq!(code.endpoint(), endpoint);
        assert_eq!(code.to_string(), code.as_str());
        assert!(looks_valid(code.as_str()));
        assert!(!looks_valid("nope"));
    }
}
