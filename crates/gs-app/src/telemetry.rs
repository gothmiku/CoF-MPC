//! Opt-in telemetry: the preference, the reports, and where the choice lives.
//!
//! The preference is stored in the app's **config** directory
//! (`app_config_dir`: `%APPDATA%\dev.goldsrc.p2p` on Windows,
//! `~/.config/dev.goldsrc.p2p` on Linux) rather than the data directory, so an
//! uninstall that removes application data also removes the choice - nothing is
//! left behind that could make a reinstall silently opt in.
//!
//! Reporting itself lives in `gs-telemetry`; this module only decides *whether*
//! and turns an engine snapshot into a report at session end.

use std::path::Path;
use std::sync::{Mutex, OnceLock};

use gs_engine::{EngineSnapshot, PathKind as EnginePath, SessionState};
use gs_telemetry::{PathKind, Report, Role, SessionOutcome, Settings, Telemetry, Transport};
use serde::{Deserialize, Serialize};

/// File name of the stored preference, inside the config directory.
pub const PREFERENCE_FILE: &str = "telemetry.json";

/// Compile-time collector endpoint.
///
/// A build without a collector reports nothing even when the user opts in:
/// `Telemetry::new` logs that once and stays disabled.
pub const ENDPOINT: Option<&str> = option_env!("GS_TELEMETRY_ENDPOINT");

/// The stored preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredPreference {
    /// True only when the user opted in.
    pub enabled: bool,
}

impl From<StoredPreference> for Settings {
    fn from(stored: StoredPreference) -> Self {
        Self {
            enabled: stored.enabled,
        }
    }
}

/// Loads the preference. A missing or unreadable file means "off".
#[must_use]
pub fn load(dir: Option<&Path>) -> StoredPreference {
    let Some(dir) = dir else {
        return StoredPreference::default();
    };
    let text = match std::fs::read_to_string(dir.join(PREFERENCE_FILE)) {
        Ok(text) => text,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(target: "gs_app", %error, "could not read the telemetry preference");
            }
            return StoredPreference::default();
        }
    };
    serde_json::from_str::<StoredPreference>(&text).unwrap_or_default()
}

/// Stores the preference, creating the config directory when needed.
///
/// # Errors
///
/// Returns a message when the directory cannot be created or the file cannot be
/// written. The caller must surface it: a silently unsaved "off" would be the
/// worst possible failure mode.
pub fn store(dir: &Path, preference: StoredPreference) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let text = serde_json::to_string_pretty(&preference)
        .map_err(|error| format!("could not encode the preference: {error}"))?;
    std::fs::write(dir.join(PREFERENCE_FILE), text)
        .map_err(|error| format!("could not write the preference: {error}"))
}

/// The process-wide reporter, created once from the stored preference.
static REPORTER: OnceLock<Mutex<Reporter>> = OnceLock::new();

/// Everything needed to describe a finished session.
struct Reporter {
    telemetry: Telemetry,
    session: Option<SessionFacts>,
}

#[derive(Clone, Debug)]
struct SessionFacts {
    role: Role,
    transport: Transport,
    peak_peers: u32,
    started: std::time::Instant,
    reached_active: bool,
}

impl Reporter {
    fn new(settings: Settings) -> Self {
        Self {
            telemetry: Telemetry::new(settings, ENDPOINT),
            session: None,
        }
    }
}

/// Replaces the reporter (called at start-up and when the user flips the switch).
///
/// Disabling takes effect immediately and drops the in-flight session record, so
/// the rest of a session the user opted out of is never reported.
pub fn configure(settings: Settings) {
    let reporter = REPORTER.get_or_init(|| Mutex::new(Reporter::new(settings)));
    let mut guard = match reporter.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !settings.enabled {
        guard.session = None;
    }
    guard.telemetry = Telemetry::new(settings, ENDPOINT);
}

/// Whether reporting is currently enabled.
#[must_use]
pub fn is_enabled() -> bool {
    REPORTER
        .get()
        .and_then(|reporter| {
            reporter
                .lock()
                .ok()
                .map(|guard| guard.telemetry.is_enabled())
        })
        .unwrap_or(false)
}

/// Reads the user's stored choice straight from disk.
#[must_use]
pub fn is_enabled_choice<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    use tauri::Manager as _;
    let dir = app.path().app_config_dir().ok();
    load(dir.as_deref()).enabled
}

/// Persists the user's choice. See [`store`].
///
/// # Errors
///
/// Returns a message when the config directory is unknown or the write fails.
pub fn save_choice<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    enabled: bool,
) -> Result<(), String> {
    use tauri::Manager as _;
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|error| format!("the config directory is unavailable: {error}"))?;
    store(&dir, StoredPreference { enabled })
}

