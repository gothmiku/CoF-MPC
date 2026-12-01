//! The session actor: one task owns every piece of session state.
//!
//! Commands arrive on a bounded `mpsc`, snapshots leave on a `watch`. Network
//! tasks (transport receive loop, A2S probe, UPnP discovery) never touch session
//! state directly; they send messages to this actor, which is the single writer.
//! That is what keeps peer bookkeeping, state transitions, and shutdown
//! ordering consistent without locks.

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use gs_core::config::{DEFAULT_CHANNEL_CAPACITY, HostConfig};
use gs_core::{PeerId, Transport, TransportEvent};
use gs_portmap::{GatewayDiscovery, PortMapConfig, PortMapStatus, PortMapper, detect_local_ipv4};
use gs_proxy::{ClientProxy, ClientProxyConfig, HostProxy, HostProxyConfig};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, interval};
use tracing::{debug, info, warn};

use crate::command::{EngineCommand, HostSettings, JoinSettings, JoinTarget};
use crate::error::EngineError;
use crate::room_code::RoomCode;
use crate::session::SessionState;
use crate::signaling::{JOIN_POLL_WAIT_SECS, ROOM_RENEW_INTERVAL, RoomSignaling};
use crate::snapshot::{
    EngineSnapshot, GameDetection, HostView, JoinView, PathKind, PeerView, RoomStateView,
    StatsView, UpnpView,
};
use crate::throttle::SnapshotThrottle;
use crate::tunnel::{ClientTarget, SplitTransport, TransportFactory, Tunnel};

/// Default command queue depth.
pub const DEFAULT_COMMAND_CAPACITY: usize = 32;

/// Default periodic snapshot interval (~1 Hz).
pub const DEFAULT_SNAPSHOT_INTERVAL: Duration = Duration::from_secs(1);

/// Default interval between A2S game probes.
pub const DEFAULT_PROBE_INTERVAL: Duration = Duration::from_secs(2);

/// Default wait for one A2S reply.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_millis(800);

/// Route target used only to pick the LAN interface; a UDP `connect` sends
/// nothing (see `docs/ASSUMPTIONS.md` item 17).
pub fn default_route_target() -> SocketAddr {
    SocketAddr::from(([8, 8, 8, 8], 80))
}

/// Engine-wide settings shared by every session.
#[derive(Clone)]
pub struct EngineConfig {
    /// How often statistics and RTT are refreshed and published.
    pub snapshot_interval: Duration,
    /// Command queue depth.
    pub command_capacity: usize,
    /// A2S probe interval on the host.
    pub probe_interval: Duration,
    /// Per-probe timeout.
    pub probe_timeout: Duration,
    /// Explicit acknowledgement for the unauthenticated development transport.
    pub allow_insecure_dev_transport: bool,
    /// UPnP gateway implementation. `None` disables mapping even when the host
    /// asks for it; tests rely on that, and so does any build without UPnP.
    pub gateway: Option<Arc<dyn GatewayDiscovery>>,
    /// Route target for LAN address detection.
    pub route_target: SocketAddr,
    /// Signal server used for short room codes. `None` leaves room sharing to
    /// the long ticket, which needs no server at all.
    pub signaling: Option<Arc<dyn RoomSignaling>>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            snapshot_interval: DEFAULT_SNAPSHOT_INTERVAL,
            command_capacity: DEFAULT_COMMAND_CAPACITY,
            probe_interval: DEFAULT_PROBE_INTERVAL,
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
            allow_insecure_dev_transport: false,
            gateway: None,
            route_target: default_route_target(),
            signaling: None,
        }
    }
}

impl EngineConfig {
    /// Sets the explicit insecure-transport acknowledgement.
    #[must_use]
    pub fn with_insecure_dev_transport(mut self, allowed: bool) -> Self {
        self.allow_insecure_dev_transport = allowed;
        self
    }

