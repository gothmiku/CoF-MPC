//! Command-line surface for `gs`.
//!
//! The parser only validates shape (ports, address syntax, flags). Protocol
//! limits live in the library crates so the future GUI gets the same checks.

use std::net::SocketAddr;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use gs_core::config::{DEFAULT_GAME_PORT, DEFAULT_LISTEN_PORT, DEFAULT_TUNNEL_PORT};

/// Default lease requested from the UPnP gateway.
pub const DEFAULT_UPNP_LEASE: Duration = Duration::from_secs(3600);

/// Default `gs probe` wait for an `A2S_INFO` reply.
pub const DEFAULT_PROBE_TIMEOUT_SECONDS: u64 = 2;

/// The `gs` command line.
#[derive(Debug, Parser)]
#[command(
    name = "gs",
    version,
    about = "One-click GoldSrc co-op over the internet (Phase 1 UDP development transport)"
)]
pub struct Cli {
    /// Subcommand to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Top-level subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Host a local GoldSrc server through the tunnel.
    Host(HostArgs),
    /// Join a remote tunnel and expose it on loopback.
    Join(JoinArgs),
    /// Send an A2S_INFO query to a local GoldSrc server.
    Probe(ProbeArgs),
}

/// Arguments for `gs host`.
#[derive(Debug, Args)]
pub struct HostArgs {
    /// Local GoldSrc server port (the host proxy connects to 127.0.0.1).
    #[arg(long, value_name = "PORT", default_value_t = DEFAULT_GAME_PORT, value_parser = parse_port)]
    pub game_port: u16,

    /// UDP port the tunnel listens on and (with --upnp) forwards.
    #[arg(long, value_name = "PORT", default_value_t = DEFAULT_TUNNEL_PORT, value_parser = parse_port)]
    pub tunnel_port: u16,

    /// Try to create a UPnP mapping for the tunnel port.
    #[arg(long)]
    pub upnp: bool,

    /// Print per-direction counters and a size histogram every 5 seconds.
    #[arg(long)]
    pub stats: bool,

    /// Acknowledge that the Phase 1 UDP transport is unauthenticated.
    #[arg(long)]
    pub insecure_dev_transport: bool,

    /// Use the authenticated iroh transport instead of plain UDP.
    #[arg(long)]
    pub iroh: bool,

    /// Relay URL for --iroh; repeatable. Omit to use iroh's default relays.
    #[arg(long, value_name = "URL")]
    pub relay: Vec<String>,

    /// Bearer token for a private relay (Authorization: Bearer).
    #[arg(
        long,
        value_name = "TOKEN",
        requires = "relay",
        conflicts_with = "relay_token_file"
    )]
    pub relay_token: Option<String>,

    /// File holding the relay bearer token; re-read on every use.
    ///
    /// Prefer this over --relay-token: an argument is visible in the process
    /// list, and a file can be rotated without restarting the host.
    #[arg(long, value_name = "PATH", requires = "relay")]
    pub relay_token_file: Option<std::path::PathBuf>,

    /// Signal server URL for short room codes (--iroh only).
    #[arg(long, value_name = "URL")]
    pub signal: Option<String>,

    /// Shared token for a private signal server.
    #[arg(
        long,
        value_name = "TOKEN",
        requires = "signal",
        conflicts_with = "signal_token_file"
    )]
    pub signal_token: Option<String>,

    /// File holding the signal server token.
    #[arg(long, value_name = "PATH", requires = "signal")]
    pub signal_token_file: Option<std::path::PathBuf>,

    /// Approve every join request automatically (testing only).
    #[arg(long, requires = "signal")]
    pub auto_approve: bool,
}

