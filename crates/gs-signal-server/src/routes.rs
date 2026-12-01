//! Axum routes for the signal API.
//!
//! Every failing request returns a JSON [`ApiErrorBody`]. Tickets are only
//! serialized into `JoinStatus` after the host approved that join.
//!
//! Access control has two independent layers:
//!
//! * an optional shared server token ([`RouterConfig::token`]) that gates
//!   *creating* rooms and joins and *host* operations - this is what an
//!   operator rotates;
//! * per-room tokens minted per session (host token, join secret) which never
//!   expire but are bound to one room, plus time-bounded approval grants.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;

use crate::auth::{ServerToken, bearer, render_metrics};
use crate::error::StoreError;
use crate::protocol::{
    ApiErrorBody, Approval, CreateRoomRequest, CreateRoomResponse, JoinCreated, JoinStatus,
    PendingJoins, RoomLookup, clamp_wait,
};
use crate::store::SignalStore;

/// Shared store handle used as the router state.
pub type SharedStore = Arc<SignalStore>;

/// Everything the router needs besides the store.
#[derive(Clone, Debug, Default)]
pub struct RouterConfig {
    /// When set, every mutating route except room lookup requires it.
    pub token: Option<Arc<ServerToken>>,
}

impl RouterConfig {
    /// Open access: no server token. Suitable for a LAN or a trusted proxy that
    /// does its own authentication.
    #[must_use]
    pub fn open() -> Self {
        Self { token: None }
    }

    /// Requires this token on the guarded routes.
    #[must_use]
    pub fn with_token(token: ServerToken) -> Self {
        Self {
            token: Some(Arc::new(token)),
        }
    }
}

/// Router state: the store plus the access policy.
#[derive(Clone, Debug)]
pub struct AppState {
    store: SharedStore,
    config: RouterConfig,
}

impl AppState {
    /// Builds state from a store and a policy.
    #[must_use]
    pub fn new(store: SharedStore, config: RouterConfig) -> Self {
        Self { store, config }
    }

    /// The store behind this state.
    #[must_use]
    pub fn store(&self) -> &SharedStore {
        &self.store
    }
}

/// Builds the router with the default (token-less) policy.
pub fn router(store: SharedStore) -> Router {
    router_with(store, RouterConfig::open())
}

/// Builds the router with an explicit policy.
pub fn router_with(store: SharedStore, config: RouterConfig) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/metrics", get(metrics))
        .route("/v1/rooms", post(create_room))
        .route("/v1/rooms/{code}", get(lookup_room).delete(delete_room))
        .route("/v1/rooms/{code}/renew", post(renew_room))
        .route("/v1/rooms/{code}/join", post(create_join))
        .route("/v1/rooms/{code}/joins", get(pending_joins))
        .route("/v1/joins/{join_id}", get(join_status))
        .route("/v1/joins/{join_id}/approve", post(decide))
        .layer(DefaultBodyLimit::max(4096))
        .with_state(AppState::new(store, config))
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ApiErrorBody {
            error: self.code.to_owned(),
            message: self.message,
        };
        (self.status, Json(body)).into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        let status = match error {
            StoreError::UnknownRoom | StoreError::UnknownJoin => StatusCode::NOT_FOUND,
            StoreError::BadToken | StoreError::BadSecret => StatusCode::FORBIDDEN,
            StoreError::TooManyRooms => StatusCode::SERVICE_UNAVAILABLE,
            StoreError::RoomFull | StoreError::RateLimited | StoreError::TooManyWaiters => {
                StatusCode::TOO_MANY_REQUESTS
            }
            StoreError::JoinExpired | StoreError::RoomClosed | StoreError::ApprovalExpired => {
                StatusCode::GONE
            }
            StoreError::AlreadyDecided => StatusCode::CONFLICT,
            StoreError::BadCode | StoreError::Invalid(_) => StatusCode::BAD_REQUEST,
            StoreError::Random => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let code = match &error {
            StoreError::UnknownRoom => "unknown_room",
            StoreError::UnknownJoin => "unknown_join",
            StoreError::BadToken => "bad_token",
            StoreError::BadSecret => "bad_secret",
            StoreError::TooManyRooms => "at_capacity",
            StoreError::RoomFull => "room_full",
            StoreError::RateLimited => "rate_limited",
            StoreError::TooManyWaiters => "too_many_waiters",
            StoreError::JoinExpired => "join_expired",
            StoreError::RoomClosed => "room_closed",
            StoreError::ApprovalExpired => "approval_expired",
            StoreError::AlreadyDecided => "already_decided",
            StoreError::BadCode => "bad_code",
            StoreError::Invalid(_) => "invalid_request",
            StoreError::Random => "internal",
        };
        Self::new(status, code, error.to_string())
    }
}

