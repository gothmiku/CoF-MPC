//! Lab driver for the iroh tunnel: one side echoes, the other measures.
//!
//! It is deliberately independent of the game and the proxy, so the NAT lab
//! reports transport behaviour (relay-first, direct upgrade, fragmentation)
//! instead of GoldSrc retransmits.
//!
//! ```text
//! tunnel_bench host   --relay http://relay.gslab --ticket-file /tmp/ticket
//! tunnel_bench client --ticket "$(cat /tmp/ticket)" --relay http://relay.gslab
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use bytes::Bytes;
use clap::{Parser, Subcommand};
use gs_core::{PeerId, Transport, TransportEvent};
use gs_transport_iroh::{IrohTransport, IrohTransportConfig};

#[derive(Debug, Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Echo every datagram back to its sender and publish the ticket.
    Host {
        /// Relay URL; repeatable. Omit to use iroh's default relay map.
        #[arg(long)]
        relay: Vec<String>,
        /// Write the ticket here as soon as the endpoint is online.
        #[arg(long)]
        ticket_file: Option<PathBuf>,
        /// Stop after this many seconds.
        #[arg(long, default_value_t = 300)]
        seconds: u64,
        /// Include direct IP addresses in the ticket instead of relay-only.
        #[arg(long)]
        allow_direct: bool,
    },
    /// Send sequenced datagrams, measure echoes, loss, and path timings.
    Client {
        /// The host's long `endpoint...` ticket.
        #[arg(long)]
        ticket: String,
        /// Relay URL; repeatable.
        #[arg(long)]
        relay: Vec<String>,
        /// Datagrams to send.
        #[arg(long, default_value_t = 1000)]
        count: usize,
        /// Milliseconds between datagrams.
        #[arg(long, default_value_t = 10)]
        interval_ms: u64,
        /// Payload size in bytes (first 8 bytes are the sequence header).
        #[arg(long, default_value_t = 512)]
        size: usize,
        /// Seconds to wait for the first echo before failing.
        #[arg(long, default_value_t = 15)]
        connect_timeout: u64,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Args::parse().command {
        Command::Host {
            relay,
            ticket_file,
            seconds,
            allow_direct,
        } => run_host(relay, ticket_file, seconds, allow_direct).await,
        Command::Client {
            ticket,
            relay,
            count,
            interval_ms,
            size,
            connect_timeout,
        } => run_client(ticket, relay, count, interval_ms, size, connect_timeout).await,
    }
}

/// Adds the relay list to `config`; an empty list keeps iroh's default map.
fn with_relays(
    mut config: IrohTransportConfig,
    relay: &[String],
) -> anyhow::Result<IrohTransportConfig> {
    if !relay.is_empty() {
        let urls = relay
            .iter()
            .map(|url| IrohTransportConfig::parse_relay_url(url))
            .collect::<Result<Vec<_>, _>>()
            .context("could not parse --relay")?;
        config = config.with_relays(urls);
    }
    Ok(config)
}

fn print_stats(role: &str, transport: &IrohTransport) {
    let stats = transport.stats();
    println!(
        "STATS {{\"role\":\"{role}\",\"sent\":{},\"received\":{},\"fragments_sent\":{},\
         \"fragments_received\":{},\"reassembled\":{},\"reassembly_timeouts\":{},\
         \"direct\":{},\"direct_after_ms\":{},\"path_changes\":{},\"peers\":{}}}",
        stats.packets_sent,
        stats.packets_received,
        stats.fragments_sent,
        stats.fragments_received,
        stats.reassembled,
        stats.reassembly_timeouts,
        stats.direct,
        stats.direct_after_ms.unwrap_or(0),
        stats.path_changes,
        stats.peers,
    );
}

async fn run_host(
    relay: Vec<String>,
    ticket_file: Option<PathBuf>,
    seconds: u64,
    allow_direct: bool,
) -> anyhow::Result<()> {
    let config = with_relays(
        IrohTransportConfig::host("0.0.0.0:0".parse()?)
            .with_port_mapping(false)
            .with_relay_first(!allow_direct),
        &relay,
    )?;
    let transport = IrohTransport::start(config)
        .await
        .context("could not start the host endpoint")?;
    let ticket = transport.ticket();
    if let Some(path) = &ticket_file {
        std::fs::write(path, &ticket)
            .with_context(|| format!("could not write {}", path.display()))?;
    }
    println!("TICKET {ticket}");
    println!("ENDPOINT {}", transport.local_endpoint_id());

    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut stats_tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep_until(deadline.into()) => break,
            _ = stats_tick.tick() => print_stats("host", &transport),
            event = transport.recv() => match event {
                Ok(TransportEvent::Datagram { peer, payload }) => {
                    if let Err(error) = transport.send(peer, payload).await {
                        eprintln!("ECHO_ERROR {error}");
                    }
                }
                Ok(TransportEvent::PeerUp { peer }) => println!("PEER_UP {peer}"),
                Ok(TransportEvent::PeerDown { peer, .. }) => println!("PEER_DOWN {peer}"),
                Err(error) => {
                    eprintln!("RECV_ERROR {error}");
                    break;
                }
            }
        }
    }
    transport.close().await;
    Ok(())
}