/// Arguments for `gs join`.
#[derive(Debug, Args)]
pub struct JoinArgs {
    /// Host tunnel endpoint, `ip:port`. Required unless --ticket/--room is used.
    #[arg(
        long,
        value_name = "IP:PORT",
        required_unless_present_any = ["ticket", "room"],
        conflicts_with_all = ["ticket", "room"]
    )]
    pub host: Option<SocketAddr>,

    /// Loopback port the local game connects to; auto-increments when busy.
    #[arg(long, value_name = "PORT", default_value_t = DEFAULT_LISTEN_PORT, value_parser = parse_port)]
    pub listen_port: u16,

    /// Print per-direction counters and a size histogram every 5 seconds.
    #[arg(long)]
    pub stats: bool,

    /// Acknowledge that the Phase 1 UDP transport is unauthenticated.
    #[arg(long)]
    pub insecure_dev_transport: bool,

    /// Use the authenticated iroh transport.
    #[arg(long)]
    pub iroh: bool,

    /// Long `endpoint...` ticket from the host (serverless, --iroh).
    #[arg(long, value_name = "TICKET")]
    pub ticket: Option<String>,

    /// Short room code from the host (--iroh, requires --signal).
    #[arg(long, value_name = "CODE", requires = "signal")]
    pub room: Option<String>,

    /// Signal server URL used to resolve --room.
    #[arg(long, value_name = "URL")]
    pub signal: Option<String>,

    /// Shared token for a private signal server.
    #[arg(
        long,
        value_name = "TOKEN",
        requires = "signal",
        conflicts_with = "signal_token_file"
    )]
    pub signal_token: Option<String>,

    /// File holding the signal server token.
    #[arg(long, value_name = "PATH", requires = "signal")]
    pub signal_token_file: Option<std::path::PathBuf>,

    /// Relay URL for --iroh; repeatable. Omit to use iroh's default relays.
    #[arg(long, value_name = "URL")]
    pub relay: Vec<String>,

    /// Bearer token for a private relay (Authorization: Bearer).
    #[arg(
        long,
        value_name = "TOKEN",
        requires = "relay",
        conflicts_with = "relay_token_file"
    )]
    pub relay_token: Option<String>,

    /// File holding the relay bearer token.
    #[arg(long, value_name = "PATH", requires = "relay")]
    pub relay_token_file: Option<std::path::PathBuf>,
}

/// Arguments for `gs probe`.
#[derive(Debug, Args)]
pub struct ProbeArgs {
    /// Local GoldSrc server port to query on 127.0.0.1.
    #[arg(long, value_name = "PORT", default_value_t = DEFAULT_GAME_PORT, value_parser = parse_port)]
    pub game_port: u16,

    /// How long to wait for a reply.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = DEFAULT_PROBE_TIMEOUT_SECONDS,
        value_parser = parse_positive_seconds
    )]
    pub timeout_seconds: u64,
}

impl ProbeArgs {
    /// Reply timeout as a [`Duration`].
    #[must_use]
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_seconds)
    }
}

fn parse_port(raw: &str) -> Result<u16, String> {
    let port: u16 = raw
        .parse()
        .map_err(|_| "expected a port number in 1..=65535".to_owned())?;
    if port == 0 {
        return Err("port must be non-zero".to_owned());
    }
    Ok(port)
}