    /// Installs the UPnP gateway implementation.
    #[must_use]
    pub fn with_gateway(mut self, gateway: Arc<dyn GatewayDiscovery>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// Enables short room codes through a signal server.
    #[must_use]
    pub fn with_signaling(mut self, signaling: Arc<dyn RoomSignaling>) -> Self {
        self.signaling = Some(signaling);
        self
    }

    /// Overrides the periodic snapshot interval.
    #[must_use]
    pub fn with_snapshot_interval(mut self, interval: Duration) -> Self {
        self.snapshot_interval = interval;
        self
    }

    /// Overrides the A2S probe interval and timeout.
    #[must_use]
    pub fn with_probe_timing(mut self, interval: Duration, timeout: Duration) -> Self {
        self.probe_interval = interval;
        self.probe_timeout = timeout;
        self
    }
}

/// Internal messages from network tasks.
///
/// Every message carries the generation of the session that produced it; the
/// actor ignores anything from an older generation, so a probe or UPnP result
/// that arrives after Stop-then-Start cannot touch the new session.
enum Message {
    Transport {
        generation: u64,
        event: TransportEvent,
    },
    TransportClosed {
        generation: u64,
    },
    Network {
        generation: u64,
        lan: Option<SocketAddr>,
        external: Option<SocketAddr>,
        mapper: Option<PortMapper>,
        upnp: UpnpView,
    },
    Probe {
        generation: u64,
        answered: bool,
    },
    /// Result of registering a room with the signal server.
    Room {
        generation: u64,
        code: String,
        host_token: String,
        state: RoomStateView,
    },
    /// One join request was auto-approved (or failed to be).
    JoinDecision {
        generation: u64,
        approved: bool,
        error: Option<String>,
    },
}

/// Which side of the tunnel this session runs.
enum Mode {
    Host,
    Join {
        host: String,
        listen_addr: SocketAddr,
    },
}

/// Uniform handle over the two proxy flavours.
enum Proxy {
    Host(HostProxy),
    Client(ClientProxy),
}

impl Proxy {
    fn snapshot(&self) -> gs_proxy::StatsSnapshot {
        match self {
            Self::Host(proxy) => proxy.snapshot(),
            Self::Client(proxy) => proxy.snapshot(),
        }
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        match self {
            Self::Host(_) => None,
            Self::Client(proxy) => Some(proxy.local_addr()),
        }
    }

    async fn shutdown(self) {
        match self {
            Self::Host(proxy) => proxy.shutdown().await,
            Self::Client(proxy) => proxy.shutdown().await,
        }
    }
}

/// A running session.
struct Session<T: Tunnel> {
    mode: Mode,
    tunnel: T,
    proxy: Proxy,
    peers: BTreeSet<PeerId>,
    room_code: Option<String>,
    /// State of the signal-server room, if one was requested.
    room_state: RoomStateView,
    /// Host-only token that may renew, approve for, and close the room.
    room_host_token: Option<String>,
    /// Join requests auto-approved since the room went live.
    joins_approved: u32,
    public_endpoint: Option<SocketAddr>,
    lan_endpoint: Option<SocketAddr>,
    tunnel_endpoint: Option<SocketAddr>,
    upnp: UpnpView,
    a2s_answered: bool,
    probes: u64,
    mapper: Option<PortMapper>,
    tasks: Vec<JoinHandle<()>>,
}

struct Actor<F: TransportFactory> {
    config: EngineConfig,
    factory: F,
    messages: mpsc::Sender<Message>,
    snapshots: watch::Sender<EngineSnapshot>,
    throttle: SnapshotThrottle,
    session: Option<Session<F::Tunnel>>,
    snapshot: EngineSnapshot,
    generation: u64,
}

/// Runs the actor until the command channel closes.
pub async fn run<F: TransportFactory>(
    config: EngineConfig,
    factory: F,
    mut commands: mpsc::Receiver<EngineCommand>,
    snapshots: watch::Sender<EngineSnapshot>,
) {
    let (message_tx, mut message_rx) = mpsc::channel(DEFAULT_CHANNEL_CAPACITY);
    let mut actor = Actor {
        snapshot: EngineSnapshot::idle(config.allow_insecure_dev_transport),
        throttle: SnapshotThrottle::new(config.snapshot_interval),
        config,
        factory,
        messages: message_tx,
        snapshots,
        session: None,
        generation: 0,
    };
    actor.publish(true);
    debug!(
        target: "gs_engine",
        snapshot_interval_ms = actor.throttle.interval().as_millis(),
        "engine actor started"
    );

    let period = actor.config.snapshot_interval.max(Duration::from_millis(1));
    let mut ticker = interval(period);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The first tick completes immediately; the loop only needs later ones.
    ticker.tick().await;

    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => actor.handle_command(command).await,
                None => break,
            },
            message = message_rx.recv() => match message {
                Some(message) => actor.handle_message(message).await,
                None => break,
            },
            _ = ticker.tick() => actor.on_tick(),
        }
    }

    actor.stop_session().await;
    actor.publish(true);
    debug!(target: "gs_engine", "engine actor stopped");
}

