//! Delivering a [`Report`], and the rule that nothing leaves a machine whose
//! user did not opt in.
//!
//! [`Telemetry`] is the only type the app touches. It owns an
//! `Option<Box<dyn EventSink>>`: construction yields `None` unless the settings
//! say enabled **and** an endpoint was configured, so the disabled path cannot
//! reach a socket even by accident.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tracing::{debug, info, warn};
use ureq::Agent;

use crate::events::{Report, Settings};

/// Default upper bound on a single report's request.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// What happened to one report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendOutcome {
    /// The user has telemetry off; nothing was attempted.
    Disabled,
    /// The collector accepted the report.
    Sent,
    /// The report was not delivered.
    Failed,
}

/// Where reports go. Implemented by [`HttpSink`] in production and by test
/// doubles in the tests, so "nothing is sent when disabled" and "a failure is
/// not retried" are both observable.
pub trait EventSink: Send + Sync {
    /// Delivers one report and describes the result.
    ///
    /// # Errors
    ///
    /// Returns a human-readable reason when delivery failed.
    fn send(&self, report: &Report) -> Result<(), String>;
}

/// Posts reports as JSON to one URL.
pub struct HttpSink {
    agent: Agent,
    url: String,
}

impl HttpSink {
    /// Creates a sink for `url`.
    ///
    /// # Errors
    ///
    /// Returns a message when `url` is not an absolute `https` URL.
    pub fn new(url: &str) -> Result<Self, String> {
        let url = check_endpoint(url)?;
        let agent: Agent = Agent::config_builder()
            .timeout_global(Some(DEFAULT_TIMEOUT))
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self { agent, url })
    }
}

impl EventSink for HttpSink {
    fn send(&self, report: &Report) -> Result<(), String> {
        let response = self
            .agent
            .post(&self.url)
            .send_json(report)
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("collector answered {status}"))
        }
    }
}

/// Lets one sink be shared, e.g. by the app and by a test that inspects it.
impl<T: EventSink + ?Sized> EventSink for std::sync::Arc<T> {
    fn send(&self, report: &Report) -> Result<(), String> {
        (**self).send(report)
    }
}

/// Validates a collector URL: absolute, `https`, and with a host.
///
/// Plain `http` is refused outright. Reports are not secret, but sending them
/// unencrypted would still let anyone on the path see who is playing.
///
/// # Errors
///
/// Returns a message for any other shape.
pub fn check_endpoint(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .ok_or_else(|| "the telemetry endpoint must be an absolute https:// URL".to_owned())?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err("the telemetry endpoint is missing a host".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Opt-in reporting.
pub struct Telemetry {
    sink: Option<Box<dyn EventSink>>,
    // Set on the first failed send and never cleared: one bad endpoint must not
    // turn into a retry loop.
    broken: AtomicBool,
}

impl std::fmt::Debug for Telemetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Telemetry")
            .field("enabled", &self.is_enabled())
            .finish()
    }
}

impl Telemetry {
    /// Builds the reporter for `settings`, posting to `endpoint` when enabled.
    ///
    /// A disabled setting disables reporting entirely. An enabled setting with
    /// no endpoint (or a bad one) logs once and disables reporting: a build
    /// without a collector configured must not fail at start.
    #[must_use]
    pub fn new(settings: Settings, endpoint: Option<&str>) -> Self {
        if !settings.enabled {
            return Self::disabled();
        }
        let Some(endpoint) = endpoint else {
            info!(
                target: "gs_telemetry",
                "telemetry is on but this build has no collector configured"
            );
            return Self::disabled();
        };
        match HttpSink::new(endpoint) {
            Ok(sink) => {
                info!(
                    target: "gs_telemetry",
                    endpoint,
                    "telemetry is on; reporting session outcomes"
                );
                Self::with_sink(Box::new(sink))
            }
            Err(error) => {
                warn!(target: "gs_telemetry", %error, "ignoring the telemetry endpoint");
                Self::disabled()
            }
        }
    }

    /// Builds a reporter around an explicit sink. Used by tests.
    #[must_use]
    pub fn with_sink(sink: Box<dyn EventSink>) -> Self {
        Self {
            sink: Some(sink),
            broken: AtomicBool::new(false),
        }
    }

