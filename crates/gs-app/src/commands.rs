//! Tauri commands. Every handler only enqueues work; none waits on a socket.

use std::net::{Ipv4Addr, SocketAddr};

use gs_engine::{EngineCommand, EngineSnapshot, HostSettings, JoinSettings};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_specta::collect_commands;

use crate::state::{AppState, TransportMode};

/// Registers every command exposed over IPC.
///
/// `collect_commands!` looks for macros that `#[tauri::command]` generates next
/// to each function, so this has to live in the module that defines them.
#[must_use]
pub fn builder() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::<tauri::Wry>::new()
        // Packet counters are `u64`; specta refuses to export 64-bit integers to
        // JavaScript by default. The values are datagram counts, so they stay far
        // below 2^53 for any session this launcher can produce.
        .dangerously_cast_bigints_to_number()
        .commands(collect_commands![
            create_room,
            join_room,
            join_ticket,
            stop_session,
            get_snapshot,
            get_config,
            set_insecure_dev_transport,
            set_transport_mode,
            get_telemetry,
            set_telemetry,
            check_for_update,
            install_update,
        ])
}

/// Telemetry state shown in the settings row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryView {
    /// The user's stored choice.
    pub enabled: bool,
    /// True when reports would actually be sent (the choice is on *and* this
    /// build has a collector configured).
    pub active: bool,
    /// True when this build can report at all.
    pub collector_configured: bool,
}

/// Settings the UI needs before a session exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppConfigView {
    /// Tunnel used for the next session.
    pub transport: TransportMode,
    /// Whether the unauthenticated development transport is allowed.
    pub insecure_dev_transport: bool,
    /// Whether room codes are available, i.e. a signal server is configured.
    pub signal_configured: bool,
    /// Where that configuration came from, for the UI text.
    pub signal_source: String,
    /// The relay the iroh tunnel uses, if one was baked in at build time.
    pub relay_configured: bool,
}

/// Host panel input.
#[derive(Clone, Debug, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct HostRequest {
    /// GoldSrc server port on this machine.
    pub game_port: u16,
    /// Tunnel port to bind (UDP).
    pub tunnel_port: u16,
    /// Ask the router for a mapping.
    pub upnp: bool,
}

/// Join panel input.
#[derive(Clone, Debug, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct JoinRequest {
    /// Room code shared by the host.
    pub room_code: String,
    /// Loopback port for the client proxy; 0 picks a free one.
    pub listen_port: u16,
}

/// Join-by-ticket input (iroh only).
#[derive(Clone, Debug, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TicketRequest {
    /// The host's long `endpoint...` ticket.
    pub ticket: String,
    /// Loopback port for the client proxy; 0 picks a free one.
    pub listen_port: u16,
}

/// Starts hosting.
///
/// # Errors
///
/// Returns a message when the request cannot be queued.
#[tauri::command]
#[specta::specta]
pub async fn create_room(
    app: AppHandle,
    state: State<'_, AppState>,
    request: HostRequest,
) -> Result<(), String> {
    let signal = crate::state::SignalSettings::resolve(config_dir(&app).as_deref());
    if signal.url.is_some() {
        tracing::info!(
            target: "gs_app",
            source = signal.source.label(),
            "room codes enabled by a signal server"
        );
    }
    let engine = state.ensure_engine(&app, signal)?;
    let settings = HostSettings {
        game_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, request.game_port)),
        tunnel_bind: SocketAddr::from((Ipv4Addr::UNSPECIFIED, request.tunnel_port)),
        upnp: request.upnp,
        ..HostSettings::default()
    };
    engine
        .try_send(EngineCommand::CreateRoom(settings))
        .map_err(|error| error.to_string())
}

/// Joins a host.
///
/// # Errors
///
/// Returns a message when the request cannot be queued.
#[tauri::command]
#[specta::specta]
pub async fn join_room(
    app: AppHandle,
    state: State<'_, AppState>,
    request: JoinRequest,
) -> Result<(), String> {
    let signal = crate::state::SignalSettings::resolve(config_dir(&app).as_deref());
    // Room codes need a server on both sides. Failing here gives a message the
    // player can act on instead of a confusing tunnel error later.
    if signal.url.is_none() && state.transport_mode() == TransportMode::Iroh {
        return Err(
            "room codes need a signal server, and none is configured; paste the host's ticket instead"
                .to_owned(),
        );
    }
    let engine = state.ensure_engine(&app, signal)?;
    let settings = JoinSettings::from_room_code(request.room_code)
        .with_listen_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, request.listen_port)));
    engine
        .try_send(EngineCommand::JoinRoom(settings))
        .map_err(|error| error.to_string())
}

