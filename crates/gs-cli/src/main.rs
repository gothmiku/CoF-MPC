//! The `gs` command-line shell.
//!
//! Thin wrapper around `gs-proxy`, `gs-transport-udp`, and `gs-portmap`. All
//! protocol and policy decisions live in the library crates; this binary only
//! parses arguments, prints operator-facing text, and handles Ctrl+C.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod cli;
mod probe;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::Parser;
use gs_core::config::{DEFAULT_CHANNEL_CAPACITY, HostConfig, STATS_INTERVAL};
use gs_portmap::{IgdDiscovery, PortMapConfig, PortMapStatus, PortMapper, detect_local_ipv4};
use gs_proxy::{ClientProxy, ClientProxyConfig, HostProxy, HostProxyConfig, StatsReporter};
use gs_signal_server::{
    CreateRoomRequest, JoinState, SignalClient, SignalError, is_valid_room_code,
    normalize_room_code,
};
use gs_transport_iroh::{IrohTransport, IrohTransportConfig};
use gs_transport_udp::{UdpTransport, UdpTransportConfig};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    match cli::Cli::parse().command {
        cli::Command::Host(args) => {
            if args.iroh {
                run_host_iroh(args).await
            } else {
                run_host(args).await
            }
        }
        cli::Command::Join(args) => {
            if args.iroh {
                run_join_iroh(args).await
            } else {
                run_join(args).await
            }
        }
        cli::Command::Probe(args) => run_probe(args).await,
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}

fn require_insecure_dev_transport(acknowledged: bool, mode: &str) -> Result<()> {
    if acknowledged {
        return Ok(());
    }
    bail!(
        "`gs {mode}` requires --insecure-dev-transport: Phase 1 only ships an \
         unauthenticated UDP transport, so the flag is the explicit opt-in"
    )
}

async fn wait_for_ctrl_c() -> Result<()> {
    tokio::signal::ctrl_c()
        .await
        .context("could not listen for Ctrl+C")
}

async fn run_host(args: cli::HostArgs) -> Result<()> {
    require_insecure_dev_transport(args.insecure_dev_transport, "host")?;

    let game_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, args.game_port));
    let tunnel_bind = SocketAddr::from((Ipv4Addr::UNSPECIFIED, args.tunnel_port));
    let host_config = HostConfig::new(game_addr, tunnel_bind, DEFAULT_CHANNEL_CAPACITY)
        .context("invalid host configuration")?;

    let transport = Arc::new(
        UdpTransport::start(
            UdpTransportConfig::host(host_config.tunnel_bind()).with_insecure_dev_transport(true),
        )
        .await
        .context("could not start the UDP tunnel transport")?,
    );
    let bound = transport
        .local_addr()
        .context("could not read the tunnel socket address")?;
    println!("tunnel listening on {bound}");
    println!(
        "forwarding UDP to the game server at {}",
        host_config.game_addr()
    );

    let mapper = if args.upnp {
        Some(start_upnp(args.tunnel_port).await?)
    } else {
        None
    };

    let proxy_config = HostProxyConfig::new(host_config.game_addr())
        .context("invalid host proxy configuration")?;
    let proxy = HostProxy::start(Arc::clone(&transport), proxy_config);
    let _stats = args
        .stats
        .then(|| StatsReporter::spawn(Arc::clone(proxy.stats()), STATS_INTERVAL));

    println!("host is ready; press Ctrl+C to stop");
    wait_for_ctrl_c().await?;
    println!("shutting down host");

    proxy.shutdown().await;
    transport.close().await;
    release_mapper(mapper).await;
    Ok(())
}