impl<F: TransportFactory> Actor<F> {
    async fn handle_command(&mut self, command: EngineCommand) {
        let result = match command {
            EngineCommand::CreateRoom(settings) => self.create_room(settings).await,
            EngineCommand::JoinRoom(settings) => self.join_room(settings).await,
            EngineCommand::Stop => {
                self.stop_session().await;
                Ok(())
            }
            EngineCommand::RefreshNow => Ok(()),
        };
        match result {
            Ok(()) => self.snapshot.error = None,
            Err(error) => {
                warn!(target: "gs_engine", %error, "command failed");
                self.snapshot.error = Some(error.to_string());
            }
        }
        self.publish(true);
    }

    fn on_tick(&mut self) {
        self.publish(false);
    }

    fn transition(&mut self, next: SessionState) -> Result<(), EngineError> {
        let current = self.snapshot.session;
        if current == next {
            return Ok(());
        }
        let next = current.transition(next)?;
        debug!(
            target: "gs_engine",
            previous = current.as_str(),
            next = next.as_str(),
            "session state"
        );
        self.snapshot.session = next;
        self.snapshot.color = next.color();
        Ok(())
    }

    fn publish(&mut self, urgent: bool) {
        self.refresh_views();
        if self.throttle.should_emit(Instant::now(), urgent) {
            // No receivers is a normal shutdown race, not an error.
            let _ = self.snapshots.send(self.snapshot.clone());
        }
    }
}

impl<F: TransportFactory> Actor<F> {
    async fn create_room(&mut self, settings: HostSettings) -> Result<(), EngineError> {
        if self.session.is_some() {
            return Err(EngineError::Rejected(
                "stop the current session before creating a room".to_owned(),
            ));
        }
        if !self.config.allow_insecure_dev_transport && !self.factory.uses_tickets() {
            return Err(EngineError::InsecureTransportNotAcknowledged);
        }

        // Validate everything that can fail before touching a socket.
        let host_config = HostConfig::new(
            settings.game_addr,
            settings.tunnel_bind,
            DEFAULT_CHANNEL_CAPACITY,
        )?;
        let proxy_config = HostProxyConfig::new(host_config.game_addr())?;

        self.transition(SessionState::Preparing)?;
        self.publish(true);
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let tunnel = match self.factory.start_host(host_config.tunnel_bind()).await {
            Ok(tunnel) => tunnel,
            Err(error) => {
                let _ = self.transition(SessionState::Idle);
                return Err(error);
            }
        };
        let tunnel_endpoint = tunnel.local_addr();
        let (proxy_transport, engine_events) =
            SplitTransport::pair(tunnel.clone(), DEFAULT_CHANNEL_CAPACITY);
        let proxy = Proxy::Host(HostProxy::start(proxy_transport, proxy_config));
        let mut tasks = vec![spawn_event_forwarder(
            generation,
            engine_events,
            self.messages.clone(),
        )];
        tasks.push(spawn_probe(
            generation,
            settings.game_addr,
            self.config.probe_interval,
            self.config.probe_timeout,
            self.messages.clone(),
        ));
        let upnp = if settings.upnp {
            UpnpView::Discovering
        } else {
            UpnpView::Disabled
        };

        self.session = Some(Session {
            mode: Mode::Host,
            tunnel,
            proxy,
            peers: BTreeSet::new(),
            room_code: None,
            room_state: RoomStateView::Off,
            room_host_token: None,
            joins_approved: 0,
            public_endpoint: None,
            lan_endpoint: None,
            tunnel_endpoint,
            upnp,
            a2s_answered: false,
            probes: 0,
            mapper: None,
            tasks,
        });
        self.transition(SessionState::Signaling)?;

        // An iroh ticket replaces room-code discovery: the ticket already
        // carries the relay and the endpoint identity, so there is nothing for
        // UPnP or LAN detection to publish. A short code, when a signal server
        // is configured, is the ticket registered under that code.
        let ticket = self
            .session
            .as_ref()
            .and_then(|session| Transport::ticket(&session.tunnel));
        if let Some(ticket) = ticket {
            if let Some(signaling) = self.config.signaling.clone() {
                let task = spawn_room_registration(
                    generation,
                    signaling,
                    ticket.clone(),
                    settings.game_port(),
                    self.messages.clone(),
                );
                if let Some(session) = self.session.as_mut() {
                    session.room_state = RoomStateView::Registering;
                    session.tasks.push(task);
                }
                info!(target: "gs_engine", "host session started; publishing a room code");
            } else {
                info!(target: "gs_engine", "host session started with a serverless ticket");
            }
            return Ok(());
        }

        // Discovery, address resolution, and UPnP run off the actor so a slow
        // router can never stall commands or snapshots.
        let port = tunnel_endpoint
            .map(|addr| addr.port())
            .unwrap_or_else(|| settings.tunnel_bind.port());
        tokio::spawn(prepare_network(
            generation,
            self.messages.clone(),
            settings,
            port,
            self.config.gateway.clone(),
            self.config.route_target,
        ));
        info!(target: "gs_engine", ?tunnel_endpoint, "host session started");
        Ok(())
    }
}

