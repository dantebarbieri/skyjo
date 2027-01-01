mod game_log;
mod games;
mod history;
mod leaderboard;
mod score_sheets;
mod snapshots;

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

pub use game_log::{FinalCommit, FinishedGame};
pub use games::{ColumnClearRow, RoundTurnRow};
pub use leaderboard::{GameListParams, GameListResponse, GameSummary};
pub use score_sheets::{GameDetail, GamePlayerSummary, RoundDetail, RoundScoreDetail, Viewer};

#[derive(Debug)]
pub enum PersistenceError {
    Sqlx(sqlx::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    NotFound(String),
    /// The shared-accounts ledger store failed.
    Accounts(String),
    /// The store is quiesced for a deploy; retry after the given delay.
    Paused(crate::quiesce::Paused),
    /// `game-admin drain on`: no new games start until the drain is lifted.
    Draining,
}

impl std::fmt::Display for PersistenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Paused(p) => write!(f, "paused, retry after {} ms", p.retry_after_ms),
            Self::Draining => write!(f, "draining: new games are not accepted"),
            Self::Sqlx(e) => write!(f, "database error: {e}"),
            Self::Io(e) => write!(f, "IO error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Accounts(e) => write!(f, "accounts ledger error: {e}"),
        }
    }
}

impl std::error::Error for PersistenceError {}

impl From<sqlx::Error> for PersistenceError {
    fn from(e: sqlx::Error) -> Self {
        Self::Sqlx(e)
    }
}
impl From<game_accounts::RecordError> for PersistenceError {
    fn from(e: game_accounts::RecordError) -> Self {
        Self::Accounts(e.to_string())
    }
}
impl From<sqlx08::Error> for PersistenceError {
    fn from(e: sqlx08::Error) -> Self {
        Self::Accounts(e.to_string())
    }
}
impl From<std::io::Error> for PersistenceError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for PersistenceError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

/// Every migration, in order.
const MIGRATIONS: &[(&str, &str)] = &[
    (
        "001_initial",
        include_str!("../../migrations/001_initial.sql"),
    ),
    (
        "002_users_auth",
        include_str!("../../migrations/002_users_auth.sql"),
    ),
    (
        "003_leaderboard",
        include_str!("../../migrations/003_leaderboard.sql"),
    ),
    (
        "004_snapshot_normalization",
        include_str!("../../migrations/004_snapshot_normalization.sql"),
    ),
    (
        "005_fix_num_rounds",
        include_str!("../../migrations/005_fix_num_rounds.sql"),
    ),
    (
        "006_resume",
        include_str!("../../migrations/006_resume.sql"),
    ),
    (
        "007_accounts",
        include_str!("../../migrations/007_accounts.sql"),
    ),
    (
        "008_party_links",
        include_str!("../../migrations/008_party_links.sql"),
    ),
    (
        "009_public_game_ids",
        include_str!("../../migrations/009_public_game_ids.sql"),
    ),
    (
        "010_visitor_bans",
        include_str!("../../migrations/010_visitor_bans.sql"),
    ),
];

/// Persistent storage layer backed by PostgreSQL.
#[derive(Clone)]
pub struct Persistence {
    pool: PgPool,
    gate: std::sync::Arc<crate::quiesce::StoreGate>,
    accounts: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<crate::accounts::Accounts>>>,
    draining: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl From<crate::quiesce::Paused> for PersistenceError {
    fn from(p: crate::quiesce::Paused) -> Self {
        Self::Paused(p)
    }
}

impl Persistence {
    /// Connect to PostgreSQL and run migrations.
    pub async fn connect(database_url: &str) -> Result<Self, PersistenceError> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(database_url)
            .await?;

        let persistence = Self {
            pool,
            gate: std::sync::Arc::new(crate::quiesce::StoreGate::new()),
            accounts: Default::default(),
            draining: Default::default(),
        };
        persistence.migrate().await?;
        Ok(persistence)
    }

    /// Open the store read-only, without running migrations. Used by the
    /// offline `game-admin check-compat` / `export-replays` commands, which a
    /// candidate image runs against the live store (design §8.5).
    pub async fn connect_read_only(database_url: &str) -> Result<Self, PersistenceError> {
        use std::str::FromStr;
        let options = sqlx::postgres::PgConnectOptions::from_str(database_url)?
            .options([("default_transaction_read_only", "on")]);
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await?;
        Ok(Self {
            pool,
            gate: std::sync::Arc::new(crate::quiesce::StoreGate::new()),
            accounts: Default::default(),
            draining: Default::default(),
        })
    }

    /// While draining, no new game is registered (design §8.5 step 7). In
    /// memory only: a new container always starts accepting games.
    pub fn set_draining(&self, on: bool) {
        self.draining.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn check_not_draining(&self) -> Result<(), PersistenceError> {
        if self.is_draining() {
            Err(PersistenceError::Draining)
        } else {
            Ok(())
        }
    }

    /// Install the shared-accounts handle (only when accounts are configured).
    pub fn set_accounts(&self, accounts: std::sync::Arc<crate::accounts::Accounts>) {
        let _ = self.accounts.set(accounts);
    }

    /// The shared-accounts handle, if accounts are enabled.
    pub fn accounts(&self) -> Option<&std::sync::Arc<crate::accounts::Accounts>> {
        self.accounts.get()
    }

    /// Get a reference to the connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The quiesce barrier in front of the durable game store.
    pub fn gate(&self) -> &crate::quiesce::StoreGate {
        &self.gate
    }

    /// Run schema migrations.
    async fn migrate(&self) -> Result<(), PersistenceError> {
        // Create a migrations tracking table
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS _migrations (
                name TEXT PRIMARY KEY,
                applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )",
        )
        .execute(&self.pool)
        .await?;

        for &(name, sql) in MIGRATIONS {
            let applied: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM _migrations WHERE name = $1)")
                    .bind(name)
                    .fetch_one(&self.pool)
                    .await?;

            if !applied {
                // Wrap migration + tracking insert in a transaction for atomicity
                let mut tx = self.pool.begin().await?;
                sqlx::raw_sql(sql).execute(&mut *tx).await?;
                sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
                    .bind(name)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                tracing::info!("Applied migration: {name}");
            }
        }

        Ok(())
    }

    /// A shared account's Skyjo role (`skyjo_roles`); `User` when unassigned.
    pub async fn account_role(
        &self,
        account_id: Uuid,
    ) -> Result<crate::auth::PermissionLevel, PersistenceError> {
        let id: Option<i32> =
            sqlx::query_scalar("SELECT permission_level_id FROM skyjo_roles WHERE account_id = $1")
                .bind(account_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(id
            .map(crate::auth::PermissionLevel::from_id)
            .unwrap_or(crate::auth::PermissionLevel::User))
    }

    /// How many of this build's migrations the store has not had yet.
    pub async fn missing_migrations(&self) -> Result<usize, PersistenceError> {
        let applied: Vec<String> = sqlx::query_scalar("SELECT name FROM _migrations")
            .fetch_all(&self.pool)
            .await?;
        let missing = |name: &str| !applied.iter().any(|a| a == name);
        Ok(MIGRATIONS.iter().filter(|(name, _)| missing(name)).count())
    }
}