async fn run_client(
    ticket: String,
    relay: Vec<String>,
    count: usize,
    interval_ms: u64,
    size: usize,
    connect_timeout: u64,
) -> anyhow::Result<()> {
    if count == 0 || size < 8 {
        bail!("--count must be positive and --size must be at least 8");
    }
    let started = Instant::now();
    let config = with_relays(
        IrohTransportConfig::client(ticket).with_port_mapping(false),
        &relay,
    )?;
    let transport = IrohTransport::start(config)
        .await
        .context("could not dial the host")?;
    println!("CONNECTED");

    let (peer_tx, peer_rx) = tokio::sync::oneshot::channel::<PeerId>();
    let (echo_tx, mut echo_rx) = tokio::sync::mpsc::channel::<Duration>(2048);
    let sent_at: Arc<Mutex<HashMap<u32, Instant>>> = Arc::new(Mutex::new(HashMap::new()));
    let reader = transport.clone();
    let reader_times = Arc::clone(&sent_at);
    tokio::spawn(async move {
        let mut peer_tx = Some(peer_tx);
        loop {
            match reader.recv().await {
                Ok(TransportEvent::PeerUp { peer }) => {
                    if let Some(tx) = peer_tx.take() {
                        let _ = tx.send(peer);
                    }
                }
                Ok(TransportEvent::Datagram { payload, .. }) => {
                    if payload.len() < 4 {
                        continue;
                    }
                    let Ok(seq_bytes) = payload[..4].try_into() else {
                        continue;
                    };
                    let seq = u32::from_le_bytes(seq_bytes);
                    let latency = reader_times
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .remove(&seq)
                        .map_or(Duration::ZERO, |sent| sent.elapsed());
                    let _ = echo_tx.send(latency).await;
                }
                Ok(TransportEvent::PeerDown { .. }) => break,
                Err(_) => break,
            }
        }
    });

    let peer = tokio::time::timeout(Duration::from_secs(connect_timeout), peer_rx)
        .await
        .context("timed out waiting for the tunnel peer")?
        .context("peer channel closed")?;

    for seq in 0..count as u32 {
        let mut payload = vec![0u8; size];
        payload[..4].copy_from_slice(&seq.to_le_bytes());
        payload[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        sent_at
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(seq, Instant::now());
        if let Err(error) = transport.send(peer, Bytes::from(payload)).await {
            eprintln!("SEND_ERROR {seq} {error}");
        }
        if interval_ms > 0 {
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
        }
    }

    let mut echoed = 0usize;
    let mut latencies: Vec<u64> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while echoed < count {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, echo_rx.recv()).await {
            Ok(Some(latency)) => {
                echoed += 1;
                latencies.push(latency.as_millis() as u64);
            }
            Ok(None) | Err(_) => break,
        }
    }

    let stats = transport.stats();
    let elapsed = started.elapsed().as_millis() as u64;
    latencies.sort_unstable();
    let p50 = latencies.get(latencies.len() / 2).copied().unwrap_or(0);
    let p95 = latencies
        .get(latencies.len().saturating_mul(95) / 100)
        .copied()
        .unwrap_or(0);
    let loss = (count - echoed) as f64 * 100.0 / count as f64;
    println!(
        "RESULT {{\"sent\":{count},\"echoed\":{echoed},\"loss_percent\":{loss:.2},\
         \"elapsed_ms\":{elapsed},\"p50_ms\":{p50},\"p95_ms\":{p95},\
         \"direct\":{},\"direct_after_ms\":{},\"path_changes\":{},\
         \"fragments_sent\":{},\"fragments_received\":{},\"reassembled\":{},\
         \"reassembly_timeouts\":{}}}",
        stats.direct,
        stats.direct_after_ms.unwrap_or(0),
        stats.path_changes,
        stats.fragments_sent,
        stats.fragments_received,
        stats.reassembled,
        stats.reassembly_timeouts,
    );
    transport.close().await;
    Ok(())
}