/// Checks the shared server token when the server configured one.
///
/// Room lookup stays open so a joiner can resolve a code without a secret; it
/// is rate limited and returns no ticket.
fn authorize(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(expected) = state.config.token.as_ref() else {
        return Ok(());
    };
    let given = bearer(headers)
        .map_err(|(status, message)| ApiError::new(status, "missing_token", message))?;
    if expected.matches(given) {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "bad_server_token",
            "the server token does not match",
        ))
    }
}

/// Extracts the join secret from `X-GS-Join-Secret`.
fn join_secret(headers: &HeaderMap) -> Result<&str, ApiError> {
    headers
        .get("x-gs-join-secret")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|secret| !secret.is_empty())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                "missing_join_secret",
                "X-GS-Join-Secret is required",
            )
        })
}

/// Maps a store error and counts rate-limit refusals for `/metrics`.
fn store_error(state: &AppState, error: StoreError) -> ApiError {
    if matches!(error, StoreError::RateLimited) {
        state.store.note_rate_limited();
    }
    error.into()
}

#[derive(Debug, Deserialize)]
struct WaitQuery {
    wait: Option<u64>,
}

async fn healthz() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true }))
}

/// Prometheus text. Unauthenticated on purpose: bind it to loopback (the
/// default) or put it behind the reverse proxy.
async fn metrics(State(state): State<AppState>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        render_metrics(&state.store.metrics()),
    )
}

async fn create_room(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<CreateRoomRequest>,
) -> Result<Json<CreateRoomResponse>, ApiError> {
    authorize(&state, &headers)?;
    state
        .store
        .create_room(request, peer.ip(), Instant::now())
        .map(Json)
        .map_err(|error| store_error(&state, error))
}

async fn lookup_room(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(code): Path<String>,
) -> Result<Json<RoomLookup>, ApiError> {
    state
        .store
        .lookup_room(&code, peer.ip(), Instant::now())
        .map(Json)
        .map_err(|error| store_error(&state, error))
}

async fn renew_room(
    State(state): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize(&state, &headers)?;
    let token = bearer(&headers)
        .map_err(|(status, message)| ApiError::new(status, "missing_token", message))?;
    let expires = state
        .store
        .renew_room(&code, token, Instant::now())
        .map_err(|error| store_error(&state, error))?;
    Ok(Json(serde_json::json!({ "expires_in_secs": expires })))
}

