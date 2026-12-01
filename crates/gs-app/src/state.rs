//! Application state: a lazily created engine plus the transport opt-in.
//!
//! The engine is only created when the first session command arrives. That lets
//! the user flip the insecure-transport switch before anything starts, and it
//! keeps a fresh app from binding sockets until it needs them.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};

use gs_engine::{
    Engine, EngineConfig, EngineHandle, EngineSnapshot, SessionState, SignalClientSignaling,
};
use gs_portmap::IgdDiscovery;
use gs_transport_iroh::IrohTransportConfig;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;

/// Event name the webview listens on for snapshots.
pub const SNAPSHOT_EVENT: &str = "engine://snapshot";

/// Build-time default signal server, baked in with `GS_SIGNAL_URL=...` at
/// compile time. Empty when the build does not provide one.
pub const DEFAULT_SIGNAL_URL: &str = match option_env!("GS_SIGNAL_URL") {
    Some(url) => url,
    None => "",
};

/// Build-time default iroh relay, baked in with `GS_RELAY_URL=...`.
pub const DEFAULT_RELAY_URL: &str = match option_env!("GS_RELAY_URL") {
    Some(url) => url,
    None => "",
};

/// File in the app config directory that overrides the signal server.
///
/// One line, either the base URL (`https://signal.example.org`) or
/// `url <token>` to also present a server token. It exists so a self-hoster can
/// point an already installed app at their own server without a rebuild.
pub const SIGNAL_CONFIG_FILE: &str = "signal.conf";

/// Where room-code signaling is configured from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignalSettings {
    /// Base URL, or `None` when no signal server is available.
    pub url: Option<String>,
    /// Shared server token, when the server requires one.
    pub token: Option<String>,
    /// Where the URL came from, for the UI and the logs.
    pub source: SignalSource,
}

/// Provenance of the configured signal server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignalSource {
    /// Nothing configured; room codes are unavailable.
    #[default]
    None,
    /// The `signal.conf` file in the app config directory.
    File,
    /// The `GS_SIGNAL_URL` environment variable.
    Environment,
    /// Baked in at build time with `GS_SIGNAL_URL=...`.
    Build,
}

impl SignalSettings {
    /// Resolves the configuration: file, then environment, then build default.
    ///
    /// The file wins so an installed app can be re-pointed without a rebuild,
    /// and so a typo in the environment cannot silently override it.
    #[must_use]
    pub fn resolve(config_dir: Option<&Path>) -> Self {
        if let Some(dir) = config_dir
            && let Some(settings) = Self::read_file(&dir.join(SIGNAL_CONFIG_FILE))
        {
            return settings;
        }
        if let Ok(raw) = std::env::var("GS_SIGNAL_URL") {
            let (url, token) = split_url_and_token(&raw);
            if let Some(url) = url {
                return Self {
                    url: Some(url),
                    token,
                    source: SignalSource::Environment,
                };
            }
        }
        let (url, token) = split_url_and_token(DEFAULT_SIGNAL_URL);
        match url {
            Some(url) => Self {
                url: Some(url),
                token,
                source: SignalSource::Build,
            },
            None => Self::default(),
        }
    }

    /// Reads a `signal.conf`, ignoring a missing or malformed file.
    fn read_file(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let mut url = None;
        let mut token = None;
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("url ") {
                url = Some(rest.trim().to_owned());
            } else if let Some(rest) = line.strip_prefix("token ") {
                token = Some(rest.trim().to_owned());
            } else if url.is_none() {
                url = Some(line.to_owned());
            }
        }
        url.filter(|value| !value.is_empty()).map(|url| Self {
            url: Some(url),
            token,
            source: SignalSource::File,
        })
    }

    /// Builds the engine's signaling adapter, if a server is configured.
    ///
    /// # Errors
    ///
    /// Returns a message when the URL is not an absolute http(s) URL.
    pub fn adapter(&self) -> Result<Option<Arc<dyn gs_engine::RoomSignaling>>, String> {
        let Some(url) = self.url.as_ref() else {
            return Ok(None);
        };
        let client = gs_signal_server::SignalClient::new(url).map_err(|error| {
            format!(
                "the signal server URL in {} is not usable: {error}",
                self.source.label()
            )
        })?;
        let client = match self.token.as_deref() {
            Some(token) => client.with_token(token),
            None => client,
        };
        Ok(Some(Arc::new(SignalClientSignaling::new(client))))
    }
}

impl SignalSource {
    /// Human-readable origin.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "no configuration",
            Self::File => "signal.conf",
            Self::Environment => "GS_SIGNAL_URL",
            Self::Build => "the build default",
        }
    }
}

