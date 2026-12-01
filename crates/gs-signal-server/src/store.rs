//! In-memory room and join store.
//!
//! Everything is kept in one `Mutex`: every operation is a handful of hash-map
//! lookups, so a lock is cheaper than any concurrent structure and keeps the
//! approval invariant easy to see. State is deliberately not persisted; restart
//! just drops rooms and players re-share a code.
//!
//! Time is an explicit parameter on every method so the tests can advance it
//! without sleeping.

use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::error::StoreError;
use crate::protocol::{
    CreateRoomRequest, CreateRoomResponse, DEFAULT_JOIN_TTL, DEFAULT_MAX_PENDING,
    DEFAULT_MAX_ROOMS, DEFAULT_ROOM_TTL, JoinCreated, JoinState, JoinStatus, PendingJoin,
    PendingJoins, RoomLookup, is_valid_endpoint_id, is_valid_room_code, is_valid_ticket,
    normalize_room_code,
};

const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Tunables for [`SignalStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreConfig {
    /// Room lifetime without renewal.
    pub room_ttl: Duration,
    /// Join-request lifetime.
    pub join_ttl: Duration,
    /// Maximum live rooms.
    pub max_rooms: usize,
    /// Maximum pending joins per room.
    pub max_pending_per_room: usize,
    /// `POST /v1/rooms` per IP per minute.
    pub create_per_min: u32,
    /// `POST /v1/rooms/{code}/join` per IP per minute.
    pub join_per_min: u32,
    /// `GET /v1/rooms/{code}` per IP per minute.
    pub lookup_per_min: u32,
    /// Host decisions (`POST /v1/joins/{join_id}/approve`) per IP per minute.
    ///
    /// A room token holder is a legitimate host, so this is generous; it exists
    /// to bound a stolen token, not to ration normal use.
    pub approve_per_min: u32,
    /// Maximum long polls (`?wait=`) in flight across the whole server.
    ///
    /// A long poll costs one parked task for up to [`crate::protocol::MAX_WAIT_SECS`],
    /// which is the cheapest denial-of-service an anonymous client can mount.
    pub max_waiters: usize,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            room_ttl: DEFAULT_ROOM_TTL,
            join_ttl: DEFAULT_JOIN_TTL,
            max_rooms: DEFAULT_MAX_ROOMS,
            max_pending_per_room: DEFAULT_MAX_PENDING,
            create_per_min: 5,
            join_per_min: 10,
            lookup_per_min: 30,
            approve_per_min: 60,
            max_waiters: 512,
        }
    }
}

/// Which rate-limit bucket a request belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LimitClass {
    /// Room creation.
    Create,
    /// Join creation.
    Join,
    /// Room lookup.
    Lookup,
    /// Host decisions.
    Approve,
}

struct Room {
    code: String,
    host_endpoint_id: String,
    ticket: String,
    game_port: u16,
    host_token: String,
    expires_at: Instant,
    pending: BTreeSet<String>,
}

struct Join {
    room: String,
    secret: String,
    status: JoinState,
    created: Instant,
    expires_at: Instant,
}

struct Window {
    start: Instant,
    count: u32,
}

#[derive(Default)]
struct RateLimiter {
    windows: HashMap<(IpAddr, LimitClass), Window>,
}

impl RateLimiter {
    fn allow(&mut self, ip: IpAddr, class: LimitClass, limit: u32, now: Instant) -> bool {
        if limit == 0 {
            return true;
        }
        let window = self.windows.entry((ip, class)).or_insert_with(|| Window {
            start: now,
            count: 0,
        });
        if now.saturating_duration_since(window.start) >= Duration::from_secs(60) {
            window.start = now;
            window.count = 0;
        }
        if window.count >= limit {
            return false;
        }
        window.count += 1;
        true
    }

    fn sweep(&mut self, now: Instant) {
        self.windows.retain(|_, window| {
            now.saturating_duration_since(window.start) < Duration::from_secs(300)
        });
    }
}

#[derive(Default)]
struct Inner {
    rooms: HashMap<String, Room>,
    joins: HashMap<String, Join>,
    limiter: RateLimiter,
    /// Long polls currently parked.
    waiters: usize,
}

/// A consistent snapshot for the metrics endpoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    /// Live rooms.
    pub rooms: usize,
    /// Pending joins across all rooms.
    pub pending_joins: usize,
    /// Long polls parked right now.
    pub waiters: usize,
    /// Requests refused by a rate limit.
    pub rate_limited: u64,
    /// Joins refused because the server was at `max_waiters`.
    pub waiter_refusals: u64,
}

/// Holds one long-poll slot for as long as it lives.
///
/// Authorisation of long polls is "one parked task per slot": a request that
/// exceeds `max_waiters` is refused instead of parked, which bounds the memory
/// and task count an anonymous client can cost the server.
#[derive(Debug)]
pub struct WaiterSlot<'a> {
    store: &'a SignalStore,
}

impl Drop for WaiterSlot<'_> {
    fn drop(&mut self) {
        self.store.release_waiter();
    }
}

impl std::fmt::Debug for SignalStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignalStore")
            .field("settings", &self.config)
            .finish()
    }
}

/// The room-code registry.
pub struct SignalStore {
    config: StoreConfig,
    inner: Mutex<Inner>,
    rate_limited: AtomicU64,
    waiter_refusals: AtomicU64,
}

impl SignalStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new(config: StoreConfig) -> Self {
        Self {
            config,
            inner: Mutex::new(Inner::default()),
            rate_limited: AtomicU64::new(0),
            waiter_refusals: AtomicU64::new(0),
        }
    }

    /// The active configuration.
    #[must_use]
    pub fn config(&self) -> &StoreConfig {
        &self.config
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts one refused-by-rate-limit request. Called by the routes.
    pub fn note_rate_limited(&self) {
        self.rate_limited.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts one request refused because every long-poll slot was taken.
    pub fn note_waiter_refusal(&self) {
        self.waiter_refusals.fetch_add(1, Ordering::Relaxed);
    }

    /// Reserves one long-poll slot, or `None` when at `max_waiters`.
    ///
    /// Holding the returned [`WaiterSlot`] occupies the slot; dropping it
    /// releases the slot, so a cancelled request cannot leak one.
    #[must_use]
    pub fn acquire_waiter(&self) -> Option<WaiterSlot<'_>> {
        let mut inner = self.lock();
        if inner.waiters >= self.config.max_waiters {
            return None;
        }
        inner.waiters += 1;
        drop(inner);
        Some(WaiterSlot { store: self })
    }

    /// Returns one long-poll slot. [`WaiterSlot`] calls this on drop.
    pub fn release_waiter(&self) {
        let mut inner = self.lock();
        inner.waiters = inner.waiters.saturating_sub(1);
    }

    /// A consistent snapshot for `/metrics`.
    #[must_use]
    pub fn metrics(&self) -> Metrics {
        let inner = self.lock();
        Metrics {
            rooms: inner.rooms.len(),
            pending_joins: inner
                .joins
                .values()
                .filter(|j| j.status == JoinState::Pending)
                .count(),
            waiters: inner.waiters,
            rate_limited: self.rate_limited.load(Ordering::Relaxed),
            waiter_refusals: self.waiter_refusals.load(Ordering::Relaxed),
        }
    }

    /// Drops expired rooms and joins. Called on every mutation and by a timer.
    pub fn sweep(&self, now: Instant) {
        let mut inner = self.lock();
        expire(&mut inner, now);
        inner.limiter.sweep(now);
    }

    /// Registers a room for a host.
    ///
    /// # Errors
    ///
    /// See [`StoreError`].
    pub fn create_room(
        &self,
        request: CreateRoomRequest,
        ip: IpAddr,
        now: Instant,
    ) -> Result<CreateRoomResponse, StoreError> {
        if !is_valid_endpoint_id(&request.host_endpoint_id) {
            return Err(StoreError::Invalid(
                "host_endpoint_id must be 64 hex characters",
            ));
        }
        if !is_valid_ticket(&request.ticket) {
            return Err(StoreError::Invalid("ticket is not an iroh endpoint ticket"));
        }
        if request.game_port == 0 {
            return Err(StoreError::Invalid("game_port must be non-zero"));
        }
        let mut inner = self.lock();
        expire(&mut inner, now);
        if inner.rooms.len() >= self.config.max_rooms {
            return Err(StoreError::TooManyRooms);
        }
        if !inner
            .limiter
            .allow(ip, LimitClass::Create, self.config.create_per_min, now)
        {
            return Err(StoreError::RateLimited);
        }
        let ttl = request
            .ttl_secs
            .map(Duration::from_secs)
            .map_or(self.config.room_ttl, |ttl| ttl.min(self.config.room_ttl));
        let code = loop {
            let candidate = random_code()?;
            if !inner.rooms.contains_key(&candidate) {
                break candidate;
            }
        };
        let host_token = random_hex::<32>()?;
        inner.rooms.insert(
            code.clone(),
            Room {
                code: code.clone(),
                host_endpoint_id: request.host_endpoint_id,
                ticket: request.ticket,
                game_port: request.game_port,
                host_token: host_token.clone(),
                expires_at: now + ttl,
                pending: BTreeSet::new(),
            },
        );
        Ok(CreateRoomResponse {
            code,
            host_token,
            expires_in_secs: ttl.as_secs().max(1),
        })
    }

    /// Public room information, never the ticket.
    ///
    /// # Errors
    ///
    /// See [`StoreError`].
    pub fn lookup_room(
        &self,
        raw_code: &str,
        ip: IpAddr,
        now: Instant,
    ) -> Result<RoomLookup, StoreError> {
        let code = normalize_room_code(raw_code);
        if !is_valid_room_code(&code) {
            return Err(StoreError::BadCode);
        }
        let mut inner = self.lock();
        expire(&mut inner, now);
        if !inner
            .limiter
            .allow(ip, LimitClass::Lookup, self.config.lookup_per_min, now)
        {
            return Err(StoreError::RateLimited);
        }
        let room = inner.rooms.get(&code).ok_or(StoreError::UnknownRoom)?;
        Ok(RoomLookup {
            code: room.code.clone(),
            host_endpoint_id: room.host_endpoint_id.clone(),
            game_port: room.game_port,
            approval_required: true,
            expires_in_secs: Self::remaining(room.expires_at, now),
        })
    }

    /// Extends a room's TTL. Host only.
    ///
    /// # Errors
    ///
    /// See [`StoreError`].
    pub fn renew_room(&self, raw_code: &str, token: &str, now: Instant) -> Result<u64, StoreError> {
        let code = normalize_room_code(raw_code);
        let mut inner = self.lock();
        expire(&mut inner, now);
        let room = inner.rooms.get_mut(&code).ok_or(StoreError::UnknownRoom)?;
        if !token_matches(&room.host_token, token) {
            return Err(StoreError::BadToken);
        }
        room.expires_at = now + self.config.room_ttl;
        Ok(self.config.room_ttl.as_secs().max(1))
    }

    /// Closes a room immediately. Host only.
    ///
    /// # Errors
    ///
    /// See [`StoreError`].
    pub fn delete_room(&self, raw_code: &str, token: &str, now: Instant) -> Result<(), StoreError> {
        let code = normalize_room_code(raw_code);
        let mut inner = self.lock();
        expire(&mut inner, now);
        let room = inner.rooms.get(&code).ok_or(StoreError::UnknownRoom)?;
        if !token_matches(&room.host_token, token) {
            return Err(StoreError::BadToken);
        }
        inner.rooms.remove(&code);
        let retention = now + Duration::from_secs(60);
        for join in inner.joins.values_mut() {
            if join.room == code && join.status == JoinState::Pending {
                join.status = JoinState::Expired;
                join.expires_at = retention;
            }
        }
        Ok(())
    }

    /// Creates a pending join. The ticket is not returned here.
    ///
    /// # Errors
    ///
    /// See [`StoreError`].
    pub fn create_join(
        &self,
        raw_code: &str,
        ip: IpAddr,
        now: Instant,
    ) -> Result<JoinCreated, StoreError> {
        let code = normalize_room_code(raw_code);
        if !is_valid_room_code(&code) {
            return Err(StoreError::BadCode);
        }
        let mut inner = self.lock();
        expire(&mut inner, now);
        if !inner
            .limiter
            .allow(ip, LimitClass::Join, self.config.join_per_min, now)
        {
            return Err(StoreError::RateLimited);
        }
        let max_pending = self.config.max_pending_per_room;
        if !inner.rooms.contains_key(&code) {
            return Err(StoreError::UnknownRoom);
        }
        let dead: Vec<String> = inner.rooms.get(&code).map_or_else(Vec::new, |room| {
            room.pending
                .iter()
                .filter(|id| {
                    !inner
                        .joins
                        .get(*id)
                        .is_some_and(|join| join.status == JoinState::Pending)
                })
                .cloned()
                .collect()
        });
        let room = inner.rooms.get_mut(&code).ok_or(StoreError::UnknownRoom)?;
        for id in dead {
            room.pending.remove(&id);
        }
        if room.pending.len() >= max_pending {
            return Err(StoreError::RoomFull);
        }
        let room_code = room.code.clone();
        let join_id = random_hex::<8>()?;
        let join_secret = random_hex::<32>()?;
        room.pending.insert(join_id.clone());
        inner.joins.insert(
            join_id.clone(),
            Join {
                room: room_code,
                secret: join_secret.clone(),
                status: JoinState::Pending,
                created: now,
                expires_at: now + self.config.join_ttl,
            },
        );
        Ok(JoinCreated {
            join_id,
            join_secret,
            expires_in_secs: self.config.join_ttl.as_secs().max(1),
        })
    }

    /// Polls one join request. The ticket appears only after approval.
    ///
    /// # Errors
    ///
    /// See [`StoreError`].
    pub fn join_status(
        &self,
        join_id: &str,
        secret: &str,
        now: Instant,
    ) -> Result<JoinStatus, StoreError> {
        let mut inner = self.lock();
        expire(&mut inner, now);
        let join = inner.joins.get(join_id).ok_or(StoreError::UnknownJoin)?;
        if !token_matches(&join.secret, secret) {
            return Err(StoreError::BadSecret);
        }
        // Defence in depth. `expire()` sweeps a decided join as soon as its
        // grant lapses, so a lapsed approval normally reports `UnknownJoin`;
        // this guard covers any future path that stops sweeping.
        if join.status == JoinState::Approved && join.expires_at <= now {
            return Err(StoreError::ApprovalExpired);
        }
        let join_room = join.room.clone();
        let status = join.status;
        let expires_in = join.expires_at.saturating_duration_since(now).as_secs();
        let ticket = if status == JoinState::Approved {
            inner.rooms.get(&join_room).map(|room| room.ticket.clone())
        } else {
            None
        };
        let room = inner.rooms.get(&join_room);
        Ok(JoinStatus {
            status,
            ticket,
            token_expires_in_secs: (status == JoinState::Approved).then_some(expires_in),
            host_endpoint_id: room
                .map(|room| room.host_endpoint_id.clone())
                .unwrap_or_default(),
            game_port: room.map_or(0, |room| room.game_port),
        })
    }

    /// Lists pending joins for the host. Long-polling is layered on top.
    ///
    /// # Errors
    ///
    /// See [`StoreError`].
    pub fn pending_joins(
        &self,
        raw_code: &str,
        token: &str,
        now: Instant,
    ) -> Result<PendingJoins, StoreError> {
        let code = normalize_room_code(raw_code);
        let mut inner = self.lock();
        expire(&mut inner, now);
        let room = inner.rooms.get(&code).ok_or(StoreError::UnknownRoom)?;
        if !token_matches(&room.host_token, token) {
            return Err(StoreError::BadToken);
        }
        let mut joins: Vec<PendingJoin> = Vec::new();
        for id in &room.pending {
            if let Some(join) = inner.joins.get(id)
                && join.status == JoinState::Pending
            {
                joins.push(PendingJoin {
                    join_id: id.clone(),
                    age_secs: now.saturating_duration_since(join.created).as_secs(),
                });
            }
        }
        joins.sort_by_key(|join| std::cmp::Reverse(join.age_secs));
        Ok(PendingJoins { joins })
    }

    /// Approves or denies a join. The host token must belong to the room.
    ///
    /// `ip` is the caller's address, used for the approve rate limit.
    ///
    /// # Errors
    ///
    /// See [`StoreError`].
    pub fn decide(
        &self,
        join_id: &str,
        token: &str,
        approve: bool,
        ip: IpAddr,
        now: Instant,
    ) -> Result<(), StoreError> {
        let mut inner = self.lock();
        expire(&mut inner, now);
        let room_code = inner
            .joins
            .get(join_id)
            .ok_or(StoreError::UnknownJoin)?
            .room
            .clone();
        let room = inner.rooms.get(&room_code).ok_or(StoreError::RoomClosed)?;
        if !token_matches(&room.host_token, token) {
            return Err(StoreError::BadToken);
        }
        if !inner
            .limiter
            .allow(ip, LimitClass::Approve, self.config.approve_per_min, now)
        {
            return Err(StoreError::RateLimited);
        }
        let join = inner
            .joins
            .get_mut(join_id)
            .ok_or(StoreError::UnknownJoin)?;
        if join.status != JoinState::Pending {
            return Err(StoreError::AlreadyDecided);
        }
        join.status = if approve {
            JoinState::Approved
        } else {
            JoinState::Denied
        };
        // An approved join keeps the ticket available long enough for the
        // joiner's next poll.
        join.expires_at = now + self.config.join_ttl;
        if let Some(room) = inner.rooms.get_mut(&room_code) {
            room.pending.remove(join_id);
        }
        Ok(())
    }

    /// Remaining seconds, rounded up, for a deadline.
    fn remaining(deadline: Instant, now: Instant) -> u64 {
        deadline.saturating_duration_since(now).as_secs().max(1)
    }
}

fn token_matches(expected: &str, given: &str) -> bool {
    let expected = expected.as_bytes();
    let given = given.as_bytes();
    if expected.len() != given.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.iter().zip(given) {
        diff |= left ^ right;
    }
    diff == 0
}

fn random_fill(bytes: &mut [u8]) -> Result<(), StoreError> {
    getrandom::fill(bytes).map_err(|_| StoreError::Random)
}

fn random_code() -> Result<String, StoreError> {
    let mut bytes = [0u8; crate::protocol::ROOM_CODE_LEN];
    random_fill(&mut bytes)?;
    Ok(bytes
        .iter()
        .map(|byte| CODE_ALPHABET[(byte & 0x1f) as usize] as char)
        .collect())
}

fn random_hex<const N: usize>() -> Result<String, StoreError> {
    let mut bytes = [0u8; N];
    random_fill(&mut bytes)?;
    let mut out = String::with_capacity(N * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

/// Removes expired rooms and joins and prunes dead pending ids.
fn expire(inner: &mut Inner, now: Instant) {
    let retention = Duration::from_secs(60);
    let expired_rooms: Vec<String> = inner
        .rooms
        .iter()
        .filter(|(_, room)| room.expires_at <= now)
        .map(|(code, _)| code.clone())
        .collect();
    for code in &expired_rooms {
        inner.rooms.remove(code);
    }

    let mut remove = Vec::new();
    for (id, join) in inner.joins.iter_mut() {
        if join.expires_at <= now {
            if join.status == JoinState::Pending {
                join.status = JoinState::Expired;
                join.expires_at = now + retention;
            } else {
                remove.push(id.clone());
            }
        } else if join.status == JoinState::Pending && !inner.rooms.contains_key(&join.room) {
            join.status = JoinState::Expired;
            join.expires_at = now + retention;
        }
    }
    for id in remove {
        inner.joins.remove(&id);
    }

    let dead: Vec<(String, Vec<String>)> = inner
        .rooms
        .iter()
        .map(|(code, room)| {
            let dead = room
                .pending
                .iter()
                .filter(|id| {
                    !inner
                        .joins
                        .get(*id)
                        .is_some_and(|join| join.status == JoinState::Pending)
                })
                .cloned()
                .collect();
            (code.clone(), dead)
        })
        .collect();
    for (code, dead) in dead {
        if let Some(room) = inner.rooms.get_mut(&code) {
            for id in dead {
                room.pending.remove(&id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn config() -> StoreConfig {
        StoreConfig {
            room_ttl: Duration::from_secs(120),
            join_ttl: Duration::from_secs(30),
            max_rooms: 4,
            max_pending_per_room: 2,
            create_per_min: 3,
            join_per_min: 3,
            lookup_per_min: 3,
            approve_per_min: 10,
            max_waiters: 2,
        }
    }

    fn ip() -> IpAddr {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }

    fn request() -> CreateRoomRequest {
        CreateRoomRequest {
            host_endpoint_id: "a".repeat(64),
            ticket: format!("endpoint{}", "a".repeat(60)),
            game_port: 27015,
            ttl_secs: None,
        }
    }

    #[test]
    fn room_codes_are_valid_and_normalized() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        assert!(is_valid_room_code(&room.code));
        assert_eq!(room.code.len(), 8);
        let with_dashes = format!("{}-{}", &room.code[..4], &room.code[4..]);
        let lookup = store
            .lookup_room(&with_dashes.to_lowercase(), ip(), now)
            .unwrap();
        assert_eq!(lookup.code, room.code);
        assert!(lookup.approval_required);
    }

    #[test]
    fn approval_is_mandatory_before_the_ticket_is_released() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        let join = store.create_join(&room.code, ip(), now).unwrap();

        let pending = store
            .join_status(&join.join_id, &join.join_secret, now)
            .unwrap();
        assert_eq!(pending.status, JoinState::Pending);
        assert!(pending.ticket.is_none());

        let pending = store
            .pending_joins(&room.code, &room.host_token, now)
            .unwrap();
        assert_eq!(pending.joins.len(), 1);
        assert_eq!(pending.joins[0].join_id, join.join_id);

        store
            .decide(&join.join_id, &room.host_token, true, ip(), now)
            .unwrap();
        let approved = store
            .join_status(&join.join_id, &join.join_secret, now)
            .unwrap();
        assert_eq!(approved.status, JoinState::Approved);
        assert_eq!(approved.ticket, Some(request().ticket));
        assert!(
            store
                .pending_joins(&room.code, &room.host_token, now)
                .unwrap()
                .joins
                .is_empty()
        );
    }

    #[test]
    fn wrong_tokens_and_secrets_are_rejected() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        assert_eq!(
            store.renew_room(&room.code, "nope", now),
            Err(StoreError::BadToken)
        );
        assert_eq!(
            store.delete_room(&room.code, "nope", now),
            Err(StoreError::BadToken)
        );
        assert_eq!(
            store.pending_joins(&room.code, "nope", now),
            Err(StoreError::BadToken)
        );
        let join = store.create_join(&room.code, ip(), now).unwrap();
        assert_eq!(
            store.join_status(&join.join_id, "wrong", now),
            Err(StoreError::BadSecret)
        );
        assert_eq!(
            store.decide(&join.join_id, "nope", true, ip(), now),
            Err(StoreError::BadToken)
        );
    }

    #[test]
    fn decisions_are_final_and_denials_release_no_ticket() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        let join = store.create_join(&room.code, ip(), now).unwrap();
        store
            .decide(&join.join_id, &room.host_token, false, ip(), now)
            .unwrap();
        let denied = store
            .join_status(&join.join_id, &join.join_secret, now)
            .unwrap();
        assert_eq!(denied.status, JoinState::Denied);
        assert!(denied.ticket.is_none());
        assert_eq!(
            store.decide(&join.join_id, &room.host_token, true, ip(), now),
            Err(StoreError::AlreadyDecided)
        );
    }

    #[test]
    fn rooms_expire_and_pending_joins_become_expired() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        let join = store.create_join(&room.code, ip(), now).unwrap();
        let later = now + Duration::from_secs(121);
        assert_eq!(
            store.lookup_room(&room.code, ip(), later),
            Err(StoreError::UnknownRoom)
        );
        let status = store
            .join_status(&join.join_id, &join.join_secret, later)
            .unwrap();
        assert_eq!(status.status, JoinState::Expired);
        assert!(status.ticket.is_none());
    }

    #[test]
    fn renewal_extends_and_delete_closes() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        let later = now + Duration::from_secs(100);
        let expires = store
            .renew_room(&room.code, &room.host_token, later)
            .unwrap();
        assert_eq!(expires, 120);
        assert!(store.lookup_room(&room.code, ip(), later).is_ok());
        store
            .delete_room(&room.code, &room.host_token, later)
            .unwrap();
        assert_eq!(
            store.lookup_room(&room.code, ip(), later),
            Err(StoreError::UnknownRoom)
        );
    }

    #[test]
    fn pending_joins_are_bounded() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        store.create_join(&room.code, ip(), now).unwrap();
        store.create_join(&room.code, ip(), now).unwrap();
        assert_eq!(
            store.create_join(&room.code, ip(), now),
            Err(StoreError::RoomFull)
        );
    }

    #[test]
    fn per_ip_rate_limits_apply_per_class() {
        // max_rooms is raised so this test exercises the limiter, not the
        // global room cap (the rooms created here live for 120 s).
        let mut cfg = config();
        cfg.max_rooms = 8;
        let store = SignalStore::new(cfg);
        let now = Instant::now();
        for _ in 0..3 {
            store.create_room(request(), ip(), now).unwrap();
        }
        assert_eq!(
            store.create_room(request(), ip(), now),
            Err(StoreError::RateLimited)
        );
        let other = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 9));
        assert!(store.create_room(request(), other, now).is_ok());
        assert!(
            store
                .create_room(request(), ip(), now + Duration::from_secs(61))
                .is_ok()
        );
    }
    #[test]
    fn an_approval_grant_lapses_after_the_join_ttl() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        let join = store.create_join(&room.code, ip(), now).unwrap();
        store
            .decide(&join.join_id, &room.host_token, true, ip(), now)
            .unwrap();
        let approved = store
            .join_status(&join.join_id, &join.join_secret, now)
            .unwrap();
        assert_eq!(approved.token_expires_in_secs, Some(30));

        // One second past the 30 s grant: the ticket is no longer released.
        // Depending on timing the join is either already swept (`UnknownJoin`)
        // or still visible and explicitly refused (`ApprovalExpired`); both must
        // deny, and neither may leak a ticket.
        let later = now + Duration::from_secs(31);
        let refused = store.join_status(&join.join_id, &join.join_secret, later);
        assert!(
            matches!(
                refused,
                Err(StoreError::ApprovalExpired | StoreError::UnknownJoin)
            ),
            "a lapsed approval must be refused, got {refused:?}"
        );

        // Inside the grant the same join still works, so the refusal above is
        // about expiry and not about the join being broken.
        let inside = store.create_join(&room.code, ip(), now).unwrap();
        store
            .decide(&inside.join_id, &room.host_token, true, ip(), now)
            .unwrap();
        let still_valid = store
            .join_status(
                &inside.join_id,
                &inside.join_secret,
                later - Duration::from_secs(31),
            )
            .unwrap();
        assert!(still_valid.ticket.is_some());
    }

    #[test]
    fn approving_is_rate_limited_per_ip() {
        let mut cfg = config();
        cfg.approve_per_min = 1;
        let store = SignalStore::new(cfg);
        let now = Instant::now();
        let room = store.create_room(request(), ip(), now).unwrap();
        let first = store.create_join(&room.code, ip(), now).unwrap();
        let second = store.create_join(&room.code, ip(), now).unwrap();
        store
            .decide(&first.join_id, &room.host_token, true, ip(), now)
            .unwrap();
        assert_eq!(
            store.decide(&second.join_id, &room.host_token, true, ip(), now),
            Err(StoreError::RateLimited)
        );
        // A different address is unaffected (or a second host on another box).
        let other = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 4));
        assert!(
            store
                .decide(&second.join_id, &room.host_token, true, other, now)
                .is_ok()
        );
    }

    #[test]
    fn waiter_slots_are_bounded_and_released_by_drop() {
        // config() allows 2 waiters.
        let store = SignalStore::new(config());
        let first = store.acquire_waiter().unwrap();
        let second = store.acquire_waiter().unwrap();
        assert!(store.acquire_waiter().is_none());
        assert_eq!(store.metrics().waiters, 2);
        store.note_waiter_refusal();
        drop(first);
        assert_eq!(store.metrics().waiters, 1);
        let third = store.acquire_waiter().unwrap();
        assert_eq!(store.metrics().waiters, 2);
        drop(second);
        drop(third);
        assert_eq!(store.metrics().waiters, 0);
        assert_eq!(store.metrics().waiter_refusals, 1);
    }

    #[test]
    fn metrics_count_rooms_pending_joins_and_rate_limit_hits() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        assert_eq!(store.metrics(), Metrics::default());
        let room = store.create_room(request(), ip(), now).unwrap();
        store.create_join(&room.code, ip(), now).unwrap();
        store.note_rate_limited();
        let metrics = store.metrics();
        assert_eq!(metrics.rooms, 1);
        assert_eq!(metrics.pending_joins, 1);
        assert_eq!(metrics.rate_limited, 1);
    }

    #[test]
    fn requests_are_validated() {
        let store = SignalStore::new(config());
        let now = Instant::now();
        let mut bad = request();
        bad.host_endpoint_id = "xyz".to_owned();
        assert!(matches!(
            store.create_room(bad, ip(), now),
            Err(StoreError::Invalid(_))
        ));
        let mut bad = request();
        bad.ticket = "https://relay.example".to_owned();
        assert!(matches!(
            store.create_room(bad, ip(), now),
            Err(StoreError::Invalid(_))
        ));
        let mut bad = request();
        bad.game_port = 0;
        assert!(matches!(
            store.create_room(bad, ip(), now),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(
            store.lookup_room("SHORT", ip(), now),
            Err(StoreError::BadCode)
        );
    }
}