async fn delete_room(
    State(state): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &headers)?;
    let token = bearer(&headers)
        .map_err(|(status, message)| ApiError::new(status, "missing_token", message))?;
    state
        .store
        .delete_room(&code, token, Instant::now())
        .map_err(|error| store_error(&state, error))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_join(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Result<Json<JoinCreated>, ApiError> {
    authorize(&state, &headers)?;
    state
        .store
        .create_join(&code, peer.ip(), Instant::now())
        .map(Json)
        .map_err(|error| store_error(&state, error))
}

/// Long poll. Occupies one waiter slot for as long as it is parked.
async fn pending_joins(
    State(state): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
    Query(query): Query<WaitQuery>,
) -> Result<Json<PendingJoins>, ApiError> {
    authorize(&state, &headers)?;
    let token = bearer(&headers)
        .map_err(|(status, message)| ApiError::new(status, "missing_token", message))?
        .to_owned();
    let Some(slot) = state.store.acquire_waiter() else {
        state.store.note_waiter_refusal();
        return Err(StoreError::TooManyWaiters.into());
    };
    let wait = clamp_wait(query.wait);
    let deadline = Instant::now() + Duration::from_secs(wait);
    loop {
        let now = Instant::now();
        match state.store.pending_joins(&code, &token, now) {
            Ok(list) if !list.joins.is_empty() || now >= deadline => {
                drop(slot);
                return Ok(Json(list));
            }
            Ok(_) => tokio::time::sleep(Duration::from_millis(400)).await,
            Err(error) => {
                drop(slot);
                return Err(store_error(&state, error));
            }
        }
    }
}

/// Long poll. Occupies one waiter slot for as long as it is parked.
async fn join_status(
    State(state): State<AppState>,
    Path(join_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<WaitQuery>,
) -> Result<Json<JoinStatus>, ApiError> {
    let secret = join_secret(&headers)?.to_owned();
    let Some(slot) = state.store.acquire_waiter() else {
        state.store.note_waiter_refusal();
        return Err(StoreError::TooManyWaiters.into());
    };
    let wait = clamp_wait(query.wait);
    let deadline = Instant::now() + Duration::from_secs(wait);
    loop {
        let now = Instant::now();
        match state.store.join_status(&join_id, &secret, now) {
            Ok(status) if JoinStatus::terminal(status.status) || now >= deadline => {
                drop(slot);
                return Ok(Json(status));
            }
            Ok(_) => tokio::time::sleep(Duration::from_millis(300)).await,
            Err(error) => {
                drop(slot);
                return Err(store_error(&state, error));
            }
        }
    }
}

async fn decide(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(join_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<Approval>,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &headers)?;
    let token = bearer(&headers)
        .map_err(|(status, message)| ApiError::new(status, "missing_token", message))?;
    state
        .store
        .decide(&join_id, token, request.approve, peer.ip(), Instant::now())
        .map_err(|error| store_error(&state, error))?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::CreateRoomRequest;
    use crate::store::StoreConfig;
    use axum::body::Body;
    use axum::http::Request;
    use std::net::Ipv4Addr;
    use tower::ServiceExt;

    fn store(max_waiters: usize) -> SharedStore {
        Arc::new(SignalStore::new(StoreConfig {
            max_waiters,
            ..StoreConfig::default()
        }))
    }

    fn room_request() -> CreateRoomRequest {
        CreateRoomRequest {
            host_endpoint_id: "a".repeat(64),
            ticket: format!("endpoint{}", "a".repeat(60)),
            game_port: 27015,
            ttl_secs: None,
        }
    }

    /// Sends one request through the router with a loopback peer address.
    async fn call(app: &Router, request: Request<Body>) -> (StatusCode, String) {
        let (mut parts, body) = request.into_parts();
        parts
            .extensions
            .insert(ConnectInfo(SocketAddr::from((Ipv4Addr::LOCALHOST, 41000))));
        let response = app
            .clone()
            .oneshot(Request::from_parts(parts, body))
            .await
            .expect("router is infallible");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn post_json(uri: &str, body: &impl serde::Serialize) -> Request<Body> {
        Request::post(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_string(body).expect("json")))
            .expect("request")
    }

    fn get(uri: &str) -> Request<Body> {
        Request::get(uri).body(Body::empty()).expect("request")
    }

    async fn create_room(app: &Router) -> CreateRoomResponse {
        let (status, body) = call(app, post_json("/v1/rooms", &room_request())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str(&body).expect("room")
    }

    #[tokio::test]
    async fn an_open_router_creates_rooms_and_reports_health() {
        let app = router(store(8));
        let created = create_room(&app).await;
        assert_eq!(created.code.len(), 8);
        assert!(!created.host_token.is_empty());

        let (status, body) = call(&app, get("/healthz")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("true"), "{body}");
    }

    #[tokio::test]
    async fn a_token_guards_creation_but_not_lookup() {
        let shared = store(8);
        let app = router_with(
            shared.clone(),
            RouterConfig::with_token(ServerToken::new("tok")),
        );

        let (status, body) = call(&app, post_json("/v1/rooms", &room_request())).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body.contains("missing_token"), "{body}");

        let mut wrong = post_json("/v1/rooms", &room_request());
        wrong.headers_mut().insert(
            header::AUTHORIZATION,
            "Bearer wrong".parse().expect("header"),
        );
        let (status, body) = call(&app, wrong).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body.contains("bad_server_token"), "{body}");

        let mut good = post_json("/v1/rooms", &room_request());
        good.headers_mut()
            .insert(header::AUTHORIZATION, "Bearer tok".parse().expect("header"));
        let (status, body) = call(&app, good).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let created: CreateRoomResponse = serde_json::from_str(&body).expect("room");

        // Lookup stays open so a joiner can resolve the code.
        let (status, _) = call(&app, get(&format!("/v1/rooms/{}", created.code))).await;
        assert_eq!(status, StatusCode::OK);

        // Joining is guarded too.
        let (status, _) = call(
            &app,
            post_json(&format!("/v1/rooms/{}/join", created.code), &()),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_full_waiter_table_refuses_long_polls() {
        let shared = store(1);
        let app = router(shared.clone());
        let created = create_room(&app).await;

        // Occupy the only slot directly; the router must then refuse to park.
        let held = shared.acquire_waiter().expect("first slot");
        let mut poll = get(&format!("/v1/rooms/{}/joins?wait=1", created.code));
        poll.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {}", created.host_token)
                .parse()
                .expect("header"),
        );
        let (status, body) = call(&app, poll).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(body.contains("too_many_waiters"), "{body}");
        drop(held);
        assert_eq!(shared.metrics().waiter_refusals, 1);
        assert_eq!(shared.metrics().waiters, 0);
    }

    #[tokio::test]
    async fn metrics_are_served_as_prometheus_text() {
        let app = router(store(8));
        create_room(&app).await;
        let (status, body) = call(&app, get("/metrics")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("gs_signal_rooms 1\n"), "{body}");
        assert!(body.contains("# TYPE gs_signal_waiters gauge\n"), "{body}");
    }
}
