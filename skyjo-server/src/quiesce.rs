//! Quiesce barrier for gated deploys (design §8.5, R7-2).
//!
//! Every write to the durable game store (`game_rooms`, `game_actions`,
//! `game_replays`) holds a read permit of [`StoreGate`]. `quiesce` takes the
//! write side, so it returns only after in-flight commits finish; while it is
//! held, new commits are rejected with `paused` instead of blocking. The
//! quiesce is in memory only and auto-releases after its TTL (max 120 s).
//!
//! Timers don't run against players while paused: timeout, disconnect and
//! reap tasks skip their work, and on release every room's clocks are shifted
//! forward by the paused interval and its timers rescheduled.

use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

use crate::AppState;

/// Longest a single quiesce may last before it releases itself.
pub const MAX_QUIESCE_TTL_SECS: u64 = 120;

/// How long clients wait before resending a paused action, at most.
const MAX_RETRY_AFTER_MS: u64 = 1000;

/// A rejected store write: the store is quiesced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paused {
    pub retry_after_ms: u64,
}

struct Held {
    _guard: OwnedRwLockWriteGuard<()>,
    since: Instant,
    until: Instant,
    generation: u64,
}

/// Read/write gate in front of the durable game store.
pub struct StoreGate {
    lock: Arc<RwLock<()>>,
    held: StdMutex<Option<Held>>,
    /// Serializes quiesce/release so concurrent calls don't queue a second writer.
    op: Mutex<u64>,
    unpaused: tokio::sync::Notify,
}

impl Default for StoreGate {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuiesceStatus {
    pub quiesced: bool,
    /// Milliseconds until the quiesce releases itself (0 when not quiesced).
    pub remaining_ms: u64,
}

impl StoreGate {
    pub fn new() -> Self {
        Self {
            lock: Arc::new(RwLock::new(())),
            held: StdMutex::new(None),
            op: Mutex::new(0),
            unpaused: tokio::sync::Notify::new(),
        }
    }

    fn retry_after_ms(&self) -> u64 {
        let remaining = self.status().remaining_ms;
        if remaining == 0 {
            MAX_RETRY_AFTER_MS
        } else {
            remaining.clamp(100, MAX_RETRY_AFTER_MS)
        }
    }

    /// Enter the store for one write. Fails immediately (never waits) while a
    /// quiesce is held or is waiting for in-flight writes to drain.
    pub fn enter(&self) -> Result<OwnedRwLockReadGuard<()>, Paused> {
        self.lock.clone().try_read_owned().map_err(|_| Paused {
            retry_after_ms: self.retry_after_ms(),
        })
    }

    /// True while writes would be rejected.
    pub fn is_paused(&self) -> bool {
        self.lock.try_read().is_err()
    }

    pub fn status(&self) -> QuiesceStatus {
        let held = self.held.lock().unwrap();
        match held.as_ref() {
            Some(h) => QuiesceStatus {
                quiesced: true,
                remaining_ms: h
                    .until
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64,
            },
            None => QuiesceStatus {
                quiesced: false,
                remaining_ms: 0,
            },
        }
    }

    /// Wait until no quiesce is held.
    pub async fn wait_unpaused(&self) {
        loop {
            let notified = self.unpaused.notified();
            if !self.is_paused() {
                return;
            }
            notified.await;
        }
    }

    /// Take the write lock (waiting for in-flight writes), or refresh the TTL
    /// of a quiesce that is already held. Returns the quiesce's generation.
    pub async fn quiesce(&self, ttl: Duration) -> u64 {
        let ttl = ttl.clamp(
            Duration::from_secs(1),
            Duration::from_secs(MAX_QUIESCE_TTL_SECS),
        );
        let mut generation = self.op.lock().await;
        {
            let mut held = self.held.lock().unwrap();
            if let Some(h) = held.as_mut() {
                h.until = Instant::now() + ttl;
                return h.generation;
            }
        }
        let guard = self.lock.clone().write_owned().await;
        *generation += 1;
        let now = Instant::now();
        *self.held.lock().unwrap() = Some(Held {
            _guard: guard,
            since: now,
            until: now + ttl,
            generation: *generation,
        });
        *generation
    }

