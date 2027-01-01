//! Reports for the history in Accounts, and games played in the browser.

use uuid::Uuid;

use super::{Persistence, PersistenceError};

/// Stage a history report inside `tx` behind a savepoint, so a rejected
/// report is logged without failing the game's commit.
pub(super) async fn stage_history(
    accounts: &crate::accounts::Accounts,
    tx: &mut game_accounts::StoreTx<'_>,
    local_ref: Uuid,
    report: &game_accounts::HistoryReport,
) -> Result<(), PersistenceError> {
    sqlx08::query("SAVEPOINT history_report")
        .execute(tx.connection())
        .await?;
    match accounts
        .client()
        .report_history(tx, local_ref, report)
        .await
    {
        Ok(_) => {
            sqlx08::query("RELEASE SAVEPOINT history_report")
                .execute(tx.connection())
                .await?;
        }
        Err(e) => {
            tracing::error!(%local_ref, "history report not staged: {e}");
            sqlx08::query("ROLLBACK TO SAVEPOINT history_report")
                .execute(tx.connection())
                .await?;
        }
    }
    Ok(())
}

impl Persistence {
    /// Report an abandoned game's history (room reaped or unrecoverable),
    /// reading its seats and log from the durable record. Errors are logged.
    pub async fn report_abandoned_history(&self, local_ref: Uuid) {
        if let Err(e) = self.try_report_abandoned_history(local_ref).await {
            tracing::error!(%local_ref, "history report for abandoned game failed: {e}");
        }
    }

    async fn try_report_abandoned_history(&self, local_ref: Uuid) -> Result<(), PersistenceError> {
        let Some(accounts) = self.accounts() else {
            return Ok(());
        };
        let row: Option<(String, String, i64)> = sqlx::query_as(
            "SELECT seats::text, config::text, EXTRACT(EPOCH FROM created_at)::bigint
             FROM game_rooms WHERE local_ref = $1 AND status IN ('abandoned', 'unrecoverable')",
        )
        .bind(local_ref)
        .fetch_optional(&self.pool)
        .await?;
        let Some((seats, config, created_at)) = row else {
            return Ok(());
        };
        let seats: Vec<crate::resume::SeatRecord> = serde_json::from_str(&seats)?;
        let config: crate::resume::GameRoomConfig = serde_json::from_str(&config)?;
        let actors: Vec<(Option<i32>,)> =
            sqlx::query_as("SELECT actor_seat FROM game_actions WHERE local_ref = $1")
                .bind(local_ref)
                .fetch_all(&self.pool)
                .await?;
        let eligible = crate::accounts::history_eligible(
            &seats,
            actors.iter().map(|(a,)| a.map(|s| s as usize)),
        );
        if !eligible {
            return Ok(());
        }
        let forfeits = accounts
            .client()
            .store()
            .ledger(local_ref)
            .await?
            .map(|entry| crate::accounts::forfeits(&entry))
            .unwrap_or_default();
        let report = crate::accounts::build_history(crate::accounts::HistoryGame {
            seats: &seats,
            config: &config,
            outcome: crate::accounts::HistoryOutcome::Abandoned,
            forfeits: &forfeits,
            started_at: Some(created_at),
            ended_at: game_accounts::client::unix_now(),
            moves: actors.len() as u64,
            replay: game_accounts::ReplayRef::unavailable(),
        });
        let _permit = self.gate.enter()?;
        let mut tx = accounts.client().store().begin().await?;
        stage_history(accounts, &mut tx, local_ref, &report).await?;
        tx.commit().await?;
        Ok(())
    }