/// Records a session start, peak peer count, and session end.
///
/// Fed from the snapshot stream, so it runs at most 1 Hz plus state changes.
/// Leaving the running set sends exactly one report.
pub fn observe(snapshot: &EngineSnapshot) {
    let Some(reporter) = REPORTER.get() else {
        return;
    };
    let mut guard = match reporter.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let running = !matches!(snapshot.session, SessionState::Idle | SessionState::Closed);
    match (&mut guard.session, running) {
        (None, true) => {
            guard.session = Some(SessionFacts {
                role: if snapshot.host.is_some() {
                    Role::Host
                } else {
                    Role::Join
                },
                transport: if snapshot.insecure_dev_transport {
                    Transport::DevUdp
                } else {
                    Transport::Iroh
                },
                peak_peers: peer_count(snapshot),
                started: std::time::Instant::now(),
                reached_active: snapshot.session == SessionState::Active,
            });
        }
        (Some(facts), true) => {
            facts.peak_peers = facts.peak_peers.max(peer_count(snapshot));
            if snapshot.session == SessionState::Active {
                facts.reached_active = true;
            }
        }
        (Some(facts), false) => {
            let report = finish(facts, snapshot);
            guard.session = None;
            if let Some(report) = report {
                let _ = guard.telemetry.report(&report);
            }
        }
        (None, false) => {}
    }
}

/// Counts peers across both panel shapes.
fn peer_count(snapshot: &EngineSnapshot) -> u32 {
    let host = snapshot.host.as_ref().map_or(0, |view| view.peers.len());
    let join = snapshot.join.as_ref().map_or(0, |view| view.peers.len());
    u32::try_from(host.max(join)).unwrap_or(u32::MAX)
}

/// Turns the recorded facts plus the closing snapshot into one report.
fn finish(facts: &SessionFacts, snapshot: &EngineSnapshot) -> Option<Report> {
    let outcome = if facts.reached_active {
        if snapshot.session == SessionState::Degraded {
            SessionOutcome::Degraded
        } else {
            SessionOutcome::Completed
        }
    } else if snapshot.error.is_some() {
        SessionOutcome::ConnectFailed
    } else {
        SessionOutcome::Abandoned
    };
    let path = match snapshot.path {
        EnginePath::Direct => PathKind::Direct,
        EnginePath::Relay => PathKind::Relay,
        EnginePath::PlainUdp => PathKind::PlainUdp,
        EnginePath::None => PathKind::Unknown,
    };
    Some(Report::new(
        facts.transport,
        facts.role,
        path,
        outcome,
        facts.started.elapsed().as_secs(),
        facts.peak_peers,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-pref-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_missing_preference_is_off() {
        let dir = temp_dir("missing");
        assert_eq!(load(Some(&dir)), StoredPreference::default());
        assert_eq!(load(None), StoredPreference::default());
    }

    #[test]
    fn storing_and_loading_round_trips() {
        let dir = temp_dir("rt");
        store(&dir, StoredPreference { enabled: true }).expect("store");
        assert!(load(Some(&dir)).enabled);
        store(&dir, StoredPreference { enabled: false }).expect("store");
        assert!(!load(Some(&dir)).enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_preference_is_off() {
        let dir = temp_dir("bad");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(PREFERENCE_FILE), "{not json").expect("write");
        assert!(!load(Some(&dir)).enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_preference_file_is_created_inside_the_config_directory() {
        let dir = temp_dir("inside");
        store(&dir, StoredPreference { enabled: true }).expect("store");
        assert!(dir.join(PREFERENCE_FILE).is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_session_cycle_produces_one_report() {
        // Drive the state machine directly through `finish` so the test does
        // not depend on the network or on the process-wide reporter.
        let facts = SessionFacts {
            role: Role::Host,
            transport: Transport::Iroh,
            peak_peers: 2,
            started: std::time::Instant::now(),
            reached_active: true,
        };
        let mut snapshot = EngineSnapshot::idle(false);
        snapshot.session = SessionState::Closed;
        snapshot.path = EnginePath::Relay;
        snapshot.insecure_dev_transport = false;
        let report = finish(&facts, &snapshot).expect("a report");
        assert_eq!(report.role, Role::Host);
        assert_eq!(report.transport, Transport::Iroh);
        assert_eq!(report.path, PathKind::Relay);
        assert_eq!(report.outcome, SessionOutcome::Completed);
        assert_eq!(report.peers_bucket, 1);
    }

    #[test]
    fn an_errored_session_is_reported_as_a_connect_failure() {
        let facts = SessionFacts {
            role: Role::Join,
            transport: Transport::Iroh,
            peak_peers: 0,
            started: std::time::Instant::now(),
            reached_active: false,
        };
        let mut snapshot = EngineSnapshot::idle(false);
        snapshot.session = SessionState::Closed;
        snapshot.error = Some("the tunnel closed".to_owned());
        let report = finish(&facts, &snapshot).expect("a report");
        assert_eq!(report.outcome, SessionOutcome::ConnectFailed);
    }

    #[test]
    fn telemetry_is_disabled_in_a_test_build() {
        configure(Settings::default());
        assert!(!is_enabled());
    }
}
