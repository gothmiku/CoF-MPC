//! The complete telemetry payload.
//!
//! [`Report`] is deliberately a closed list of enums and coarse buckets. Adding
//! a field means adding a variant here, which is the point: "send nothing that
//! could identify a user" is a property of the type, not of a reviewer's
//! memory.

use serde::{Deserialize, Serialize};

/// Payload schema version. Bump it when [`Report`] changes shape.
pub const CURRENT_SCHEMA: u16 = 1;

/// Operating-system family. Never the version, the build or the locale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OsFamily {
    /// Windows.
    Windows,
    /// Linux, including Flatpak, AppImage and every distribution.
    Linux,
    /// macOS. The launcher does not target it; kept so an odd build is not a
    /// serialization failure.
    MacOs,
    /// Anything else.
    Other,
}

impl OsFamily {
    /// The family of the machine this code runs on.
    #[must_use]
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Other
        }
    }
}

/// Architecture in the broad sense the launcher cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Arch {
    /// 64-bit x86.
    X86_64,
    /// 64-bit ARM.
    Aarch64,
    /// Anything else.
    Other,
}

impl Arch {
    /// The architecture of the machine this code runs on.
    #[must_use]
    pub fn current() -> Self {
        if cfg!(target_arch = "x86_64") {
            Self::X86_64
        } else if cfg!(target_arch = "aarch64") {
            Self::Aarch64
        } else {
            Self::Other
        }
    }
}

/// Which tunnel a session used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Transport {
    /// The authenticated iroh tunnel.
    Iroh,
    /// The unauthenticated plain-UDP development tunnel.
    DevUdp,
}

/// Which side of the tunnel this machine played.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    /// Hosted the session.
    Host,
    /// Joined somebody else's session.
    Join,
}

/// The transport path the session ended on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PathKind {
    /// Direct path between the peers.
    Direct,
    /// Traffic stayed on the relay.
    Relay,
    /// Plain UDP.
    PlainUdp,
    /// Never got far enough to know.
    Unknown,
}

/// How the session ended.
///
/// One enum, no error strings: the point is to count outcomes, and an error
/// message could carry a hostname or a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionOutcome {
    /// Reached `Active` and stayed there until the user stopped it.
    Completed,
    /// Reached `Active` but the peer list emptied later (degraded).
    Degraded,
    /// The game server was never detected.
    NoGame,
    /// The tunnel or relay could not be set up.
    ConnectFailed,
    /// The user stopped it before it reached `Active`.
    Abandoned,
}

/// A whole number as log2: `0` for under one.
///
/// Bucketing keeps exact timings and exact traffic volume out of the payload,
/// so two reports from the same person cannot be correlated by them.
#[must_use]
pub fn bucket(value: u64) -> u8 {
    if value < 1 {
        return 0;
    }
    // 2^63 is ~292 billion years; the conversion cannot realistically fail.
    u8::try_from(value.ilog2()).unwrap_or(u8::MAX)
}
/// One telemetry report: the complete set of facts the launcher can send.
///
/// `deny_unknown_fields` is part of the contract: a collector can therefore
/// reject anything that carries more than this.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Report {
    /// Schema version, so the collector can reject old shapes.
    pub schema: u16,
    /// Launcher version, e.g. `"0.1.0"`. Never a build hash or a git state.
    pub app_version: String,
    /// Operating-system family.
    pub os: OsFamily,
    /// Architecture.
    pub arch: Arch,
    /// Tunnel used.
    pub transport: Transport,
    /// Host or join.
    pub role: Role,
    /// Which path the session ended on.
    pub path: PathKind,
    /// How the session ended.
    pub outcome: SessionOutcome,
    /// `log2` of the session duration in seconds; see [`bucket`].
    pub duration_bucket: u8,
    /// `log2` of the peak number of peers seen during the session; `0` for
    /// none beyond the local player.
    pub peers_bucket: u8,
}

impl Report {
    /// Builds a report for the running build.
    #[must_use]
    pub fn new(
        transport: Transport,
        role: Role,
        path: PathKind,
        outcome: SessionOutcome,
        duration_secs: u64,
        peak_peers: u32,
    ) -> Self {
        Self {
            schema: CURRENT_SCHEMA,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            os: OsFamily::current(),
            arch: Arch::current(),
            transport,
            role,
            path,
            outcome,
            duration_bucket: bucket(duration_secs),
            peers_bucket: bucket(u64::from(peak_peers)),
        }
    }
}

/// The schema version this build speaks.
#[must_use]
pub fn schema_version() -> u16 {
    CURRENT_SCHEMA
}

/// A user's telemetry preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// True only when the user explicitly opted in.
    pub enabled: bool,
}

impl Settings {
    /// Settings for a fresh install: telemetry off.
    #[must_use]
    pub fn opt_out() -> Self {
        Self { enabled: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_log2_and_zero_below_one() {
        assert_eq!(bucket(0), 0);
        assert_eq!(bucket(1), 0);
        assert_eq!(bucket(2), 1);
        assert_eq!(bucket(3), 1);
        assert_eq!(bucket(60), 5);
        assert_eq!(bucket(3600), 11);
    }

    #[test]
    fn report_serializes_to_the_documented_field_names() {
        let report = Report::new(
            Transport::Iroh,
            Role::Host,
            PathKind::Relay,
            SessionOutcome::Completed,
            90,
            3,
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"appVersion\""));
        assert!(json.contains("\"durationBucket\":6"));
        assert!(json.contains("\"peersBucket\":1"));
        assert!(json.contains("\"transport\":\"iroh\""));
        assert!(json.contains("\"role\":\"host\""));
        assert!(json.contains("\"schema\":1"));
    }

    #[test]
    fn the_payload_is_a_closed_ten_field_set() {
        // Guard against a field sneaking user data in: the payload is a closed
        // set, and the only string value allowed is the version.
        let report = Report::new(
            Transport::DevUdp,
            Role::Join,
            PathKind::Unknown,
            SessionOutcome::ConnectFailed,
            0,
            0,
        );
        let value = serde_json::to_value(&report).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(object.len(), 10);
        // Enums serialize as their own variant names; the only free-form string
        // in the payload must be the version.
        assert_eq!(object["appVersion"], env!("CARGO_PKG_VERSION"));
        let enum_text = [
            "iroh",
            "devUdp",
            "host",
            "join",
            "direct",
            "relay",
            "plainUdp",
            "unknown",
            "windows",
            "linux",
            "macOs",
            "other",
            "x86_64",
            "aarch64",
            "completed",
            "degraded",
            "noGame",
            "connectFailed",
            "abandoned",
        ];
        for (key, value) in object {
            let Some(text) = value.as_str() else { continue };
            if key == "appVersion" {
                continue;
            }
            assert!(
                enum_text.contains(&text),
                "field {key} carries a non-enum string: {text}"
            );
        }
    }

    #[test]
    fn unknown_fields_are_rejected_so_a_collector_can_be_strict() {
        let mut value = serde_json::to_value(Report::new(
            Transport::Iroh,
            Role::Host,
            PathKind::Direct,
            SessionOutcome::Completed,
            1,
            1,
        ))
        .unwrap();
        value["ipAddress"] = serde_json::json!("203.0.113.7");
        assert!(serde_json::from_value::<Report>(value).is_err());
    }

    #[test]
    fn defaults_are_opted_out() {
        assert!(!Settings::default().enabled);
        assert!(!Settings::opt_out().enabled);
        assert_eq!(schema_version(), CURRENT_SCHEMA);
    }
}