impl<F: TransportFactory> Actor<F> {
    async fn join_room(&mut self, settings: JoinSettings) -> Result<(), EngineError> {
        if self.session.is_some() {
            return Err(EngineError::Rejected(
                "stop the current session before joining another".to_owned(),
            ));
        }

        let target = match &settings.target {
            JoinTarget::RoomCode(text) => {
                if self.factory.uses_tickets() {
                    // A ticket-based transport cannot reach a host from an
                    // ip:port, so the code has to be resolved into the host's
                    // ticket by the signal server. This waits for the host to
                    // approve, so it happens before any socket is bound.
                    let Some(signaling) = self.config.signaling.clone() else {
                        return Err(EngineError::SignalingNotConfigured);
                    };
                    let ticket = signaling.join_code(text.clone()).await?;
                    ClientTarget::Ticket(ticket)
                } else {
                    ClientTarget::Udp(crate::room_code::decode(text)?)
                }
            }
            JoinTarget::Endpoint(endpoint) => ClientTarget::Udp(*endpoint),
            JoinTarget::Ticket(ticket) => ClientTarget::Ticket(ticket.clone()),
        };
        if self.factory.uses_tickets() && matches!(target, ClientTarget::Udp(_)) {
            return Err(EngineError::Rejected(
                "the iroh tunnel needs a room code or a ticket, not an ip:port".to_owned(),
            ));
        }
        if let ClientTarget::Udp(host) = &target {
            if !self.config.allow_insecure_dev_transport {
                return Err(EngineError::InsecureTransportNotAcknowledged);
            }
            if host.port() == 0 || host.ip().is_unspecified() {
                return Err(EngineError::Config(format!(
                    "host endpoint {host} is not usable"
                )));
            }
        }
        let host_label = target.label();
        // The client proxy validates its own loopback listener; port 0 is
        // allowed and picks a free port, which is what the UI requests.
        let proxy_config = ClientProxyConfig::new(settings.listen_addr)?;

        self.transition(SessionState::Preparing)?;
        self.publish(true);
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let tunnel = match self.factory.start_client(target).await {
            Ok(tunnel) => tunnel,
            Err(error) => {
                let _ = self.transition(SessionState::Idle);
                return Err(error);
            }
        };
        let (proxy_transport, engine_events) =
            SplitTransport::pair(tunnel.clone(), DEFAULT_CHANNEL_CAPACITY);
        let proxy = match ClientProxy::start(proxy_transport, proxy_config).await {
            Ok(proxy) => proxy,
            Err(error) => {
                let _ = self.transition(SessionState::Idle);
                return Err(error.into());
            }
        };
        let tunnel_endpoint = tunnel.local_addr();
        let tasks = vec![spawn_event_forwarder(
            generation,
            engine_events,
            self.messages.clone(),
        )];

        self.session = Some(Session {
            mode: Mode::Join {
                host: host_label.clone(),
                listen_addr: settings.listen_addr,
            },
            tunnel,
            proxy: Proxy::Client(proxy),
            peers: BTreeSet::new(),
            room_code: None,
            room_state: RoomStateView::Off,
            room_host_token: None,
            joins_approved: 0,
            public_endpoint: None,
            lan_endpoint: None,
            tunnel_endpoint,
            upnp: UpnpView::Disabled,
            a2s_answered: false,
            probes: 0,
            mapper: None,
            tasks,
        });
        self.transition(SessionState::Signaling)?;
        info!(target: "gs_engine", %host_label, "join session started");
        Ok(())
    }
}

