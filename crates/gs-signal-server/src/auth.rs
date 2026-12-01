//! Optional server token, reloadable from disk.
//!
//! The token is a *shared operator secret*, not a user credential: every client
//! of this server presents the same value. "Expiry" therefore means rotation —
//! the file is re-read on a timer, so an operator with a short TTL reissues it
//! on the same schedule. The per-session grant that really does expire is the
//! approval token in [`crate::store`], which is time-bounded and enforced there.

use std::path::PathBuf;
use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode, header};

use crate::store::Metrics;

/// A server token whose value can be replaced at runtime.
#[derive(Debug)]
pub struct ServerToken {
    current: arc_swap::ArcSwap<String>,
    path: Option<PathBuf>,
}

impl ServerToken {
    /// Builds a token from a literal value.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            current: arc_swap::ArcSwap::from_pointee(token.into()),
            path: None,
        }
    }

    /// Builds a token read from `path`, remembering the path for [`Self::reload`].
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read or is empty.
    pub fn from_file(path: impl Into<PathBuf>) -> std::io::Result<Self> {
        let path = path.into();
        let value = read_token(&path)?;
        Ok(Self {
            current: arc_swap::ArcSwap::from_pointee(value),
            path: Some(path),
        })
    }

    /// The file this token is reloaded from, if any.
    #[must_use]
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }

    /// Re-reads the file. Returns `true` when the value changed.
    ///
    /// A missing or empty file keeps the previous value: an interrupted write
    /// must not lock every client out.
    ///
    /// # Errors
    ///
    /// Returns an error when the file exists but cannot be read or is empty.
    pub fn reload(&self) -> std::io::Result<bool> {
        let Some(path) = self.path.as_deref() else {
            return Ok(false);
        };
        let value = read_token(path)?;
        let changed = self.current.load().as_str() != value;
        if changed {
            self.current.store(Arc::new(value));
        }
        Ok(changed)
    }

    /// True when `given` matches the current value (constant time).
    #[must_use]
    pub fn matches(&self, given: &str) -> bool {
        constant_time_eq(self.current.load().as_bytes(), given.as_bytes())
    }
}

/// Reads a token file, trimming ASCII whitespace.
fn read_token(path: &std::path::Path) -> std::io::Result<String> {
    let raw = std::fs::read_to_string(path)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the token file is empty",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Compares without an early exit on the first differing byte.
fn constant_time_eq(expected: &[u8], given: &[u8]) -> bool {
    if expected.len() != given.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.iter().zip(given) {
        diff |= left ^ right;
    }
    diff == 0
}

/// Extracts `Authorization: Bearer <token>`.
///
/// # Errors
///
/// Returns `(401, message)` when the header is missing or not a bearer token.
pub fn bearer(headers: &HeaderMap) -> Result<&str, (StatusCode, &'static str)> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let (scheme, token) = value.split_once(' ')?;
            scheme
                .eq_ignore_ascii_case("bearer")
                .then_some(token.trim())
        })
        .filter(|token| !token.is_empty())
        .ok_or((
            StatusCode::UNAUTHORIZED,
            "Authorization: Bearer <token> is required",
        ))
}

/// Renders a store snapshot in Prometheus text exposition format.
#[must_use]
pub fn render_metrics(metrics: &Metrics) -> String {
    fn series(out: &mut String, name: &str, kind: &str, help: &str, value: u64) {
        out.push_str(&format!("# HELP {name} {help}\n"));
        out.push_str(&format!("# TYPE {name} {kind}\n"));
        out.push_str(&format!("{name} {value}\n"));
    }

    let mut out = String::with_capacity(768);
    series(
        &mut out,
        "gs_signal_rooms",
        "gauge",
        "Live rooms.",
        metrics.rooms as u64,
    );
    series(
        &mut out,
        "gs_signal_pending_joins",
        "gauge",
        "Joins waiting for a host decision.",
        metrics.pending_joins as u64,
    );
    series(
        &mut out,
        "gs_signal_waiters",
        "gauge",
        "Long polls parked right now.",
        metrics.waiters as u64,
    );
    series(
        &mut out,
        "gs_signal_rate_limited_total",
        "counter",
        "Requests refused by a rate limit.",
        metrics.rate_limited,
    );
    series(
        &mut out,
        "gs_signal_waiter_refusals_total",
        "counter",
        "Long polls refused because the server was at capacity.",
        metrics.waiter_refusals,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Metrics;

    #[test]
    fn tokens_match_exactly_and_never_accept_substrings() {
        let token = ServerToken::new("  s3cret\n");
        assert!(token.matches("  s3cret\n"));
        assert!(!token.matches("s3cret"));
        assert!(!token.matches(""));
        assert!(!token.matches("s3cret2"));
    }

    #[test]
    fn a_file_token_is_trimmed_and_reloaded() {
        let dir = std::env::temp_dir().join(format!("gs-token-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("token");
        std::fs::write(&path, "first\n").unwrap();
        let token = ServerToken::from_file(&path).unwrap();
        assert!(token.matches("first"));
        assert!(!token.reload().unwrap());

        // Rotation: rewriting the file is the whole mechanism.
        std::fs::write(&path, "second\n").unwrap();
        assert!(token.reload().unwrap());
        assert!(token.matches("second"));
        assert!(!token.matches("first"));

        // An empty file keeps the last good value.
        std::fs::write(&path, "\n").unwrap();
        assert!(token.reload().is_err());
        assert!(token.matches("second"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metrics_text_has_the_expected_series() {
        let text = render_metrics(&Metrics {
            rooms: 2,
            pending_joins: 3,
            waiters: 1,
            rate_limited: 4,
            waiter_refusals: 5,
        });
        assert!(text.contains("gs_signal_rooms 2\n"));
        assert!(text.contains("gs_signal_pending_joins 3\n"));
        assert!(text.contains("gs_signal_waiters 1\n"));
        assert!(text.contains("gs_signal_rate_limited_total 4\n"));
        assert!(text.contains("gs_signal_waiter_refusals_total 5\n"));
        assert!(text.contains("# TYPE gs_signal_rooms gauge\n"));
    }

    #[test]
    fn bearer_extraction_rejects_missing_and_wrong_schemes() {
        let mut headers = HeaderMap::new();
        assert!(bearer(&headers).is_err());
        headers.insert(header::AUTHORIZATION, "Basic abc".parse().unwrap());
        assert!(bearer(&headers).is_err());
        headers.insert(header::AUTHORIZATION, "Bearer  tok ".parse().unwrap());
        assert_eq!(bearer(&headers).unwrap(), "tok");
    }
}