    /// Release the quiesce (only `generation`'s, when given). Returns how long
    /// writes were paused, or `None` if nothing was released.
    pub async fn release(&self, generation: Option<u64>) -> Option<Duration> {
        let _op = self.op.lock().await;
        let taken = {
            let mut held = self.held.lock().unwrap();
            let matches = held
                .as_ref()
                .is_some_and(|h| generation.is_none_or(|g| g == h.generation));
            if matches { held.take() } else { None }
        };
        let h = taken?;
        let paused = h.since.elapsed();
        drop(h);
        self.unpaused.notify_waiters();
        Some(paused)
    }

    /// When the current quiesce is due to expire, if one is held.
    fn expiry(&self) -> Option<(u64, Instant)> {
        self.held
            .lock()
            .unwrap()
            .as_ref()
            .map(|h| (h.generation, h.until))
    }
}

/// Quiesce the store and arm the TTL auto-release.
pub async fn quiesce(state: &AppState, ttl: Duration) -> QuiesceStatus {
    let gate = state.persistence.gate();
    let generation = gate.quiesce(ttl).await;
    let state = state.clone();
    tokio::spawn(async move {
        // The TTL may be refreshed, so re-check the deadline until it passes.
        loop {
            let Some((g, until)) = state.persistence.gate().expiry() else {
                return;
            };
            if g != generation {
                return;
            }
            if Instant::now() >= until {
                break;
            }
            tokio::time::sleep_until(until.into()).await;
        }
        if release_generation(&state, Some(generation)).await.is_some() {
            tracing::warn!("Quiesce TTL expired; released automatically");
        }
    });
    gate.status()
}

/// Release the store and credit the paused interval to every room.
pub async fn release(state: &AppState) -> Option<Duration> {
    release_generation(state, None).await
}

async fn release_generation(state: &AppState, generation: Option<u64>) -> Option<Duration> {
    let paused = state.persistence.gate().release(generation).await?;
    tracing::info!(paused_ms = paused.as_millis() as u64, "Store released");
    credit_rooms(state, paused).await;
    Some(paused)
}

/// Shift every room's clocks forward by `paused` and restart its timers.
async fn credit_rooms(state: &AppState, paused: Duration) {
    let rooms: Vec<_> = state
        .lobby
        .rooms
        .iter()
        .map(|e| e.value().clone())
        .collect();
    for room in rooms {
        let (disconnect_delays, human_turn) = {
            let mut guard = room.lock().await;
            guard.credit_pause(paused);
            (
                guard.disconnect_check_delays(),
                guard.phase == crate::room::RoomPhase::InGame && !guard.is_current_player_bot(),
            )
        };
        for delay in disconnect_delays {
            crate::ws::schedule_disconnect_check(room.clone(), state.clone(), delay);
        }
        // Bot loops wait out the quiesce themselves; only turn timers that
        // skipped while paused need restarting.
        if human_turn {
            crate::ws::schedule_turn_timeout_with_persistence(
                room,
                Some(state.persistence.clone()),
            );
        }
    }
}

#[derive(Deserialize)]
pub struct QuiesceRequest {
    #[serde(default)]
    pub ttl_secs: Option<u64>,
}

async fn post_quiesce(
    State(state): State<AppState>,
    body: Option<Json<QuiesceRequest>>,
) -> Response {
    let ttl_secs = body
        .and_then(|Json(b)| b.ttl_secs)
        .unwrap_or(MAX_QUIESCE_TTL_SECS);
    if ttl_secs == 0 || ttl_secs > MAX_QUIESCE_TTL_SECS {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": format!("ttl_secs must be between 1 and {MAX_QUIESCE_TTL_SECS}")
            })),
        )
            .into_response();
    }
    let status = quiesce(&state, Duration::from_secs(ttl_secs)).await;
    tracing::warn!(ttl_secs, "Store quiesced");
    Json(status).into_response()
}

async fn post_release(State(state): State<AppState>) -> Response {
    let paused = release(&state).await;
    Json(serde_json::json!({
        "released": paused.is_some(),
        "paused_ms": paused.map(|d| d.as_millis() as u64),
    }))
    .into_response()
}