impl<F: TransportFactory> Actor<F> {
    async fn stop_session(&mut self) {
        let Some(mut session) = self.session.take() else {
            if !matches!(
                self.snapshot.session,
                SessionState::Idle | SessionState::Closed
            ) {
                let _ = self.transition(SessionState::Closed);
            }
            self.clear_views();
            return;
        };

        // Abort event producers first so shutdown cannot feed the actor.
        for task in session.tasks.drain(..) {
            task.abort();
        }
        // A live room code must stop working the moment the host stops, not
        // when its TTL lapses. Best effort, off the actor.
        if let Some(signaling) = self.config.signaling.clone()
            && let Some(code) = session.room_code.clone()
            && let Some(token) = session.room_host_token.clone()
        {
            tokio::spawn(async move {
                if let Err(error) = signaling.delete_room(code, token).await {
                    debug!(target: "gs_engine", %error, "could not close the room code");
                }
            });
        }
        if let Some(mapper) = session.mapper.take() {
            tokio::spawn(async move {
                match mapper.release().await {
                    Ok(()) => info!(target: "gs_engine", "UPnP mapping released"),
                    Err(error) => {
                        warn!(target: "gs_engine", %error, "could not release the UPnP mapping")
                    }
                }
            });
        }
        session.proxy.shutdown().await;
        session.tunnel.shutdown().await;
        let _ = self.transition(SessionState::Closed);
        self.clear_views();
        debug!(target: "gs_engine", "session stopped");
    }

    fn clear_views(&mut self) {
        self.snapshot.host = None;
        self.snapshot.join = None;
        self.snapshot.path = PathKind::None;
        self.snapshot.warning = None;
    }

    async fn handle_message(&mut self, message: Message) {
        match message {
            Message::Transport { generation, event } => {
                if generation != self.generation {
                    return;
                }
                self.handle_transport_event(event);
                self.publish(false);
            }
            Message::TransportClosed { generation } => {
                if generation != self.generation || self.session.is_none() {
                    return;
                }
                self.snapshot.error = Some("the tunnel closed".to_owned());
                self.stop_session().await;
                self.publish(true);
            }
            Message::Network {
                generation,
                lan,
                external,
                mapper,
                upnp,
            } => {
                if generation != self.generation {
                    // The session that asked for this mapping is gone; do not
                    // leave a router mapping behind.
                    release_mapper(mapper);
                    return;
                }
                self.apply_network(lan, external, mapper, upnp);
                self.publish(true);
            }
            Message::Probe {
                generation,
                answered,
            } => {
                if generation != self.generation {
                    return;
                }
                if let Some(session) = self.session.as_mut() {
                    session.probes = session.probes.saturating_add(1);
                    session.a2s_answered = answered;
                }
                self.publish(false);
            }
            Message::Room {
                generation,
                code,
                host_token,
                state,
            } => {
                if generation != self.generation {
                    return;
                }
                if let Some(session) = self.session.as_mut() {
                    match &state {
                        RoomStateView::Live => {
                            session.room_code = Some(code);
                            session.room_host_token = Some(host_token);
                        }
                        RoomStateView::Failed { reason } => {
                            warn!(target: "gs_engine", %reason, "room code unavailable");
                        }
                        RoomStateView::Off | RoomStateView::Registering => {}
                    }
                    session.room_state = state;
                }
                self.publish(true);
            }
            Message::JoinDecision {
                generation,
                approved,
                error,
            } => {
                if generation != self.generation {
                    return;
                }
                if approved && let Some(session) = self.session.as_mut() {
                    session.joins_approved = session.joins_approved.saturating_add(1);
                }
                if let Some(error) = error {
                    warn!(target: "gs_engine", %error, "could not approve a join request");
                    self.snapshot.warning = Some(format!("A friend's join failed: {error}"));
                }
                self.publish(false);
            }
        }
    }