fn parse_positive_seconds(raw: &str) -> Result<u64, String> {
    let seconds: u64 = raw
        .parse()
        .map_err(|_| "expected a whole number of seconds".to_owned())?;
    if seconds == 0 {
        return Err("timeout must be greater than zero".to_owned());
    }
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_defaults_match_the_shared_constants() {
        let cli = Cli::try_parse_from(["gs", "host"]).expect("host should parse");
        let Command::Host(args) = cli.command else {
            panic!("expected host");
        };
        assert_eq!(args.game_port, DEFAULT_GAME_PORT);
        assert_eq!(args.tunnel_port, DEFAULT_TUNNEL_PORT);
        assert!(!args.upnp);
        assert!(!args.stats);
        assert!(!args.insecure_dev_transport);
    }

    #[test]
    fn host_accepts_all_flags() {
        let cli = Cli::try_parse_from([
            "gs",
            "host",
            "--game-port",
            "27016",
            "--tunnel-port",
            "27100",
            "--upnp",
            "--stats",
            "--insecure-dev-transport",
        ])
        .expect("host should parse");
        let Command::Host(args) = cli.command else {
            panic!("expected host");
        };
        assert_eq!(args.game_port, 27016);
        assert_eq!(args.tunnel_port, 27100);
        assert!(args.upnp);
        assert!(args.stats);
        assert!(args.insecure_dev_transport);
    }

    #[test]
    fn join_parses_the_host_endpoint_and_defaults() {
        let cli = Cli::try_parse_from(["gs", "join", "--host", "203.0.113.5:27050"])
            .expect("join should parse");
        let Command::Join(args) = cli.command else {
            panic!("expected join");
        };
        assert_eq!(args.host, Some("203.0.113.5:27050".parse().unwrap()));
        assert_eq!(args.listen_port, DEFAULT_LISTEN_PORT);
        assert!(!args.insecure_dev_transport);
        assert!(!args.iroh);
    }

    #[test]
    fn probe_uses_the_default_port_and_timeout() {
        let cli = Cli::try_parse_from(["gs", "probe"]).expect("probe should parse");
        let Command::Probe(args) = cli.command else {
            panic!("expected probe");
        };
        assert_eq!(args.game_port, DEFAULT_GAME_PORT);
        assert_eq!(args.timeout(), Duration::from_secs(2));
    }

    #[test]
    fn zero_ports_and_zero_timeouts_are_rejected() {
        assert!(Cli::try_parse_from(["gs", "host", "--game-port", "0"]).is_err());
        assert!(Cli::try_parse_from(["gs", "host", "--tunnel-port", "0"]).is_err());
        assert!(
            Cli::try_parse_from(["gs", "join", "--host", "127.0.0.1:1", "--listen-port", "0"])
                .is_err()
        );
        assert!(Cli::try_parse_from(["gs", "probe", "--timeout-seconds", "0"]).is_err());
    }

    #[test]
    fn join_requires_an_explicit_host_endpoint() {
        assert!(Cli::try_parse_from(["gs", "join"]).is_err());
        assert!(Cli::try_parse_from(["gs", "join", "--host", "127.0.0.1"]).is_err());
    }

    #[test]
    fn iroh_join_accepts_a_ticket_or_a_room_code() {
        let cli = Cli::try_parse_from(["gs", "join", "--iroh", "--ticket", "endpointabc"])
            .expect("ticket join should parse");
        let Command::Join(args) = cli.command else {
            panic!("expected join");
        };
        assert!(args.iroh);
        assert_eq!(args.ticket.as_deref(), Some("endpointabc"));
        assert_eq!(args.host, None);

        let cli = Cli::try_parse_from([
            "gs",
            "join",
            "--iroh",
            "--signal",
            "https://s.example",
            "--room",
            "ABCD1234",
        ])
        .expect("room join should parse");
        let Command::Join(args) = cli.command else {
            panic!("expected join");
        };
        assert_eq!(args.room.as_deref(), Some("ABCD1234"));

        assert!(Cli::try_parse_from(["gs", "join", "--room", "ABCD1234"]).is_err());
        assert!(
            Cli::try_parse_from([
                "gs",
                "join",
                "--host",
                "127.0.0.1:2",
                "--ticket",
                "endpointabc"
            ])
            .is_err()
        );
    }

    #[test]
    fn iroh_host_parses_relays_and_signal() {
        let cli = Cli::try_parse_from([
            "gs",
            "host",
            "--iroh",
            "--relay",
            "https://relay.example",
            "--signal",
            "https://signal.example",
            "--auto-approve",
        ])
        .expect("iroh host should parse");
        let Command::Host(args) = cli.command else {
            panic!("expected host");
        };
        assert!(args.iroh);
        assert_eq!(args.relay, vec!["https://relay.example"]);
        assert!(args.auto_approve);
        assert!(args.relay_token.is_none());
        assert!(Cli::try_parse_from(["gs", "host", "--auto-approve"]).is_err());
    }

    #[test]
    fn relay_token_requires_an_explicit_relay() {
        let cli = Cli::try_parse_from([
            "gs",
            "host",
            "--iroh",
            "--relay",
            "https://relay.example",
            "--relay-token",
            "secret",
        ])
        .expect("relay token with a relay should parse");
        let Command::Host(args) = cli.command else {
            panic!("expected host");
        };
        assert_eq!(args.relay_token.as_deref(), Some("secret"));

        // A token without relay URLs is a configuration mistake.
        assert!(Cli::try_parse_from(["gs", "host", "--iroh", "--relay-token", "secret"]).is_err());
    }
}