async fn get_status(State(state): State<AppState>) -> Json<serde_json::Value> {
    let status = state.persistence.gate().status();
    Json(serde_json::json!({
        "quiesced": status.quiesced,
        "remaining_ms": status.remaining_ms,
        "draining": state.persistence.is_draining(),
    }))
}

#[derive(Deserialize)]
pub struct DrainRequest {
    pub on: bool,
}

/// `game-admin drain on|off` (design §8.5 step 7): stop or resume starting new
/// games. Games in progress are unaffected.
async fn post_drain(State(state): State<AppState>, Json(req): Json<DrainRequest>) -> Response {
    state.persistence.set_draining(req.on);
    tracing::warn!(draining = req.on, "Drain changed");
    // Shared accounts: also stop/resume matchmaking new games account-side
    // (best effort; the local drain flag is authoritative for this server).
    let accepting_new = match state.persistence.accounts() {
        None => serde_json::Value::Null,
        Some(accounts) => match accounts.client().set_accepting_new(!req.on).await {
            Ok(()) => serde_json::json!(!req.on),
            Err(e) => {
                tracing::warn!("set_accepting_new failed: {e}");
                serde_json::json!({ "error": e.to_string() })
            }
        },
    };
    Json(serde_json::json!({ "draining": req.on, "accepting_new": accepting_new })).into_response()
}

/// Routes for the container-local admin listener (bind it to 127.0.0.1 only).
pub fn admin_router(state: AppState) -> Router {
    Router::new()
        .route("/admin/quiesce", post(post_quiesce))
        .route("/admin/release", post(post_release))
        .route("/admin/drain", post(post_drain))
        .route("/admin/status", get(get_status))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writes_are_rejected_while_quiesced_and_resume_after_release() {
        let gate = StoreGate::new();
        assert!(gate.enter().is_ok());
        gate.quiesce(Duration::from_secs(30)).await;
        let err = gate.enter().unwrap_err();
        assert!(err.retry_after_ms > 0 && err.retry_after_ms <= MAX_RETRY_AFTER_MS);
        assert!(gate.is_paused());
        assert!(gate.status().quiesced);

        let paused = gate.release(None).await.unwrap();
        assert!(paused < Duration::from_secs(5));
        assert!(gate.enter().is_ok());
        assert!(!gate.is_paused());
        assert!(gate.release(None).await.is_none());
    }

    #[tokio::test]
    async fn quiesce_waits_for_in_flight_write() {
        let gate = Arc::new(StoreGate::new());
        let in_flight = gate.enter().unwrap();

        let g = gate.clone();
        let q = tokio::spawn(async move { g.quiesce(Duration::from_secs(30)).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !q.is_finished(),
            "quiesce must wait for the in-flight commit"
        );
        // A new write arriving while quiesce waits is already rejected.
        assert!(gate.enter().is_err());

        drop(in_flight);
        tokio::time::timeout(Duration::from_secs(2), q)
            .await
            .unwrap()
            .unwrap();
        assert!(gate.status().quiesced);
    }

    #[tokio::test]
    async fn requiesce_refreshes_instead_of_deadlocking() {
        let gate = StoreGate::new();
        let g1 = gate.quiesce(Duration::from_secs(1)).await;
        let g2 = tokio::time::timeout(
            Duration::from_secs(1),
            gate.quiesce(Duration::from_secs(60)),
        )
        .await
        .unwrap();
        assert_eq!(g1, g2);
        assert!(gate.status().remaining_ms > 30_000);
        // A stale generation can't release a newer quiesce.
        assert!(gate.release(Some(g1 + 1)).await.is_none());
        assert!(gate.release(Some(g1)).await.is_some());
    }

    #[tokio::test]
    async fn ttl_is_capped() {
        let gate = StoreGate::new();
        gate.quiesce(Duration::from_secs(10_000)).await;
        assert!(gate.status().remaining_ms <= MAX_QUIESCE_TTL_SECS * 1000);
    }

    #[tokio::test]
    async fn wait_unpaused_wakes_on_release() {
        let gate = Arc::new(StoreGate::new());
        gate.quiesce(Duration::from_secs(30)).await;
        let g = gate.clone();
        let waiter = tokio::spawn(async move { g.wait_unpaused().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished());
        gate.release(None).await;
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap();
    }
}