    fn handle_transport_event(&mut self, event: TransportEvent) {
        let current = self.snapshot.session;
        let next = match (self.session.as_mut(), event) {
            (None, _) => None,
            (Some(session), TransportEvent::PeerUp { peer }) => {
                let was_empty = session.peers.is_empty();
                session.peers.insert(peer);
                debug!(target: "gs_engine", %peer, "peer up");
                (was_empty && matches!(current, SessionState::Signaling | SessionState::Degraded))
                    .then_some(SessionState::Active)
            }
            (Some(session), TransportEvent::PeerDown { peer, reason }) => {
                session.peers.remove(&peer);
                debug!(target: "gs_engine", %peer, ?reason, "peer down");
                (session.peers.is_empty() && current == SessionState::Active)
                    .then_some(SessionState::Degraded)
            }
            // Game traffic is forwarded by the proxy; the engine only counts it.
            (Some(_), TransportEvent::Datagram { .. }) => None,
        };

        if let Some(next) = next
            && let Err(error) = self.transition(next)
        {
            warn!(target: "gs_engine", %error, "state transition rejected");
        }
    }

    fn apply_network(
        &mut self,
        lan: Option<SocketAddr>,
        external: Option<SocketAddr>,
        mapper: Option<PortMapper>,
        upnp: UpnpView,
    ) {
        let Some(session) = self.session.as_mut() else {
            // The session was stopped while discovery was in flight; do not
            // leave a router mapping behind.
            release_mapper(mapper);
            return;
        };

        session.lan_endpoint = lan;
        session.upnp = upnp;
        session.mapper = mapper;

        let advertised = external.or(lan);
        if let Some(endpoint) = advertised {
            session.public_endpoint = Some(endpoint);
            match RoomCode::new(endpoint) {
                Ok(code) => session.room_code = Some(code.as_str().to_owned()),
                Err(error) => {
                    warn!(target: "gs_engine", %endpoint, %error, "could not build a room code")
                }
            }
        }
    }
}

impl<F: TransportFactory> Actor<F> {
    fn refresh_views(&mut self) {
        self.snapshot.insecure_dev_transport = self.config.allow_insecure_dev_transport;
        let Some(session) = self.session.as_ref() else {
            self.snapshot.host = None;
            self.snapshot.join = None;
            self.snapshot.path = PathKind::None;
            return;
        };

        let stats = StatsView::from_proxy(&session.proxy.snapshot());
        let peers: Vec<PeerView> = session
            .peers
            .iter()
            .map(|peer| PeerView {
                peer: peer.to_string(),
                rtt_ms: rtt_ms(session.tunnel.rtt(*peer)),
            })
            .collect();
        let game = game_detection(session);

        match &session.mode {
            Mode::Host => {
                self.snapshot.host = Some(HostView {
                    ticket: Transport::ticket(&session.tunnel),
                    room_code: session.room_code.clone(),
                    room_state: session.room_state.clone(),
                    joins_approved: session.joins_approved,
                    public_endpoint: session.public_endpoint.map(|addr| addr.to_string()),
                    lan_endpoint: session.lan_endpoint.map(|addr| addr.to_string()),
                    tunnel_endpoint: session.tunnel_endpoint.map(|addr| addr.to_string()),
                    upnp: session.upnp.clone(),
                    game,
                    peers,
                    stats,
                });
                self.snapshot.join = None;
                self.snapshot.warning = host_warning(session);
            }
            Mode::Join { host, listen_addr } => {
                let local = session.proxy.local_addr().unwrap_or(*listen_addr);
                self.snapshot.join = Some(JoinView {
                    host_endpoint: host.to_string(),
                    local_addr: Some(local.to_string()),
                    connect_command: Some(format!("connect {local}")),
                    tunnel_rtt_ms: peers.first().and_then(|peer| peer.rtt_ms),
                    peers,
                    stats,
                });
                self.snapshot.host = None;
                self.snapshot.warning = None;
            }
        }
        let path = session
            .peers
            .iter()
            .next()
            .and_then(|peer| session.tunnel.path(*peer));
        self.snapshot.path = match path.map(|path| path.kind) {
            Some(gs_core::TransportPathKind::Relay) => PathKind::Relay,
            Some(gs_core::TransportPathKind::Direct) => PathKind::Direct,
            Some(gs_core::TransportPathKind::PlainUdp) => PathKind::PlainUdp,
            None if Transport::ticket(&session.tunnel).is_some() => PathKind::Relay,
            None => PathKind::PlainUdp,
        };
        // Relay-first sessions surface the transition instead of jumping
        // straight to Active; the connection itself is never rebuilt.
        match self.snapshot.path {
            PathKind::Relay if Transport::ticket(&session.tunnel).is_some() => {
                let _ = self.transition(SessionState::ConnectedViaRelay);
            }
            PathKind::Direct => {
                let _ = self.transition(SessionState::Active);
            }
            _ => {}
        }
    }
}

