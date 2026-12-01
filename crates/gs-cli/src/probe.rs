//! `gs probe`: send an `A2S_INFO` query to a local GoldSrc server.
//!
//! The socket work lives in [`gs_core::a2s::query_info`] so the engine's
//! game-detection indicator and the CLI share one implementation. This module
//! only keeps the operator-facing formatting.
//!
//! This exists to test `docs/ASSUMPTIONS.md` item 4: whether Cry of Fear
//! answers the Source/GoldSrc info query. The raw reply is printed so the
//! result can be recorded without trusting a parser.

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result};

/// Sends one `A2S_INFO` query and waits for one reply.
///
/// Returns `Ok(None)` when no reply arrives within `wait`; that is a normal
/// result for a server that does not implement the query.
pub async fn query(addr: SocketAddr, wait: Duration) -> Result<Option<Vec<u8>>> {
    gs_core::a2s::query_info(addr, wait)
        .await
        .with_context(|| format!("A2S_INFO probe against {addr} failed"))
}

/// Lowercase hex dump, space-separated.
#[must_use]
pub fn hex(datagram: &[u8]) -> String {
    let mut text = String::with_capacity(datagram.len() * 3);
    for (index, byte) in datagram.iter().enumerate() {
        if index > 0 {
            text.push(' ');
        }
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// Printable preview; non-printable bytes become `.`.
#[must_use]
pub fn printable(datagram: &[u8]) -> String {
    datagram
        .iter()
        .map(|byte| {
            if byte.is_ascii_graphic() || *byte == b' ' {
                char::from(*byte)
            } else {
                '.'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gs_testkit::{FakeGameServer, FakeServerConfig};
    use std::net::Ipv4Addr;
    use tokio::net::UdpSocket;

    #[tokio::test]
    async fn probe_receives_the_canned_a2s_reply() {
        let server = FakeGameServer::start(FakeServerConfig::new())
            .await
            .expect("fake server should start");
        let reply = query(server.local_addr(), Duration::from_secs(1))
            .await
            .expect("probe should not fail")
            .expect("fake server always answers");
        assert_eq!(reply, gs_testkit::a2s::a2s_info_reply());
        server.shutdown().await;
    }

    #[tokio::test]
    async fn probe_times_out_when_nothing_answers() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("socket should bind");
        let silent = socket.local_addr().expect("local addr");
        drop(socket);

        let reply = query(silent, Duration::from_millis(100))
            .await
            .expect("probe should not fail");
        assert!(reply.is_none());
    }

    #[test]
    fn hex_and_printable_are_stable() {
        assert_eq!(hex(&[0x00, 0xAB, 0x20]), "00 ab 20");
        assert_eq!(printable(b"Hi\x00there\xff"), "Hi.there.");
    }
}
