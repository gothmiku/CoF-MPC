//! End-to-end latency bench over the real proxy path.
//!
//!   cargo run --release -p gs-testkit --example latency_bench -- \
//!       --pps 1000 --seconds 60 --payload-size 512
//!
//! Everything runs on loopback in one process:
//!
//!   bench socket -> ClientProxy -> UdpTransport (client)
//!                -> UdpTransport (host) -> HostProxy -> FakeGameServer
//!                -> and back the same way
//!
//! The reported round trip therefore contains both proxies and the tunnel
//! framing, but no WAN, Wi-Fi, or router. It is a lower bound for real play.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use gs_proxy::{ClientProxy, ClientProxyConfig, HostProxy, HostProxyConfig};
use gs_testkit::{FakeGameServer, FakeServerConfig, LatencyBenchConfig, run_latency_bench};
use gs_transport_udp::{UdpTransport, UdpTransportConfig};

const DEFAULT_PPS: u32 = 1000;
const DEFAULT_SECONDS: u64 = 60;
const DEFAULT_PAYLOAD_SIZE: usize = 512;

struct Args {
    pps: u32,
    seconds: u64,
    payload_size: usize,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args()?;

    let server = FakeGameServer::start(FakeServerConfig::new()).await?;
    let host_transport = Arc::new(
        UdpTransport::start(
            UdpTransportConfig::host(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                .with_insecure_dev_transport(true),
        )
        .await?,
    );
    let tunnel_addr = host_transport.local_addr()?;
    let host_proxy = HostProxy::start(
        Arc::clone(&host_transport),
        HostProxyConfig::new(server.local_addr())?,
    );

    let client_transport = Arc::new(
        UdpTransport::start(
            UdpTransportConfig::client(tunnel_addr).with_insecure_dev_transport(true),
        )
        .await?,
    );
    let client_proxy = ClientProxy::start(
        Arc::clone(&client_transport),
        ClientProxyConfig::new(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?,
    )
    .await?;

    println!(
        "path: bench -> client proxy {} -> tunnel {} -> host proxy -> fake server {}",
        client_proxy.local_addr(),
        tunnel_addr,
        server.local_addr()
    );
    println!(
        "running {} pps for {} s with {} byte datagrams...",
        args.pps, args.seconds, args.payload_size
    );

    let config = LatencyBenchConfig::new(
        client_proxy.local_addr(),
        args.pps,
        Duration::from_secs(args.seconds),
        args.payload_size,
    )?;
    let report = run_latency_bench(&config).await?;

    println!("\n{report}\n");
    println!("client proxy stats:\n{}", client_proxy.snapshot());
    println!("\nhost proxy stats:\n{}", host_proxy.snapshot());
    println!(
        "\nfake server saw {} distinct source address(es)",
        server.sources().len()
    );

    client_proxy.shutdown().await;
    client_transport.close().await;
    host_proxy.shutdown().await;
    host_transport.close().await;
    server.shutdown().await;
    Ok(())
}

fn parse_args() -> Result<Args, Box<dyn std::error::Error>> {
    let mut args = Args {
        pps: DEFAULT_PPS,
        seconds: DEFAULT_SECONDS,
        payload_size: DEFAULT_PAYLOAD_SIZE,
    };
    let mut raw = std::env::args().skip(1);
    while let Some(flag) = raw.next() {
        match flag.as_str() {
            "--pps" => {
                args.pps = next_value(&mut raw, "--pps")?
                    .parse()
                    .map_err(|_| "invalid --pps value")?;
            }
            "--seconds" => {
                args.seconds = next_value(&mut raw, "--seconds")?
                    .parse()
                    .map_err(|_| "invalid --seconds value")?;
            }
            "--payload-size" => {
                args.payload_size = next_value(&mut raw, "--payload-size")?
                    .parse()
                    .map_err(|_| "invalid --payload-size value")?;
            }
            "--help" | "-h" => {
                println!(
                    "usage: latency_bench [--pps N] [--seconds N] [--payload-size BYTES]\n\
                     defaults: --pps {DEFAULT_PPS} --seconds {DEFAULT_SECONDS} \
                     --payload-size {DEFAULT_PAYLOAD_SIZE}"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}; try --help").into()),
        }
    }
    Ok(args)
}

fn next_value(
    raw: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    raw.next()
        .ok_or_else(|| format!("{flag} needs a value").into())
}