fn rtt_ms(rtt: Option<Duration>) -> Option<u32> {
    rtt.map(|value| u32::try_from(value.as_millis()).unwrap_or(u32::MAX))
}

fn game_detection<T: Tunnel>(session: &Session<T>) -> GameDetection {
    if session.a2s_answered {
        GameDetection::Detected
    } else if session.proxy.snapshot().game_to_tunnel.packets > 0 {
        // The A2S probe is unverified for Cry of Fear (ASSUMPTIONS item 4), so
        // real game traffic is also evidence that the server is running.
        GameDetection::TrafficOnly
    } else if session.probes > 0 {
        GameDetection::NotDetected
    } else {
        GameDetection::Unknown
    }
}

fn host_warning<T: Tunnel>(session: &Session<T>) -> Option<String> {
    match &session.upnp {
        UpnpView::Disabled => {
            Some("Port mapping is off, so only players on your network can join.".to_owned())
        }
        UpnpView::NeedsRelay { reason } => Some(format!(
            "Players outside your network cannot connect: {reason}"
        )),
        UpnpView::Unavailable { reason } => Some(format!(
            "No port mapping ({reason}); only players on your network can join."
        )),
        UpnpView::Discovering | UpnpView::Mapped { .. } => None,
    }
}

/// Registers the host's ticket under a short room code and keeps it joinable.
///
/// Runs off the actor so a slow or unreachable signal server can never stall
/// commands or snapshots. Three things happen here:
///
/// 1. the room is created once, and its code is reported to the actor;
/// 2. the code is renewed before the server's TTL elapses, so it never lapses
///    while the host is up;
/// 3. pending joins are long-polled and **auto-approved**.
///
/// Auto-approval is the chosen UX (one click to host, no per-join prompt). The
/// server still only releases the ticket for a join it recorded, and the room
/// code itself is short-lived and rate limited, so this does not turn the
/// tunnel into an open door: the joiner has to hold a live code.
///
/// The task ends when the session's tasks are aborted (on Stop or shutdown),
/// and best-effort deletes the room so the code stops working immediately.
fn spawn_room_registration(
    generation: u64,
    signaling: Arc<dyn RoomSignaling>,
    ticket: String,
    game_port: u16,
    messages: mpsc::Sender<Message>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let request = gs_signal_server::CreateRoomRequest {
            host_endpoint_id: String::new(),
            ticket,
            game_port,
            ttl_secs: None,
        };
        let room = match signaling.create_room(request).await {
            Ok(room) => room,
            Err(error) => {
                let _ = messages
                    .send(Message::Room {
                        generation,
                        code: String::new(),
                        host_token: String::new(),
                        state: RoomStateView::Failed {
                            reason: error.to_string(),
                        },
                    })
                    .await;
                return;
            }
        };
        if messages
            .send(Message::Room {
                generation,
                code: room.code.clone(),
                host_token: room.host_token.clone(),
                state: RoomStateView::Live,
            })
            .await
            .is_err()
        {
            return;
        }
        info!(target: "gs_engine", code = %room.code, "room code published");

        let mut renew = interval(ROOM_RENEW_INTERVAL);
        // The first tick is immediate; the room was just created.
        renew.tick().await;
        loop {
            tokio::select! {
                _ = renew.tick() => {
                    if let Err(error) = signaling
                        .renew_room(room.code.clone(), room.host_token.clone())
                        .await
                    {
                        warn!(target: "gs_engine", %error, "could not renew the room code");
                    }
                }
                pending = signaling.pending_joins(
                    room.code.clone(),
                    room.host_token.clone(),
                    JOIN_POLL_WAIT_SECS,
                ) => {
                    match pending {
                        Ok(pending) => {
                            for join in pending.joins {
                                match signaling
                                    .approve(join.join_id, room.host_token.clone())
                                    .await
                                {
                                    Ok(()) => {
                                        let _ = messages.send(Message::JoinDecision {
                                            generation,
                                            approved: true,
                                            error: None,
                                        }).await;
                                    }
                                    Err(error) => {
                                        let _ = messages.send(Message::JoinDecision {
                                            generation,
                                            approved: false,
                                            error: Some(error.to_string()),
                                        }).await;
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            // A server restart drops the room; back off briefly
                            // rather than spinning against a broken endpoint.
                            warn!(target: "gs_engine", %error, "join polling failed");
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                    }
                }
            }
        }
    })
}

fn spawn_event_forwarder(
    generation: u64,
    mut events: mpsc::Receiver<TransportEvent>,
    messages: mpsc::Sender<Message>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if messages
                .send(Message::Transport { generation, event })
                .await
                .is_err()
            {
                break;
            }
        }
        // All senders are gone: the transport stream ended.
        let _ = messages.send(Message::TransportClosed { generation }).await;
    })
}