async fn run_join(args: cli::JoinArgs) -> Result<()> {
    require_insecure_dev_transport(args.insecure_dev_transport, "join")?;
    let host = args
        .host
        .context("`gs join` without --iroh needs --host ip:port")?;

    let listen_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, args.listen_port));
    let proxy_config =
        ClientProxyConfig::new(listen_addr).context("invalid client proxy configuration")?;

    let transport = Arc::new(
        UdpTransport::start(UdpTransportConfig::client(host).with_insecure_dev_transport(true))
            .await
            .context("could not start the UDP tunnel transport")?,
    );
    let proxy = ClientProxy::start(Arc::clone(&transport), proxy_config)
        .await
        .context("could not start the client proxy")?;
    let local_addr = proxy.local_addr();
    let _stats = args
        .stats
        .then(|| StatsReporter::spawn(Arc::clone(proxy.stats()), STATS_INTERVAL));

    println!("tunnel target: {host}");
    println!("client proxy listening on {local_addr}");
    println!("in the game console run: connect {local_addr}");
    println!("press Ctrl+C to stop");

    wait_for_ctrl_c().await?;
    println!("shutting down client");

    proxy.shutdown().await;
    transport.close().await;
    Ok(())
}

async fn run_probe(args: cli::ProbeArgs) -> Result<()> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, args.game_port));
    let wait = args.timeout();
    println!(
        "querying {addr} with A2S_INFO (timeout {}s)",
        wait.as_secs()
    );

    match probe::query(addr, wait).await? {
        Some(reply) => {
            println!("received {} bytes", reply.len());
            println!("hex:  {}", probe::hex(&reply));
            println!("text: {}", probe::printable(&reply));
        }
        None => println!(
            "no A2S_INFO reply within {}s (timeout); the server may not implement the query",
            wait.as_secs()
        ),
    }
    Ok(())
}

/// Resolves the LAN IPv4 address a router should forward to and asks the
/// gateway for a UDP mapping of the tunnel port.
///
/// The `connect` only selects a route; a UDP socket sends nothing until data is
/// written, so no packet leaves the machine here.
async fn start_upnp(tunnel_port: u16) -> Result<PortMapper> {
    let route_target = SocketAddr::from(([8, 8, 8, 8], 80));
    let lan_ip = detect_local_ipv4(route_target)
        .await
        .context("could not determine the LAN IPv4 address for UPnP")?;
    let local_addr = SocketAddr::new(IpAddr::V4(lan_ip), tunnel_port);
    println!("[upnp] LAN address for the mapping: {local_addr}");

    let config = PortMapConfig::new(local_addr, cli::DEFAULT_UPNP_LEASE)
        .context("invalid UPnP port-mapping configuration")?;
    let mapper = PortMapper::start(Arc::new(IgdDiscovery::new()), config).await;

    match mapper.status() {
        PortMapStatus::Mapped(addr) => {
            println!("[upnp] mapped external UDP {addr} -> {local_addr}");
            println!("[upnp] friends can use tunnel address {addr}");
        }
        PortMapStatus::MappedUnverified(addr) => {
            println!(
                "[upnp] mapped external UDP {addr} -> {local_addr} with a permanent lease (unverified)"
            );
            println!("[upnp] friends can use tunnel address {addr}");
        }
        PortMapStatus::NeedsRelay(reason) => {
            println!("[upnp] needs a relay: {reason}");
            println!(
                "[upnp] the host keeps running; forward UDP {tunnel_port} manually if your ISP allows it"
            );
        }
        PortMapStatus::NotAvailable(reason) => {
            println!("[upnp] not available: {reason}");
            println!("[upnp] continuing without a mapping; forward UDP {tunnel_port} manually");
        }
    }
    Ok(mapper)
}

async fn release_mapper(mapper: Option<PortMapper>) {
    if let Some(mapper) = mapper {
        match mapper.release().await {
            Ok(()) => println!("[upnp] mapping deleted"),
            Err(error) => eprintln!("[upnp] could not delete the mapping: {error}"),
        }
    }
}