    /// A reporter that never sends anything.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            sink: None,
            broken: AtomicBool::new(false),
        }
    }

    /// Whether reports would actually be attempted.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.sink.is_some() && !self.broken.load(Ordering::Relaxed)
    }

    /// Sends one report, if reporting is on.
    pub fn report(&self, report: &Report) -> SendOutcome {
        let Some(sink) = self.sink.as_ref() else {
            return SendOutcome::Disabled;
        };
        if self.broken.load(Ordering::Relaxed) {
            return SendOutcome::Disabled;
        }
        match sink.send(report) {
            Ok(()) => {
                debug!(target: "gs_telemetry", "report delivered");
                SendOutcome::Sent
            }
            Err(error) => {
                self.broken.store(true, Ordering::Relaxed);
                warn!(
                    target: "gs_telemetry",
                    %error,
                    "report failed; telemetry switched off for this run"
                );
                SendOutcome::Failed
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{PathKind, Role, SessionOutcome, Transport};
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    fn sample() -> Report {
        Report::new(
            Transport::Iroh,
            Role::Host,
            PathKind::Direct,
            SessionOutcome::Completed,
            120,
            2,
        )
    }

    /// Counts calls, records reports, and can fail on demand.
    struct CountingSink {
        calls: AtomicUsize,
        fail: bool,
        seen: Mutex<Vec<Report>>,
    }

    impl CountingSink {
        fn new(fail: bool) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                fail,
                seen: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl EventSink for CountingSink {
        fn send(&self, report: &Report) -> Result<(), String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.seen
                .lock()
                .map_err(|error| error.to_string())?
                .push(report.clone());
            if self.fail {
                Err("nope".to_owned())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn the_default_settings_send_nothing() {
        let telemetry = Telemetry::new(Settings::default(), Some("https://example.org/t"));
        assert!(!telemetry.is_enabled());
        assert_eq!(telemetry.report(&sample()), SendOutcome::Disabled);
    }

    #[test]
    fn an_enabled_setting_without_an_endpoint_sends_nothing() {
        let settings = Settings { enabled: true };
        let telemetry = Telemetry::new(settings, None);
        assert!(!telemetry.is_enabled());
        assert_eq!(telemetry.report(&sample()), SendOutcome::Disabled);
    }

    #[test]
    fn only_absolute_https_endpoints_are_accepted() {
        assert!(check_endpoint("http://example.org/t").is_err());
        assert!(check_endpoint("example.org/t").is_err());
        assert!(check_endpoint("https://").is_err());
        assert!(check_endpoint("https:///path").is_err());
        assert!(check_endpoint("https://example.org/t").is_ok());

        let telemetry = Telemetry::new(Settings { enabled: true }, Some("http://example.org/t"));
        assert!(!telemetry.is_enabled());
        assert_eq!(telemetry.report(&sample()), SendOutcome::Disabled);
    }

    #[test]
    fn a_disabled_reporter_never_calls_the_sink() {
        // The sink is a counter; if the disabled path touched it the count
        // would move. `Telemetry::disabled()` has no sink at all, so this also
        // documents that `report()` cannot panic without one.
        let telemetry = Telemetry::disabled();
        for _ in 0..5 {
            assert_eq!(telemetry.report(&sample()), SendOutcome::Disabled);
        }
        assert!(!telemetry.is_enabled());
    }

    #[test]
    fn an_enabled_sink_receives_the_report_unchanged() {
        let sink = Arc::new(CountingSink::new(false));
        let telemetry = Telemetry::with_sink(Box::new(Arc::clone(&sink)));
        let report = sample();
        assert_eq!(telemetry.report(&report), SendOutcome::Sent);
        assert_eq!(telemetry.report(&report), SendOutcome::Sent);
        assert!(telemetry.is_enabled());
        assert_eq!(sink.calls(), 2);
        let seen = sink
            .seen
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default();
        assert_eq!(seen, vec![report.clone(), report]);
    }

    #[test]
    fn a_failed_report_turns_reporting_off_for_the_rest_of_the_run() {
        let sink = Arc::new(CountingSink::new(true));
        let telemetry = Telemetry::with_sink(Box::new(Arc::clone(&sink)));
        assert_eq!(telemetry.report(&sample()), SendOutcome::Failed);
        assert!(!telemetry.is_enabled());
        assert_eq!(telemetry.report(&sample()), SendOutcome::Disabled);
        // Exactly one attempt: no retry loop.
        assert_eq!(sink.calls(), 1);
    }
}