/// Splits `url [token]` into its two parts.
fn split_url_and_token(raw: &str) -> (Option<String>, Option<String>) {
    let raw = raw.trim();
    if raw.is_empty() {
        return (None, None);
    }
    let mut parts = raw.split_whitespace();
    let url = parts.next().map(str::to_owned);
    let token = parts.next().map(str::to_owned);
    (url, token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A unique empty directory so tests never read a real `signal.conf`.
    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-app-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_plain_url_line_is_the_server() {
        let dir = scratch_dir("plain");
        std::fs::write(dir.join(SIGNAL_CONFIG_FILE), "https://signal.example.org\n").unwrap();
        let settings = SignalSettings::resolve(Some(&dir));
        assert_eq!(settings.url.as_deref(), Some("https://signal.example.org"));
        assert_eq!(settings.token, None);
        assert_eq!(settings.source, SignalSource::File);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn url_and_token_lines_are_both_read_and_comments_ignored() {
        let dir = scratch_dir("token");
        std::fs::write(
            dir.join(SIGNAL_CONFIG_FILE),
            "# self-hosted\nurl https://signal.example.org/\ntoken s3cret\n",
        )
        .unwrap();
        let settings = SignalSettings::resolve(Some(&dir));
        assert_eq!(settings.url.as_deref(), Some("https://signal.example.org/"));
        assert_eq!(settings.token.as_deref(), Some("s3cret"));
        assert_eq!(settings.source, SignalSource::File);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_empty_file_falls_through_instead_of_disabling_codes() {
        let dir = scratch_dir("empty");
        std::fs::write(dir.join(SIGNAL_CONFIG_FILE), "# nothing here\n\n").unwrap();
        let settings = SignalSettings::resolve(Some(&dir));
        // Nothing baked in and no environment variable in this test process.
        assert_eq!(settings.url, None);
        assert_eq!(settings.source, SignalSource::None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn adapter_rejects_a_relative_url() {
        let settings = SignalSettings {
            url: Some("signal.example.org".to_owned()),
            token: None,
            source: SignalSource::File,
        };
        let error = match settings.adapter() {
            Ok(_) => panic!("a relative URL must be rejected"),
            Err(error) => error,
        };
        assert!(error.contains("signal.conf"), "{error}");
    }

    #[test]
    fn no_url_means_no_adapter() {
        assert!(SignalSettings::default().adapter().unwrap().is_none());
    }

    #[test]
    fn split_handles_empty_and_extra_parts() {
        assert_eq!(split_url_and_token(""), (None, None));
        assert_eq!(
            split_url_and_token("  https://a.example  tok  "),
            (Some("https://a.example".to_owned()), Some("tok".to_owned()))
        );
    }
}

/// Which tunnel the next session uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum TransportMode {
    /// Authenticated, encrypted iroh with relay-first NAT traversal. Default.
    #[default]
    Iroh,
    /// The Phase 1 plain UDP transport. Unauthenticated; needs the opt-in.
    DevUdp,
}

#[derive(Default)]
struct Inner {
    allow_insecure_dev_transport: bool,
    transport: TransportMode,
    engine: Option<Arc<EngineHandle>>,
    signal: Option<SignalSettings>,
}

/// Tauri-managed state.
#[derive(Default)]
pub struct AppState {
    inner: Mutex<Inner>,
}

impl AppState {
    /// Creates empty state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the unauthenticated development transport is enabled.
    #[must_use]
    pub fn allow_insecure_dev_transport(&self) -> bool {
        self.inner
            .lock()
            .map(|inner| inner.allow_insecure_dev_transport)
            .unwrap_or(false)
    }

    /// The tunnel the next session will use.
    #[must_use]
    pub fn transport_mode(&self) -> TransportMode {
        self.inner
            .lock()
            .map(|inner| inner.transport)
            .unwrap_or_default()
    }

    /// A handle to the engine, if one has been created.
    #[must_use]
    pub fn engine(&self) -> Option<Arc<EngineHandle>> {
        self.inner
            .lock()
            .ok()
            .and_then(|inner| inner.engine.as_ref().map(Arc::clone))
    }

    /// The latest snapshot, or the idle one when no engine exists yet.
    #[must_use]
    pub fn snapshot(&self) -> EngineSnapshot {
        match self.engine() {
            Some(engine) => engine.snapshot(),
            None => EngineSnapshot::idle(self.allow_insecure_dev_transport()),
        }
    }

    /// Enables or disables the insecure development transport.
    ///
    /// The engine owns the transport choice, so an idle engine is dropped and
    /// recreated on the next command. A running session blocks the change.
    ///
    /// # Errors
    ///
    /// Returns a message when a session is active or the state lock is poisoned.
    pub fn set_allow_insecure_dev_transport(&self, enabled: bool) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "application state is unavailable".to_owned())?;
        if let Some(engine) = inner.engine.as_ref()
            && !is_idle(engine)
        {
            return Err("stop the current session before changing this setting".to_owned());
        }
        // Dropping the last handle closes the command channel and stops the
        // actor, which releases sockets and mappings.
        let idle_engine = inner.engine.take();
        inner.allow_insecure_dev_transport = enabled;
        if enabled {
            inner.transport = TransportMode::DevUdp;
        } else if inner.transport == TransportMode::DevUdp {
            inner.transport = TransportMode::Iroh;
        }
        drop(idle_engine);
        Ok(())
    }

    /// Picks the tunnel for the next session.
    ///
    /// Switching to the plain UDP transport requires the insecure
    /// acknowledgement to be enabled first; switching away from it is always
    /// allowed. Idle only, and the idle engine is dropped so the next session
    /// is built with the new factory.
    ///
    /// # Errors
    ///
    /// Returns a message when a session is active, the opt-in is missing, or the
    /// state lock is poisoned.
    pub fn set_transport_mode(&self, mode: TransportMode) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "application state is unavailable".to_owned())?;
        if let Some(engine) = inner.engine.as_ref()
            && !is_idle(engine)
        {
            return Err("stop the current session before changing the tunnel".to_owned());
        }
        if mode == TransportMode::DevUdp && !inner.allow_insecure_dev_transport {
            return Err("enable the unauthenticated dev tunnel before selecting it".to_owned());
        }
        let idle_engine = inner.engine.take();
        inner.transport = mode;
        drop(idle_engine);
        Ok(())
    }

    /// Returns the engine, creating and subscribing to it on first use.
    ///
    /// `signal` is the resolved signal-server settings, which are remembered so
    /// the UI can report where room codes come from.
    ///
    /// # Errors
    ///
    /// Returns a message when the state lock is poisoned or the engine cannot
    /// be constructed.
    pub fn ensure_engine(
        &self,
        app: &AppHandle,
        signal: SignalSettings,
    ) -> Result<Arc<EngineHandle>, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "application state is unavailable".to_owned())?;
        if let Some(engine) = &inner.engine {
            return Ok(Arc::clone(engine));
        }

        let mut config = EngineConfig::default()
            .with_insecure_dev_transport(inner.allow_insecure_dev_transport)
            .with_gateway(Arc::new(IgdDiscovery::new()));
        if let Some(adapter) = signal.adapter()? {
            config = config.with_signaling(adapter);
        }
        let engine = match inner.transport {
            // iroh authenticates and encrypts, so it needs no opt-in. Without
            // an explicit relay the endpoint uses iroh's own relay map.
            TransportMode::Iroh => {
                let mut template =
                    IrohTransportConfig::host(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)));
                if !DEFAULT_RELAY_URL.is_empty() {
                    let urls = DEFAULT_RELAY_URL
                        .split(',')
                        .map(str::trim)
                        .filter(|url| !url.is_empty())
                        .map(IrohTransportConfig::parse_relay_url)
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|error| error.to_string())?;
                    template = template.with_relays(urls);
                }
                Engine::start_iroh(config, template)
            }
            TransportMode::DevUdp => Engine::start(config),
        };
        let engine = Arc::new(engine.map_err(|error| error.to_string())?);
        spawn_snapshot_forwarder(app, engine.subscribe());
        inner.engine = Some(Arc::clone(&engine));
        inner.signal = Some(signal);
        Ok(engine)
    }
}

/// True when no session is running, so the engine can be replaced safely.
fn is_idle(engine: &EngineHandle) -> bool {
    matches!(
        engine.snapshot().session,
        SessionState::Idle | SessionState::Closed
    )
}

/// Forwards engine snapshots to the webview, the tray, and telemetry.
fn spawn_snapshot_forwarder(app: &AppHandle, mut snapshots: watch::Receiver<EngineSnapshot>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let snapshot = snapshots.borrow_and_update().clone();
            let _ = app.emit(SNAPSHOT_EVENT, &snapshot);
            crate::tray::apply_status(&app, &snapshot);
            // Runs once per snapshot. A disabled reporter returns immediately.
            crate::telemetry::observe(&snapshot);
            if snapshots.changed().await.is_err() {
                break;
            }
        }
    });
}