    /// For a browser-played game already stored under `local_ref`, its body
    /// hash (`Some(None)` when the row is not a local game).
    pub async fn local_game_hash(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<Option<String>>, PersistenceError> {
        let row: Option<(Option<String>,)> = sqlx::query_as(
            "SELECT config->'local'->>'body_sha256' FROM game_rooms WHERE local_ref = $1",
        )
        .bind(local_ref)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(hash,)| hash))
    }

    /// Store a verified browser-played game like a finished server game (room,
    /// actions, replay bundle) and stage its history report, in one
    /// accounts-store transaction.
    pub async fn store_local_game(
        &self,
        local_ref: Uuid,
        seats: &[crate::resume::SeatRecord],
        game: &crate::local_history::VerifiedGame,
        started_at: i64,
        ended_at: i64,
    ) -> Result<crate::local_history::StoreOutcome, PersistenceError> {
        let accounts = self
            .accounts()
            .ok_or_else(|| PersistenceError::Accounts("accounts are not enabled".into()))?;
        let bundle = crate::resume::build_replay_bundle(
            &game.config,
            seats,
            skyjo_core::RULES_REV,
            &game.actions,
        )
        .map_err(|e| PersistenceError::Accounts(e.to_string()))?;
        let stored = crate::resume::encode_bundle(&bundle)
            .map_err(|e| PersistenceError::Accounts(e.to_string()))?;
        let mut report = crate::accounts::build_history(crate::accounts::HistoryGame {
            seats,
            config: &game.config,
            outcome: crate::accounts::HistoryOutcome::Completed {
                final_scores: game.final_scores.clone(),
                rounds: game.rounds,
            },
            forfeits: &[],
            started_at: Some(started_at),
            ended_at,
            moves: game.actions.len() as u64,
            replay: crate::accounts::replay_ref(&stored, ended_at),
        });
        report.facets.insert("mode".into(), "local".into());

        self.check_not_draining()?;
        let _permit = self.gate.enter()?;
        let mut tx = accounts.client().store().begin().await?;
        let id = local_ref.to_string();
        let inserted: Option<String> = sqlx08::query_scalar(
            "INSERT INTO public.game_rooms
                (local_ref, room_code, seats, config, rules_rev, engine_build, status, created_at, updated_at)
             VALUES ($1::uuid, $2, $3::jsonb, $4::jsonb, $5, $6, 'finished', to_timestamp($7), to_timestamp($8))
             ON CONFLICT (local_ref) DO NOTHING
             RETURNING local_ref::text",
        )
        .bind(&id)
        .bind(crate::local_history::LOCAL_ROOM_CODE)
        .bind(serde_json::to_string(seats)?)
        .bind(serde_json::to_string(&game.config)?)
        .bind(skyjo_core::RULES_REV as i32)
        .bind(crate::resume::ENGINE_BUILD)
        .bind(started_at as f64)
        .bind(ended_at as f64)
        .fetch_optional(&mut *tx.connection())
        .await?;
        if inserted.is_none() {
            drop(tx);
            let hash = self.local_game_hash(local_ref).await?.flatten();
            return Ok(crate::local_history::StoreOutcome::Exists(hash));
        }
        for a in &game.actions {
            sqlx08::query(
                "INSERT INTO public.game_actions (local_ref, idx, actor_seat, action, state_hash)
                 VALUES ($1::uuid, $2, $3, $4::jsonb, $5)",
            )
            .bind(&id)
            .bind(a.idx as i32)
            .bind(a.actor_seat.map(|s| s as i32))
            .bind(serde_json::to_string(&a.action)?)
            .bind(a.state_hash.clone())
            .execute(tx.connection())
            .await?;
        }
        sqlx08::query(
            "INSERT INTO public.game_replays (local_ref, replay_format, rules_rev, engine_build, bundle)
             VALUES ($1::uuid, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(crate::resume::REPLAY_FORMAT as i32)
        .bind(skyjo_core::RULES_REV as i32)
        .bind(crate::resume::ENGINE_BUILD)
        .bind(stored)
        .execute(tx.connection())
        .await?;
        // Unlike a room's final commit, the report is the point of storing
        // a local game: a rejected report fails the whole submission.
        let _staged = accounts
            .client()
            .report_history(&mut tx, local_ref, &report)
            .await?;
        tx.commit().await?;
        Ok(crate::local_history::StoreOutcome::Stored)
    }
}