/// Joins a host by its long iroh ticket.
///
/// # Errors
///
/// Returns a message when the request cannot be queued or the tunnel in use is
/// not iroh.
#[tauri::command]
#[specta::specta]
pub async fn join_ticket(
    app: AppHandle,
    state: State<'_, AppState>,
    request: TicketRequest,
) -> Result<(), String> {
    let ticket = request.ticket.trim().to_owned();
    if ticket.is_empty() {
        return Err("paste the ticket the host sent you".to_owned());
    }
    if state.transport_mode() != TransportMode::Iroh {
        return Err("tickets need the iroh tunnel; the plain UDP tunnel has none".to_owned());
    }
    let engine = state.ensure_engine(
        &app,
        crate::state::SignalSettings::resolve(config_dir(&app).as_deref()),
    )?;
    let settings = JoinSettings::from_ticket(ticket)
        .with_listen_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, request.listen_port)));
    engine
        .try_send(EngineCommand::JoinRoom(settings))
        .map_err(|error| error.to_string())
}

/// Stops the current session.
///
/// # Errors
///
/// Returns a message when the command cannot be queued.
#[tauri::command]
#[specta::specta]
pub async fn stop_session(state: State<'_, AppState>) -> Result<(), String> {
    match state.engine() {
        Some(engine) => engine
            .try_send(EngineCommand::Stop)
            .map_err(|error| error.to_string()),
        None => Ok(()),
    }
}

/// Returns the latest snapshot for a freshly mounted panel.
#[tauri::command]
#[specta::specta]
pub fn get_snapshot(state: State<'_, AppState>) -> EngineSnapshot {
    // Proof of life: this runs once per page mount, so the log tells us that the
    // bundled UI loaded and IPC works. It never runs per packet or per tick.
    tracing::info!(target: "gs_app", "the webview requested the initial snapshot");
    state.snapshot()
}

/// Returns the settings the panels need before a session exists.
#[tauri::command]
#[specta::specta]
pub fn get_config(app: AppHandle, state: State<'_, AppState>) -> AppConfigView {
    // Resolve rather than read the engine: the panel needs to know whether room
    // codes are available before any session starts.
    let signal = crate::state::SignalSettings::resolve(config_dir(&app).as_deref());
    AppConfigView {
        transport: state.transport_mode(),
        insecure_dev_transport: state.allow_insecure_dev_transport(),
        signal_configured: signal.url.is_some(),
        signal_source: signal.source.label().to_owned(),
        relay_configured: !crate::state::DEFAULT_RELAY_URL.is_empty(),
    }
}

/// The app config directory, where `signal.conf` lives.
fn config_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    use tauri::Manager;
    app.path().app_config_dir().ok()
}

/// Picks the tunnel for the next session.
///
/// # Errors
///
/// Returns a message when a session is active or the plain UDP tunnel was
/// selected without the insecure acknowledgement.
#[tauri::command]
#[specta::specta]
pub fn set_transport_mode(state: State<'_, AppState>, mode: TransportMode) -> Result<(), String> {
    state.set_transport_mode(mode)
}

/// Enables the unauthenticated development transport.
///
/// # Errors
///
/// Returns a message when a session is active or state is unavailable.
#[tauri::command]
#[specta::specta]
pub fn set_insecure_dev_transport(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    state.set_allow_insecure_dev_transport(enabled)
}

/// Reads the stored telemetry preference.
#[tauri::command]
#[specta::specta]
pub fn get_telemetry(app: AppHandle) -> TelemetryView {
    TelemetryView {
        enabled: crate::telemetry::is_enabled_choice(&app),
        active: crate::telemetry::is_enabled(),
        collector_configured: crate::telemetry::ENDPOINT.is_some(),
    }
}

/// Stores the telemetry preference and applies it immediately.
///
/// # Errors
///
/// Returns a message when the preference cannot be written; the caller must
/// show it, because a silently unsaved opt-out would be unacceptable.
#[tauri::command]
#[specta::specta]
pub fn set_telemetry(app: AppHandle, enabled: bool) -> Result<TelemetryView, String> {
    crate::telemetry::save_choice(&app, enabled)?;
    crate::telemetry::configure(gs_telemetry::Settings { enabled });
    Ok(get_telemetry(app))
}

/// Checks the update endpoint. Never installs anything.
///
/// # Errors
///
/// Returns a message when the check cannot be performed.
#[tauri::command]
#[specta::specta]
pub async fn check_for_update(app: AppHandle) -> Result<crate::updater::UpdateView, String> {
    crate::updater::check(&app).await
}

/// Installs the update found by `check_for_update` and restarts the app.
///
/// # Errors
///
/// Returns a message when there is nothing to install, the package manager owns
/// this install, or verification fails.
#[tauri::command]
#[specta::specta]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    crate::updater::install(&app).await
}