/// Builds the iroh transport configuration shared by host and join.
fn iroh_config(
    args_relay: &[String],
    relay_token: Option<&str>,
    relay_token_file: Option<&std::path::Path>,
) -> Result<IrohTransportConfig> {
    let mut config = IrohTransportConfig::host(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)));
    if !args_relay.is_empty() {
        let urls = args_relay
            .iter()
            .map(|url| IrohTransportConfig::parse_relay_url(url))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| anyhow::anyhow!(error))?;
        config = config.with_relays(urls);
    }
    let token = match (relay_token, relay_token_file) {
        (Some(token), _) => Some(token.to_owned()),
        (None, Some(path)) => Some(read_token_file(path, "relay token")?),
        (None, None) => None,
    };
    if let Some(token) = token {
        config = config.with_relay_token(token);
    }
    Ok(config)
}

/// Reads a token file, trimming surrounding whitespace.
///
/// Tokens live in files so they can be rotated and so they do not appear in the
/// process list the way a command-line argument does.
fn read_token_file(path: &std::path::Path, what: &str) -> Result<String> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("could not read the {what} file {}", path.display()))?;
    let token = raw.trim().to_owned();
    if token.is_empty() {
        bail!("the {what} file {} is empty", path.display());
    }
    Ok(token)
}

/// Builds the signal client, presenting a server token when one is configured.
fn signal_client(
    url: &str,
    token: Option<&str>,
    token_file: Option<&std::path::Path>,
) -> Result<SignalClient> {
    let client = SignalClient::new(url).context("invalid --signal URL")?;
    let token = match (token, token_file) {
        (Some(token), _) => Some(token.to_owned()),
        (None, Some(path)) => Some(read_token_file(path, "signal token")?),
        (None, None) => None,
    };
    Ok(match token {
        Some(token) => client.with_token(token),
        None => client,
    })
}

async fn run_host_iroh(args: cli::HostArgs) -> Result<()> {
    let config = iroh_config(
        &args.relay,
        args.relay_token.as_deref(),
        args.relay_token_file.as_deref(),
    )?;
    let transport = IrohTransport::start(config)
        .await
        .context("could not start the iroh endpoint")?;

    let game_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, args.game_port));
    let proxy_config =
        HostProxyConfig::new(game_addr).context("invalid host proxy configuration")?;
    let proxy = HostProxy::start(transport.clone(), proxy_config);
    let _stats = args
        .stats
        .then(|| StatsReporter::spawn(Arc::clone(proxy.stats()), STATS_INTERVAL));

    println!("endpoint id: {}", transport.local_endpoint_id());
    println!();
    println!("Serverless ticket (send this to your friend):");
    println!("{}", transport.ticket());
    println!();
    println!("forwarding UDP to the game server at {game_addr}");

    let signal_task = match &args.signal {
        Some(url) => {
            let client = signal_client(
                url,
                args.signal_token.as_deref(),
                args.signal_token_file.as_deref(),
            )?;
            Some(spawn_room_registration(
                client,
                transport.clone(),
                args.game_port,
                args.auto_approve,
            ))
        }
        None => None,
    };

    println!("host is ready; press Ctrl+C to stop");
    wait_for_ctrl_c().await?;
    println!("shutting down host");

    if let Some(task) = signal_task {
        task.abort();
    }
    proxy.shutdown().await;
    transport.close().await;
    Ok(())
}

