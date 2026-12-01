//! A fake GoldSrc server for loopback tests and benchmarks.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use gs_core::a2s::is_a2s_info_query;
use gs_core::config::MAX_GOLDSRC_DATAGRAM_SIZE;
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

use crate::a2s::a2s_info_reply;
use crate::error::TestkitError;

/// Smallest accepted configured reply size. Zero-length replies hide bugs.
pub const MIN_REPLY_SIZE: usize = 1;

/// Largest accepted configured reply size.
pub const MAX_REPLY_SIZE: usize = MAX_GOLDSRC_DATAGRAM_SIZE;

/// Receive buffer large enough for any UDP payload.
const RECV_BUFFER_SIZE: usize = 65_535;

/// Packet and byte counters for one source address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceStats {
    /// Number of datagrams received from this source.
    pub packets: u64,
    /// Total payload bytes received from this source.
    pub bytes: u64,
}

/// Behaviour of [`FakeGameServer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeServerConfig {
    reply_size: Option<usize>,
    answer_a2s: bool,
}

impl Default for FakeServerConfig {
    fn default() -> Self {
        Self {
            reply_size: None,
            answer_a2s: true,
        }
    }
}

impl FakeServerConfig {
    /// A config that echoes requests exactly and answers `A2S_INFO`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replies to non-`A2S_INFO` requests with exactly `size` bytes.
    ///
    /// The request is copied and then truncated or zero-padded as needed.
    pub fn with_reply_size(mut self, size: usize) -> Result<Self, TestkitError> {
        if !(MIN_REPLY_SIZE..=MAX_REPLY_SIZE).contains(&size) {
            return Err(TestkitError::InvalidReplySize {
                size,
                min: MIN_REPLY_SIZE,
                max: MAX_REPLY_SIZE,
            });
        }
        self.reply_size = Some(size);
        Ok(self)
    }

    /// Reverts to exact echo replies.
    #[must_use]
    pub fn with_echo_replies(mut self) -> Self {
        self.reply_size = None;
        self
    }

    /// Enables or disables the canned `A2S_INFO` reply.
    #[must_use]
    pub fn with_a2s_info(mut self, enabled: bool) -> Self {
        self.answer_a2s = enabled;
        self
    }

    /// Configured reply size, or `None` for exact echo.
    #[must_use]
    pub fn reply_size(&self) -> Option<usize> {
        self.reply_size
    }

    /// Whether `A2S_INFO` queries receive the canned reply.
    #[must_use]
    pub fn answers_a2s_info(&self) -> bool {
        self.answer_a2s
    }
}

#[derive(Debug, Default)]
struct ServerState {
    sources: HashMap<SocketAddr, SourceStats>,
}

/// A loopback UDP server that imitates the parts of a GoldSrc server the proxy
/// needs: request/reply traffic and distinct source address observation.
///
/// The background task is aborted when the value is dropped, or awaited by
/// [`FakeGameServer::shutdown`].
#[derive(Debug)]
pub struct FakeGameServer {
    addr: SocketAddr,
    state: Arc<Mutex<ServerState>>,
    task: JoinHandle<io::Result<()>>,
}

impl FakeGameServer {
    /// Starts a server on `127.0.0.1:0` (an ephemeral loopback port).
    pub async fn start(config: FakeServerConfig) -> Result<Self, TestkitError> {
        Self::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), config).await
    }

    /// Starts a server on an explicit address. Tests should use loopback.
    pub async fn bind(addr: SocketAddr, config: FakeServerConfig) -> Result<Self, TestkitError> {
        let socket = UdpSocket::bind(addr).await?;
        let local_addr = socket.local_addr()?;
        let state = Arc::new(Mutex::new(ServerState::default()));
        let task_state = Arc::clone(&state);
        let task = tokio::spawn(async move { serve(socket, config, task_state).await });
        Ok(Self {
            addr: local_addr,
            state,
            task,
        })
    }

    /// Address the server is bound to.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Sorted set of distinct source addresses seen so far.
    #[must_use]
    pub fn sources(&self) -> Vec<SocketAddr> {
        let mut sources: Vec<SocketAddr> =
            lock_state(&self.state).sources.keys().copied().collect();
        sources.sort();
        sources
    }

    /// Per-source counters, sorted by address.
    #[must_use]
    pub fn source_stats(&self) -> Vec<(SocketAddr, SourceStats)> {
        let mut stats: Vec<(SocketAddr, SourceStats)> = lock_state(&self.state)
            .sources
            .iter()
            .map(|(addr, stats)| (*addr, *stats))
            .collect();
        stats.sort_by_key(|(addr, _)| *addr);
        stats
    }

    /// Stops the background task and waits for it to finish.
    pub async fn shutdown(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for FakeGameServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn lock_state(state: &Mutex<ServerState>) -> std::sync::MutexGuard<'_, ServerState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn serve(
    socket: UdpSocket,
    config: FakeServerConfig,
    state: Arc<Mutex<ServerState>>,
) -> io::Result<()> {
    let mut buffer = vec![0_u8; RECV_BUFFER_SIZE];
    loop {
        let (len, from) = socket.recv_from(&mut buffer).await?;
        let request = &buffer[..len];
        record_source(&state, from, len);
        if let Some(reply) = build_reply(request, &config) {
            socket.send_to(&reply, from).await?;
        }
    }
}

fn record_source(state: &Mutex<ServerState>, from: SocketAddr, len: usize) {
    let mut guard = lock_state(state);
    let stats = guard.sources.entry(from).or_default();
    stats.packets = stats.packets.saturating_add(1);
    stats.bytes = stats.bytes.saturating_add(len as u64);
}

fn build_reply(request: &[u8], config: &FakeServerConfig) -> Option<Bytes> {
    if config.answer_a2s && is_a2s_info_query(request) {
        return Some(a2s_info_reply());
    }
    Some(match config.reply_size {
        None => Bytes::copy_from_slice(request),
        Some(size) => resize_reply(request, size),
    })
}

fn resize_reply(request: &[u8], size: usize) -> Bytes {
    let mut reply = vec![0_u8; size];
    let copy_len = request.len().min(size);
    reply[..copy_len].copy_from_slice(&request[..copy_len]);
    Bytes::from(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_size_config_is_bounded() {
        assert!(FakeServerConfig::new().with_reply_size(0).is_err());
        assert!(FakeServerConfig::new().with_reply_size(1).is_ok());
        assert!(FakeServerConfig::new().with_reply_size(1400).is_ok());
        assert!(FakeServerConfig::new().with_reply_size(1401).is_err());
    }

    #[test]
    fn resize_pads_and_truncates() {
        let padded = resize_reply(b"abc", 5);
        assert_eq!(&padded[..], b"abc\0\0");
        let truncated = resize_reply(b"abcdef", 3);
        assert_eq!(&truncated[..], b"abc");
    }

    #[test]
    fn a2s_queries_get_canned_reply_even_with_fixed_size() {
        let config = FakeServerConfig::new().with_reply_size(64).unwrap();
        let reply = build_reply(gs_core::a2s::A2S_INFO_QUERY, &config);
        assert_eq!(reply, Some(crate::a2s::a2s_info_reply()));
    }

    #[test]
    fn a2s_can_be_disabled() {
        let config = FakeServerConfig::new()
            .with_a2s_info(false)
            .with_reply_size(64)
            .unwrap();
        let reply = build_reply(gs_core::a2s::A2S_INFO_QUERY, &config);
        let reply = reply.unwrap_or_default();
        assert_eq!(reply.len(), 64);
        assert_eq!(&reply[..5], &gs_core::a2s::A2S_INFO_QUERY[..5]);
    }
}
