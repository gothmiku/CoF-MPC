//! HTTP client used by the engine and the CLI.
//!
//! Only this module knows the wire paths; the engine deals in room codes,
//! tickets, and approval states.

use reqwest::{Client, StatusCode};

use crate::protocol::{
    ApiErrorBody, Approval, CreateRoomRequest, CreateRoomResponse, JoinCreated, JoinState,
    JoinStatus, PendingJoins, RoomLookup, is_valid_room_code, normalize_room_code,
};

/// Longest a joiner waits for the host to approve, across all polls.
///
/// A room code is short-lived, so a join that is not approved soon is stale:
/// the right advice is to ask the host for a fresh code, not to keep polling.
pub const JOIN_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

/// Failure while talking to a signal server.
#[derive(Debug, thiserror::Error)]
pub enum SignalError {
    /// The base URL is not an absolute http(s) URL.
    #[error("invalid signal server URL: {0}")]
    Url(String),
    /// The request never produced a response.
    #[error("signal request failed: {0}")]
    Transport(String),
    /// The server answered with a non-2xx status.
    #[error("signal server rejected the request ({status}): {message}")]
    Rejected {
        /// HTTP status code.
        status: u16,
        /// Server-provided message.
        message: String,
    },
    /// The response body did not match the protocol.
    #[error("could not decode the signal response: {0}")]
    Decode(String),
}

/// A signal-server API client.
#[derive(Clone)]
pub struct SignalClient {
    base: String,
    http: Client,
    /// Shared server token, when the operator requires one.
    server_token: Option<String>,
}