/// Registers a room, renews it, and approves joins in the background.
fn spawn_room_registration(
    client: SignalClient,
    transport: IrohTransport,
    game_port: u16,
    auto_approve: bool,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let request = CreateRoomRequest {
            host_endpoint_id: transport.local_endpoint_id(),
            ticket: transport.ticket(),
            game_port,
            ttl_secs: None,
        };
        let room = match client.create_room(&request).await {
            Ok(room) => room,
            Err(error) => {
                eprintln!("[signal] could not create a room: {error}");
                return;
            }
        };
        println!("room code: {}", room.code);
        println!(
            "friend runs: gs join --iroh --signal <url> --room {}",
            room.code
        );

        let mut renew = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            tokio::select! {
                _ = renew.tick() => {
                    if let Err(error) = client.renew_room(&room.code, &room.host_token).await {
                        eprintln!("[signal] renew failed: {error}");
                    }
                }
                pending = client.pending_joins(&room.code, &room.host_token, 20) => {
                    match pending {
                        Ok(list) => {
                            for join in list.joins {
                                println!("[signal] join request {}", join.join_id);
                                let approve = if auto_approve {
                                    println!("[signal] auto-approving {}", join.join_id);
                                    true
                                } else {
                                    prompt_approval(&join.join_id).await
                                };
                                if let Err(error) =
                                    client.decide(&join.join_id, &room.host_token, approve).await
                                {
                                    eprintln!("[signal] could not record the decision: {error}");
                                }
                            }
                        }
                        Err(SignalError::Transport(_) | SignalError::Rejected { .. }) => {
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        }
                        Err(error) => {
                            eprintln!("[signal] polling failed: {error}");
                            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        }
                    }
                }
            }
        }
    })
}

async fn prompt_approval(join_id: &str) -> bool {
    use tokio::io::AsyncBufReadExt;
    print!("Approve join {join_id}? [y/N] ");
    let mut line = String::new();
    let mut stdin = tokio::io::BufReader::new(tokio::io::stdin());
    if stdin.read_line(&mut line).await.is_err() {
        return false;
    }
    let answer = line.trim().to_ascii_lowercase();
    answer == "y" || answer == "yes"
}

async fn run_join_iroh(args: cli::JoinArgs) -> Result<()> {
    let config = iroh_config(
        &args.relay,
        args.relay_token.as_deref(),
        args.relay_token_file.as_deref(),
    )?;
    let (ticket, source) = match (&args.ticket, &args.room) {
        (Some(ticket), _) => (ticket.clone(), "ticket".to_owned()),
        (None, Some(code)) => {
            let url = args
                .signal
                .as_deref()
                .context("--room needs --signal <url>")?;
            let client = signal_client(
                url,
                args.signal_token.as_deref(),
                args.signal_token_file.as_deref(),
            )?;
            let normalized = normalize_room_code(code);
            if !is_valid_room_code(&normalized) {
                bail!("`{code}` is not a valid room code");
            }
            println!("looking up room {normalized} on {url}");
            let join = client
                .join(&normalized)
                .await
                .context("could not create a join request")?;
            println!("waiting for the host to approve this join...");
            let mut status = None;
            for _ in 0..12 {
                let current = client
                    .join_status(&join.join_id, &join.join_secret, 20)
                    .await
                    .context("could not poll the join status")?;
                if current.status == JoinState::Denied {
                    bail!("the host denied the join request");
                }
                if current.status == JoinState::Expired {
                    bail!("the join request expired; ask the host for a new room code");
                }
                if current.status == JoinState::Approved {
                    status = Some(current);
                    break;
                }
            }
            let status = status.context("timed out waiting for host approval")?;
            let ticket = status.ticket.context("approval carried no ticket")?;
            (ticket, format!("room {normalized}"))
        }
        (None, None) => bail!("`gs join --iroh` needs --ticket or --room"),
    };

    let transport = IrohTransport::start(config.for_client(ticket))
        .await
        .context("could not connect through iroh")?;

    let listen_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, args.listen_port));
    let proxy_config =
        ClientProxyConfig::new(listen_addr).context("invalid client proxy configuration")?;
    let proxy = ClientProxy::start(transport.clone(), proxy_config)
        .await
        .context("could not start the client proxy")?;
    let local_addr = proxy.local_addr();
    let _stats = args
        .stats
        .then(|| StatsReporter::spawn(Arc::clone(proxy.stats()), STATS_INTERVAL));

    println!("connected via {source}");
    println!("client proxy listening on {local_addr}");
    println!("in the game console run: connect {local_addr}");
    println!("press Ctrl+C to stop");

    wait_for_ctrl_c().await?;
    println!("shutting down client");

    proxy.shutdown().await;
    transport.close().await;
    Ok(())
}
