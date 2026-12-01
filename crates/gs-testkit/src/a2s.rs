//! Canned `A2S_INFO` reply used by the fake server.

use bytes::Bytes;
use gs_core::a2s::A2S_INFO_REPLY_HEADER;

/// `A2S_INFO`'s app-id field is 16-bit, so it carries the low 16 bits of Cry of
/// Fear's Steam app id 223710 (`0x369DE` -> `0x69DE`).
///
/// This is canned fake-server data; whether the real server reports this value
/// is unverified and must not be treated as fact.
pub const CRY_OF_FEAR_APP_ID: u16 = 27_102;

/// Builds a deterministic, plausible GoldSrc `A2S_INFO` reply.
///
/// Layout: `FF FF FF FF 49`, protocol, name, map, folder, game, app id,
/// players, max players, bots, server type, environment, visibility, VAC,
/// version. All strings are NUL-terminated.
#[must_use]
pub fn a2s_info_reply() -> Bytes {
    let mut reply = Vec::with_capacity(128);
    reply.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, A2S_INFO_REPLY_HEADER]);
    reply.push(17); // protocol version
    push_cstr(&mut reply, "Fake GoldSrc Server");
    push_cstr(&mut reply, "cof_test_map");
    push_cstr(&mut reply, "cryoffear");
    push_cstr(&mut reply, "Cry of Fear");
    reply.extend_from_slice(&CRY_OF_FEAR_APP_ID.to_le_bytes());
    reply.push(0); // players
    reply.push(4); // max players
    reply.push(0); // bots
    reply.push(b'd'); // dedicated server
    reply.push(b'l'); // linux
    reply.push(0); // public
    reply.push(0); // VAC disabled
    push_cstr(&mut reply, "1.0.0.0");
    Bytes::from(reply)
}

fn push_cstr(reply: &mut Vec<u8>, value: &str) {
    reply.extend_from_slice(value.as_bytes());
    reply.push(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canned_reply_has_expected_header_and_fields() {
        let reply = a2s_info_reply();
        assert_eq!(&reply[..5], &[0xFF, 0xFF, 0xFF, 0xFF, 0x49]);
        assert_eq!(reply[5], 17);
        assert!(reply.windows(12).any(|w| w == b"Cry of Fear\0"));
        assert!(
            reply
                .windows(2)
                .any(|w| w == CRY_OF_FEAR_APP_ID.to_le_bytes())
        );
        assert!(reply.len() <= gs_core::config::MAX_GOLDSRC_DATAGRAM_SIZE);
    }

    #[test]
    fn app_id_is_low_16_bits_of_steam_app_223710() {
        assert_eq!(u32::from(CRY_OF_FEAR_APP_ID), 223_710 & 0xFFFF);
    }
}
