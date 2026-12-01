//! The `gs-signal-server` binary.
//!
//! Small on purpose: one process, in-memory state, optional in-process TLS.
//! Put it behind Caddy/nginx if you prefer terminating TLS outside.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use axum_server::tls_rustls::RustlsConfig;
use clap::Parser;
use gs_signal_server::{
    RouterConfig, ServerToken, SignalStore, StoreConfig, render_metrics, router_with,
};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

/// A room-code signal server for GoldSrc P2P.
#[derive(Debug, Parser)]
#[command(name = "gs-signal-server", version, about)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "0.0.0.0:8080")]
    bind: SocketAddr,
    /// PEM certificate chain. Requires --tls-key.
    #[arg(long, value_name = "PEM")]
    tls_cert: Option<PathBuf>,
    /// PEM private key. Requires --tls-cert.
    #[arg(long, value_name = "PEM")]
    tls_key: Option<PathBuf>,
    /// Room lifetime without renewal.
    #[arg(long, default_value_t = 120)]
    room_ttl_secs: u64,
    /// Join-approval lifetime.
    #[arg(long, default_value_t = 30)]
    join_ttl_secs: u64,
    /// Maximum live rooms.
    #[arg(long, default_value_t = 10_000)]
    max_rooms: usize,
    /// Maximum pending joins per room.
    #[arg(long, default_value_t = 8)]
    max_pending: usize,
    /// Room creations per IP per minute.
    #[arg(long, default_value_t = 5)]
    create_per_min: u32,
    /// Join requests per IP per minute.
    #[arg(long, default_value_t = 10)]
    join_per_min: u32,
    /// Room lookups per IP per minute.
    #[arg(long, default_value_t = 30)]
    lookup_per_min: u32,
    /// Host approve/deny decisions per IP per minute.
    #[arg(long, default_value_t = 60)]
    approve_per_min: u32,
    /// Maximum long polls in flight across the server.
    #[arg(long, default_value_t = 512)]
    max_waiters: usize,
    /// Shared server token. When set, creating rooms/joins and host operations
    /// need `Authorization: Bearer <token>`. Prefer --api-token-file.
    #[arg(long, value_name = "TOKEN", conflicts_with = "api_token_file")]
    api_token: Option<String>,
    /// File holding the shared server token. Re-read every
    /// --api-token-reload-secs seconds, so rotation is "write the file".
    #[arg(long, value_name = "PATH")]
    api_token_file: Option<PathBuf>,
    /// How often --api-token-file is re-read; 0 disables reloading.
    #[arg(long, default_value_t = 60)]
    api_token_reload_secs: u64,
    /// Bind address for the /metrics endpoint; omit to serve none.
    #[arg(long, value_name = "ADDR")]
    metrics_bind: Option<SocketAddr>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let args = Args::parse();
    if args.room_ttl_secs == 0 || args.join_ttl_secs == 0 {
        bail!("--room-ttl-secs and --join-ttl-secs must be greater than zero");
    }
    let tls = match (&args.tls_cert, &args.tls_key) {
        (Some(cert), Some(key)) => Some((cert.clone(), key.clone())),
        (None, None) => None,
        _ => bail!("--tls-cert and --tls-key must be supplied together"),
    };

    let config = StoreConfig {
        room_ttl: Duration::from_secs(args.room_ttl_secs),
        join_ttl: Duration::from_secs(args.join_ttl_secs),
        max_rooms: args.max_rooms,
        max_pending_per_room: args.max_pending,
        create_per_min: args.create_per_min,
        join_per_min: args.join_per_min,
        lookup_per_min: args.lookup_per_min,
        approve_per_min: args.approve_per_min,
        max_waiters: args.max_waiters,
    };
    if config.max_waiters == 0 {
        bail!("--max-waiters must be greater than zero");
    }
    let store = Arc::new(SignalStore::new(config));

    let token = match (&args.api_token, &args.api_token_file) {
        (Some(value), _) => {
            warn!(
                "using a token from the command line; it is visible in the process list - prefer --api-token-file"
            );
            Some(Arc::new(ServerToken::new(value.clone())))
        }
        (None, Some(path)) => Some(Arc::new(
            ServerToken::from_file(path)
                .with_context(|| format!("could not read the token file {}", path.display()))?,
        )),
        (None, None) => None,
    };
    let router_config = match &token {
        Some(token) => RouterConfig {
            token: Some(Arc::clone(token)),
        },
        None => {
            warn!("no server token configured; anyone who can reach this port can create rooms");
            RouterConfig::open()
        }
    };

    let app = router_with(Arc::clone(&store), router_config);
    let sweeper = tokio::spawn({
        let store = Arc::clone(&store);
        async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            loop {
                ticker.tick().await;
                store.sweep(Instant::now());
            }
        }
    });
    // Token rotation: re-read the file so an operator with a short TTL can
    // reissue it on the same schedule without restarting the server.
    let reloader = match (&token, args.api_token_reload_secs) {
        (Some(token), secs) if secs > 0 => Some(tokio::spawn({
            let token = Arc::clone(token);
            async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(secs));
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    match token.reload() {
                        Ok(true) => info!("server token rotated from file"),
                        Ok(false) => {}
                        Err(error) => {
                            warn!(%error, "could not re-read the token file; keeping the old token")
                        }
                    }
                }
            }
        })),
        _ => None,
    };

    let metrics = match args.metrics_bind {
        Some(bind) => Some(spawn_metrics(bind, Arc::clone(&store)).await?),
        None => None,
    };

    match tls {
        Some((cert, key)) => {
            let tls = RustlsConfig::from_pem_file(&cert, &key)
                .await
                .with_context(|| format!("could not load TLS material from {}", cert.display()))?;
            info!(bind = %args.bind, "signal server listening with TLS");
            axum_server::bind_rustls(args.bind, tls)
                .serve(app.into_make_service_with_connect_info::<SocketAddr>())
                .await
                .context("signal server failed")?;
        }
        None => {
            warn!(
                bind = %args.bind,
                "serving plain HTTP; terminate TLS with a reverse proxy or pass --tls-cert/--tls-key"
            );
            let listener = tokio::net::TcpListener::bind(args.bind)
                .await
                .with_context(|| format!("could not bind {}", args.bind))?;
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .context("signal server failed")?;
        }
    }
    sweeper.abort();
    if let Some(reloader) = reloader {
        reloader.abort();
    }
    if let Some(metrics) = metrics {
        metrics.abort();
    }
    Ok(())
}

/// Serves `/metrics` on its own listener.
///
/// Separate from the public port on purpose: the exposition is plain text and
/// unauthenticated, so the default deployment binds it to loopback and lets the
/// reverse proxy (or a scraper on the same host) reach it.
async fn spawn_metrics(
    bind: SocketAddr,
    store: Arc<SignalStore>,
) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("could not bind the metrics endpoint at {bind}"))?;
    if !bind.ip().is_loopback() {
        warn!(%bind, "the metrics endpoint is bound to a non-loopback address and has no authentication");
    }
    info!(%bind, "serving /metrics");
    Ok(tokio::spawn(async move {
        let app = axum::Router::new().route(
            "/metrics",
            axum::routing::get(move || {
                let store = Arc::clone(&store);
                async move {
                    (
                        [("content-type", "text/plain; version=0.0.4")],
                        render_metrics(&store.metrics()),
                    )
                }
            }),
        );
        if let Err(error) = axum::serve(listener, app).await {
            warn!(%error, "the metrics endpoint stopped");
        }
    }))
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}
