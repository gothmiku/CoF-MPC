//! Minimal A2S protocol pieces shared by the testkit, the CLI, and the engine.
//!
//! The unified Source/GoldSrc server query starts with four `0xFF` bytes and a
//! header byte. `0x54` (`T`) is `A2S_INFO`, and a server answers with `0x49`
//! (`I`). See `docs/ASSUMPTIONS.md` item 4: whether Cry of Fear answers this is
//! still unverified, so callers must treat silence as "unknown", not "no game".

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

/// The `A2S_INFO` request payload, including the terminating NUL.
pub const A2S_INFO_QUERY: &[u8] = b"\xFF\xFF\xFF\xFFTSource Engine Query\0";

/// The header byte of an `A2S_INFO` reply (`I`).
pub const A2S_INFO_REPLY_HEADER: u8 = 0x49;

/// Default wait for an `A2S_INFO` reply.
pub const A2S_INFO_TIMEOUT: Duration = Duration::from_secs(2);

/// A GoldSrc `A2S_INFO` reply is far smaller than one datagram; this is slack.
const RECV_BUFFER_SIZE: usize = 2048;

/// Returns `true` if `datagram` is an `A2S_INFO` request.
///
/// Newer Source servers may append a 4-byte challenge after the NUL; any such
/// suffix is tolerated.
#[must_use]
pub fn is_a2s_info_query(datagram: &[u8]) -> bool {
    datagram.len() >= A2S_INFO_QUERY.len() && datagram.starts_with(A2S_INFO_QUERY)
}

/// Returns `true` if `datagram` is an `A2S_INFO` reply (`0xFF 0xFF 0xFF 0xFF I`).
#[must_use]
pub fn is_a2s_info_reply(datagram: &[u8]) -> bool {
    datagram.len() > 4
        && datagram.starts_with(&[0xFF, 0xFF, 0xFF, 0xFF])
        && datagram[4] == A2S_INFO_REPLY_HEADER
}

/// Sends one `A2S_INFO` query to a local server and waits for one reply.
///
/// Returns `Ok(None)` when no reply arrives within `wait`. That is a normal
/// result for a server that does not implement the query, so callers must not
/// treat it as proof that no game is running (see `docs/ASSUMPTIONS.md` item 4).
/// A closed local port reports ICMP port-unreachable as `ConnectionReset`
/// (Windows) or `ConnectionRefused` (Linux); both are mapped to `Ok(None)` for
/// the same reason.
///
/// # Errors
///
/// Returns the underlying socket error when binding, connecting, sending, or
/// receiving fails for any other reason.
pub async fn query_info(addr: SocketAddr, wait: Duration) -> io::Result<Option<Vec<u8>>> {
    let socket = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    socket.connect(addr).await?;
    socket.send(A2S_INFO_QUERY).await?;

    let mut buffer = vec![0_u8; RECV_BUFFER_SIZE];
    match tokio::time::timeout(wait, socket.recv(&mut buffer)).await {
        Ok(Ok(len)) => Ok(Some(buffer[..len].to_vec())),
        Ok(Err(error))
            if matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_exact_query() {
        assert!(is_a2s_info_query(A2S_INFO_QUERY));
    }

    #[test]
    fn recognizes_query_with_challenge_suffix() {
        let mut query = A2S_INFO_QUERY.to_vec();
        query.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(is_a2s_info_query(&query));
    }

    #[test]
    fn rejects_unrelated_payloads() {
        assert!(!is_a2s_info_query(b""));
        assert!(!is_a2s_info_query(b"\xFF\xFF\xFF\xFFTSource Engine Quer"));
        assert!(!is_a2s_info_query(b"\xFF\xFF\xFF\xFFU"));
        assert!(!is_a2s_info_query(b"\xFF\xFF\xFF\xFFTSource Engine Query!"));
        assert!(!is_a2s_info_query(b"Source Engine Query\0"));
    }

    #[test]
    fn recognizes_only_info_replies() {
        assert!(is_a2s_info_reply(&[0xFF, 0xFF, 0xFF, 0xFF, 0x49, 0x11]));
        assert!(!is_a2s_info_reply(&[0xFF, 0xFF, 0xFF, 0xFF]));
        assert!(!is_a2s_info_reply(&[0xFF, 0xFF, 0xFF, 0xFF, 0x41, 0x11]));
        assert!(!is_a2s_info_reply(&[0xFF, 0x00, 0xFF, 0xFF, 0x49]));
        assert!(!is_a2s_info_reply(A2S_INFO_QUERY));
    }
}