impl SignalClient {
    /// Creates a client for `base_url` (for example `https://signal.example.org`).
    ///
    /// # Errors
    ///
    /// Returns [`SignalError::Url`] for a relative or non-http(s) URL.
    pub fn new(base_url: &str) -> Result<Self, SignalError> {
        ensure_crypto_provider();
        let parsed =
            reqwest::Url::parse(base_url).map_err(|error| SignalError::Url(error.to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
            return Err(SignalError::Url(
                "expected an absolute http:// or https:// URL".to_owned(),
            ));
        }
        let http = Client::builder()
            .user_agent(concat!("gs-signal/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(40))
            .build()
            .map_err(|error| SignalError::Transport(error.to_string()))?;
        Ok(Self {
            base: base_url.trim_end_matches('/').to_owned(),
            http,
            server_token: None,
        })
    }

    /// Presents this shared server token on every guarded route.
    ///
    /// A server started with `--api-token-file` needs it; the `Bearer` header
    /// carries it, so the same value must be configured on every machine in the
    /// group.
    #[must_use]
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.server_token = Some(token.into());
        self
    }

    /// Applies the configured server token to a request.
    ///
    /// The room's own host token takes precedence when both exist: they are
    /// different credentials and only one can occupy `Authorization`.
    fn authorized(
        &self,
        request: reqwest::RequestBuilder,
        room_token: Option<&str>,
    ) -> reqwest::RequestBuilder {
        match room_token.or(self.server_token.as_deref()) {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    async fn parse<T: serde::de::DeserializeOwned>(
        response: reqwest::Response,
    ) -> Result<T, SignalError> {
        let status = response.status();
        if !status.is_success() {
            return Err(Self::status_error_from(status, response).await);
        }
        response
            .json::<T>()
            .await
            .map_err(|error| SignalError::Decode(error.to_string()))
    }

    async fn send<T: serde::de::DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, SignalError> {
        let response = request
            .send()
            .await
            .map_err(|error| SignalError::Transport(error.to_string()))?;
        Self::parse(response).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

impl SignalClient {
    /// Registers a room. Returns the short code and the host token.
    ///
    /// # Errors
    ///
    /// See [`SignalError`].
    pub async fn create_room(
        &self,
        request: &CreateRoomRequest,
    ) -> Result<CreateRoomResponse, SignalError> {
        self.send(self.authorized(self.http.post(self.url("/v1/rooms")).json(request), None))
            .await
    }

    /// Extends a room's TTL.
    ///
    /// # Errors
    ///
    /// See [`SignalError`].
    pub async fn renew_room(&self, code: &str, token: &str) -> Result<(), SignalError> {
        let response = self
            .authorized(
                self.http.post(self.url(&format!("/v1/rooms/{code}/renew"))),
                Some(token),
            )
            .send()
            .await
            .map_err(|error| SignalError::Transport(error.to_string()))?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(Self::status_error(response).await)
        }
    }

    /// Closes a room.
    ///
    /// # Errors
    ///
    /// See [`SignalError`].
    pub async fn delete_room(&self, code: &str, token: &str) -> Result<(), SignalError> {
        let response = self
            .authorized(
                self.http.delete(self.url(&format!("/v1/rooms/{code}"))),
                Some(token),
            )
            .send()
            .await
            .map_err(|error| SignalError::Transport(error.to_string()))?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(Self::status_error(response).await)
        }
    }

    /// Public room information (never the ticket).
    ///
    /// # Errors
    ///
    /// See [`SignalError`].
    pub async fn lookup_room(&self, code: &str) -> Result<RoomLookup, SignalError> {
        self.send(self.http.get(self.url(&format!("/v1/rooms/{code}"))))
            .await
    }

    /// Creates a pending join request.
    ///
    /// # Errors
    ///
    /// See [`SignalError`].
    pub async fn join(&self, code: &str) -> Result<JoinCreated, SignalError> {
        self.send(self.authorized(
            self.http.post(self.url(&format!("/v1/rooms/{code}/join"))),
            None,
        ))
        .await
    }

    /// Long-polls one join until it is decided or the wait expires.
    ///
    /// # Errors
    ///
    /// See [`SignalError`].
    pub async fn join_status(
        &self,
        join_id: &str,
        secret: &str,
        wait_secs: u64,
    ) -> Result<JoinStatus, SignalError> {
        self.send(
            self.http
                .get(self.url(&format!("/v1/joins/{join_id}?wait={wait_secs}")))
                .header("x-gs-join-secret", secret),
        )
        .await
    }

    /// Long-polls the pending joins of a room. Host only.
    ///
    /// # Errors
    ///
    /// See [`SignalError`].
    pub async fn pending_joins(
        &self,
        code: &str,
        token: &str,
        wait_secs: u64,
    ) -> Result<PendingJoins, SignalError> {
        self.send(
            self.authorized(
                self.http
                    .get(self.url(&format!("/v1/rooms/{code}/joins?wait={wait_secs}"))),
                Some(token),
            ),
        )
        .await
    }

    /// Approves or denies a join. Host only.
    ///
    /// # Errors
    ///
    /// See [`SignalError`].
    pub async fn decide(
        &self,
        join_id: &str,
        token: &str,
        approve: bool,
    ) -> Result<(), SignalError> {
        let response = self
            .authorized(
                self.http
                    .post(self.url(&format!("/v1/joins/{join_id}/approve")))
                    .json(&Approval { approve }),
                Some(token),
            )
            .send()
            .await
            .map_err(|error| SignalError::Transport(error.to_string()))?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(Self::status_error(response).await)
        }
    }

    async fn status_error(response: reqwest::Response) -> SignalError {
        Self::status_error_from(response.status(), response).await
    }

    async fn status_error_from(status: StatusCode, response: reqwest::Response) -> SignalError {
        let text = response.text().await.unwrap_or_default();
        let message = serde_json::from_str::<ApiErrorBody>(&text)
            .map(|body| body.message)
            .unwrap_or(text);
        SignalError::Rejected {
            status: status.as_u16(),
            message,
        }
    }
}

impl SignalClient {
    /// Runs the whole joiner side of a room code and returns the host ticket.
    ///
    /// Normalizes the typed code, creates a pending join, then long-polls until
    /// the host decides or [`JOIN_WAIT_TIMEOUT`] elapses. A ticket comes back
    /// only for an approved join; the server never releases one otherwise.
    ///
    /// # Errors
    ///
    /// - [`SignalError::Url`] when the typed code is not a valid room code
    ///   (a truncated or mistyped code would otherwise be rate limited as an
    ///   unknown room, which hides the real cause).
    /// - [`SignalError::Rejected`] when the host denies, the request expires, or
    ///   the wait times out.
    /// - See [`SignalError`] for transport failures.
    pub async fn join_and_wait(&self, code: &str) -> Result<String, SignalError> {
        let code = normalize_room_code(code);
        if !is_valid_room_code(&code) {
            return Err(SignalError::Url(format!(
                "`{code}` is not a room code (expected 8 characters like ABCD-EFGH)"
            )));
        }
        let join = self.join(&code).await?;
        let deadline = std::time::Instant::now() + JOIN_WAIT_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(SignalError::Rejected {
                    status: 0,
                    message: "the host did not approve the join in time; ask for a fresh room code"
                        .to_owned(),
                });
            }
            // One long poll per iteration: wait as long as left, clamped to
            // [1 s, the server's own cap].
            let wait = remaining.as_secs().clamp(1, 20);
            let status = self
                .join_status(&join.join_id, &join.join_secret, wait)
                .await?;
            match status.status {
                JoinState::Approved => {
                    return status.ticket.ok_or_else(|| {
                        SignalError::Decode(
                            "the server approved the join without a ticket".to_owned(),
                        )
                    });
                }
                JoinState::Denied => {
                    return Err(SignalError::Rejected {
                        status: 0,
                        message: "the host denied the join request".to_owned(),
                    });
                }
                JoinState::Expired => {
                    return Err(SignalError::Rejected {
                        status: 0,
                        message: "the join request expired; ask the host for a new room code"
                            .to_owned(),
                    });
                }
                JoinState::Pending => {}
            }
        }
    }
}

/// Installs the ring crypto provider exactly once.
///
/// `reqwest` is built with `rustls-no-provider` (the only provider it ships in
/// 0.13 is aws-lc-rs, which needs CMake/NASM on Windows). iroh already links
/// rustls with ring, so reusing that provider keeps a single TLS stack.
fn ensure_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_must_be_absolute_http() {
        assert!(SignalClient::new("https://signal.example.org").is_ok());
        assert!(SignalClient::new("http://127.0.0.1:8080/").is_ok());
        assert!(matches!(
            SignalClient::new("signal.example.org"),
            Err(SignalError::Url(_))
        ));
        assert!(matches!(
            SignalClient::new("ftp://signal.example.org"),
            Err(SignalError::Url(_))
        ));
    }

    #[test]
    fn trailing_slash_is_trimmed() {
        let client = SignalClient::new("https://signal.example.org/").unwrap();
        assert_eq!(
            client.url("/v1/rooms"),
            "https://signal.example.org/v1/rooms"
        );
    }
}