fn spawn_probe(
    generation: u64,
    game_addr: SocketAddr,
    period: Duration,
    timeout: Duration,
    messages: mpsc::Sender<Message>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = interval(period.max(Duration::from_millis(1)));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let answered = match gs_core::a2s::query_info(game_addr, timeout).await {
                Ok(Some(reply)) => gs_core::a2s::is_a2s_info_reply(&reply),
                _ => false,
            };
            if messages
                .send(Message::Probe {
                    generation,
                    answered,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    })
}

/// Releases a mapping that no session owns any more, off the actor.
fn release_mapper(mapper: Option<PortMapper>) {
    if let Some(mapper) = mapper {
        tokio::spawn(async move {
            if let Err(error) = mapper.release().await {
                warn!(
                    target: "gs_engine",
                    %error,
                    "could not release an orphaned UPnP mapping"
                );
            }
        });
    }
}

/// Resolves the LAN address and, when requested, asks the gateway for a UDP
/// mapping. Runs entirely off the actor; the actor only applies the result.
async fn prepare_network(
    generation: u64,
    messages: mpsc::Sender<Message>,
    settings: HostSettings,
    port: u16,
    gateway: Option<Arc<dyn GatewayDiscovery>>,
    route_target: SocketAddr,
) {
    let lan = match settings.advertise_addr {
        Some(addr) => Some(addr),
        None => match detect_local_ipv4(route_target).await {
            Ok(ip) => Some(SocketAddr::new(IpAddr::V4(ip), port)),
            Err(error) => {
                debug!(target: "gs_engine", %error, "could not detect the LAN address");
                None
            }
        },
    };

    let mut upnp = if settings.upnp {
        UpnpView::Discovering
    } else {
        UpnpView::Disabled
    };
    let mut external = None;
    let mut mapper = None;

    if settings.upnp {
        match (lan, gateway) {
            (Some(local), Some(discovery)) => {
                match PortMapConfig::new(local, settings.upnp_lease) {
                    Ok(config) => {
                        let started = PortMapper::start(discovery, config).await;
                        match started.status() {
                            PortMapStatus::Mapped(addr) => {
                                external = Some(*addr);
                                upnp = UpnpView::Mapped {
                                    external: addr.to_string(),
                                    permanent: false,
                                };
                            }
                            PortMapStatus::MappedUnverified(addr) => {
                                external = Some(*addr);
                                upnp = UpnpView::Mapped {
                                    external: addr.to_string(),
                                    permanent: true,
                                };
                            }
                            PortMapStatus::NeedsRelay(reason) => {
                                upnp = UpnpView::NeedsRelay {
                                    reason: reason.clone(),
                                };
                            }
                            PortMapStatus::NotAvailable(reason) => {
                                upnp = UpnpView::Unavailable {
                                    reason: reason.clone(),
                                };
                            }
                        }
                        mapper = Some(started);
                    }
                    Err(error) => {
                        upnp = UpnpView::Unavailable {
                            reason: error.to_string(),
                        };
                    }
                }
            }
            (None, _) => {
                upnp = UpnpView::Unavailable {
                    reason: "could not determine this host's LAN address".to_owned(),
                };
            }
            (_, None) => {
                upnp = UpnpView::Unavailable {
                    reason: "UPnP is not available in this build".to_owned(),
                };
            }
        }
    }

    let message = Message::Network {
        generation,
        lan,
        external,
        mapper,
        upnp,
    };
    if let Err(mpsc::error::SendError(Message::Network { mapper, .. })) =
        messages.send(message).await
    {
        release_mapper(mapper);
    }
}
