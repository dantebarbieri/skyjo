//! The durable log of each game, its replay bundle, and the ledger entries that go with them.

use uuid::Uuid;

use super::history::stage_history;
use super::{Persistence, PersistenceError};

/// A finished game's stored bundle (compressed) and its own record of the seats.
pub struct FinishedGame {
    pub bundle: Vec<u8>,
    pub seats: Vec<crate::resume::SeatRecord>,
    /// The names in the game, by seat.
    pub player_names: Vec<String>,
    /// The person's name was typed on their device, so it may be anyone's.
    pub typed_name: bool,
}

/// What the final commit of a game carries besides its last actions.
pub struct FinalCommit<'a> {
    /// The encoded replay bundle; `None` if it could not be built.
    pub bundle: Option<&'a [u8]>,
    pub final_scores: &'a [i32],
    pub rounds: usize,
    pub moves: u64,
    /// A ledger match is open: stage its result.
    pub ledger: bool,
    /// Report history for these seats and configuration.
    pub history: Option<(
        &'a [crate::resume::SeatRecord],
        &'a crate::resume::GameRoomConfig,
    )>,
}

impl Persistence {
    /// Register a newly started game. Must commit before the start is broadcast.
    pub async fn create_game_room(
        &self,
        local_ref: Uuid,
        room_code: &str,
        seats: &[crate::resume::SeatRecord],
        config: &crate::resume::GameRoomConfig,
    ) -> Result<(), PersistenceError> {
        self.check_not_draining()?;
        let _permit = self.gate.enter()?;
        sqlx::query(
            "INSERT INTO game_rooms (local_ref, room_code, seats, config, rules_rev, engine_build)
             VALUES ($1, $2, $3::jsonb, $4::jsonb, $5, $6)",
        )
        .bind(local_ref)
        .bind(room_code)
        .bind(serde_json::to_string(seats)?)
        .bind(serde_json::to_string(config)?)
        .bind(skyjo_core::RULES_REV as i32)
        .bind(crate::resume::ENGINE_BUILD)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Append actions to a game's log in one transaction. When `finished_bundle`
    /// is set, the same transaction stores the replay bundle and marks the game
    /// finished.
    pub async fn commit_game_actions(
        &self,
        local_ref: Uuid,
        actions: &[crate::resume::LoggedAction],
        finished_bundle: Option<&[u8]>,
    ) -> Result<(), PersistenceError> {
        let _permit = self.gate.enter()?;
        let mut tx = self.pool.begin().await?;
        for a in actions {
            sqlx::query(
                "INSERT INTO game_actions (local_ref, idx, actor_seat, action, state_hash)
                 VALUES ($1, $2, $3, $4::jsonb, $5)",
            )
            .bind(local_ref)
            .bind(a.idx as i32)
            .bind(a.actor_seat.map(|s| s as i32))
            .bind(serde_json::to_string(&a.action)?)
            .bind(&a.state_hash)
            .execute(&mut *tx)
            .await?;
        }
        if let Some(bundle) = finished_bundle {
            sqlx::query(
                "INSERT INTO game_replays (local_ref, replay_format, rules_rev, engine_build, bundle)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (local_ref) DO NOTHING",
            )
            .bind(local_ref)
            .bind(crate::resume::REPLAY_FORMAT as i32)
            .bind(skyjo_core::RULES_REV as i32)
            .bind(crate::resume::ENGINE_BUILD)
            .bind(bundle)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE game_rooms SET status = 'finished', updated_at = NOW() WHERE local_ref = $1",
            )
            .bind(local_ref)
            .execute(&mut *tx)
            .await?;
        } else if !actions.is_empty() {
            sqlx::query("UPDATE game_rooms SET updated_at = NOW() WHERE local_ref = $1")
                .bind(local_ref)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Like [`Self::create_game_room`], but opens the accounts ledger match in
    /// the same transaction (§8.3: the room record and the ledger open commit
    /// together or not at all).
    pub async fn create_game_room_with_ledger(
        &self,
        local_ref: Uuid,
        room_code: &str,
        seats: &[crate::resume::SeatRecord],
        config: &crate::resume::GameRoomConfig,
        open: game_accounts::OpenMatch,
    ) -> Result<(), PersistenceError> {
        let accounts = self
            .accounts()
            .ok_or_else(|| PersistenceError::Accounts("accounts are not enabled".into()))?;
        self.check_not_draining()?;
        let _permit = self.gate.enter()?;
        let mut tx = accounts.client().store().begin().await?;
        sqlx08::query(
            "INSERT INTO public.game_rooms (local_ref, room_code, seats, config, rules_rev, engine_build)
             VALUES ($1::uuid, $2, $3::jsonb, $4::jsonb, $5, $6)",
        )
        .bind(local_ref.to_string())
        .bind(room_code)
        .bind(serde_json::to_string(seats)?)
        .bind(serde_json::to_string(config)?)
        .bind(skyjo_core::RULES_REV as i32)
        .bind(crate::resume::ENGINE_BUILD)
        .execute(tx.connection())
        .await?;
        let _staged = accounts.client().open_match(&mut tx, open).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The accounts-store final commit: the last actions, the replay bundle
    /// and finished status (when `bundle` is set), the ledger result (when a
    /// ledger match is open) and the history report (when eligible) commit in
    /// one transaction. A history staging failure is logged and rolled back to
    /// a savepoint; it never fails the commit.
    pub async fn commit_game_actions_with_result(
        &self,
        local_ref: Uuid,
        actions: &[crate::resume::LoggedAction],
        fin: FinalCommit<'_>,
    ) -> Result<(), PersistenceError> {
        let accounts = self
            .accounts()
            .ok_or_else(|| PersistenceError::Accounts("accounts are not enabled".into()))?;
        let _permit = self.gate.enter()?;
        let ledger = accounts.client().store().ledger(local_ref).await?;
        let forfeits = ledger
            .as_ref()
            .map(crate::accounts::forfeits)
            .unwrap_or_default();
        let mut tx = accounts.client().store().begin().await?;
        let id = local_ref.to_string();
        for a in actions {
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
        let now = game_accounts::client::unix_now();
        let mut started_at: Option<i64> = None;
        if let Some(bundle) = fin.bundle {
            sqlx08::query(
                "INSERT INTO public.game_replays (local_ref, replay_format, rules_rev, engine_build, bundle)
                 VALUES ($1::uuid, $2, $3, $4, $5)
                 ON CONFLICT (local_ref) DO NOTHING",
            )
            .bind(&id)
            .bind(crate::resume::REPLAY_FORMAT as i32)
            .bind(skyjo_core::RULES_REV as i32)
            .bind(crate::resume::ENGINE_BUILD)
            .bind(bundle.to_vec())
            .execute(tx.connection())
            .await?;
            started_at = sqlx08::query_scalar(
                "UPDATE public.game_rooms SET status = 'finished', updated_at = NOW()
                 WHERE local_ref = $1::uuid
                 RETURNING EXTRACT(EPOCH FROM created_at)::bigint",
            )
            .bind(&id)
            .fetch_optional(&mut *tx.connection())
            .await?;
            if fin.ledger {
                let duration = started_at.map(|s| (now - s).max(0) as u64).unwrap_or(0);
                let result =
                    crate::accounts::match_result(fin.final_scores, &forfeits, fin.moves, duration);
                let _staged = accounts
                    .client()
                    .report_result(&mut tx, local_ref, result)
                    .await?;
            }
        } else if !actions.is_empty() {
            started_at = sqlx08::query_scalar(
                "UPDATE public.game_rooms SET updated_at = NOW() WHERE local_ref = $1::uuid
                 RETURNING EXTRACT(EPOCH FROM created_at)::bigint",
            )
            .bind(&id)
            .fetch_optional(&mut *tx.connection())
            .await?;
        }
        if let Some((seats, config)) = fin.history {
            let report = crate::accounts::build_history(crate::accounts::HistoryGame {
                seats,
                config,
                outcome: crate::accounts::HistoryOutcome::Completed {
                    final_scores: fin.final_scores.to_vec(),
                    rounds: fin.rounds,
                },
                forfeits: &forfeits,
                started_at,
                ended_at: now,
                moves: fin.moves,
                replay: match fin.bundle {
                    Some(bytes) => crate::accounts::replay_ref(bytes, now),
                    None => game_accounts::ReplayRef::unavailable(),
                },
            });
            stage_history(accounts, &mut tx, local_ref, &report).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Accounts bound to a game's human seats (replay access control). Empty
    /// for unknown games and games whose humans were all anonymous.
    pub async fn human_seat_accounts(
        &self,
        local_ref: Uuid,
    ) -> Result<Vec<Uuid>, PersistenceError> {
        Ok(crate::accounts::human_accounts(
            &self.game_seats(local_ref).await?,
        ))
    }

    /// The seats a room game started with. Empty for unknown games.
    pub(super) async fn game_seats(
        &self,
        local_ref: Uuid,
    ) -> Result<Vec<crate::resume::SeatRecord>, PersistenceError> {
        let mut seats = self.seats_of(&[local_ref]).await?;
        Ok(seats.remove(&local_ref).unwrap_or_default())
    }

    pub(super) async fn seats_of(
        &self,
        local_refs: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, Vec<crate::resume::SeatRecord>>, PersistenceError>
    {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT local_ref, seats::text FROM game_rooms WHERE local_ref = ANY($1)",
        )
        .bind(local_refs)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, seats)| Ok((id, serde_json::from_str(&seats)?)))
            .collect()
    }

    /// Record a rated seat's disconnect forfeit in the ledger (§9.3).
    /// Idempotent per seat: a forfeit, once recorded, stands.
    pub async fn record_forfeit(
        &self,
        local_ref: Uuid,
        seat: usize,
        at: i64,
    ) -> Result<(), PersistenceError> {
        let accounts = self
            .accounts()
            .ok_or_else(|| PersistenceError::Accounts("accounts are not enabled".into()))?;
        let _permit = self.gate.enter()?;
        let seat = u16::try_from(seat)
            .map_err(|_| PersistenceError::Accounts("seat out of range".into()))?;
        let entry = accounts.client().store().ledger(local_ref).await?;
        if entry
            .as_ref()
            .is_some_and(|e| e.outcomes.iter().any(|o| o.item.seat == seat))
        {
            return Ok(());
        }
        let mut tx = accounts.client().store().begin().await?;
        let _staged = accounts
            .client()
            .seat_outcome(
                &mut tx,
                local_ref,
                game_accounts::SeatOutcome {
                    seat,
                    kind: game_accounts::OutcomeKind::Disconnect,
                    place: None,
                    at,
                },
            )
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Set a game room's status (`abandoned`, `unrecoverable`, ...). Only
    /// `active` rooms change, so a finished game stays finished.
    pub async fn set_game_room_status(
        &self,
        local_ref: Uuid,
        status: &str,
    ) -> Result<(), PersistenceError> {
        sqlx::query(
            "UPDATE game_rooms SET status = $2, updated_at = NOW()
             WHERE local_ref = $1 AND status = 'active'",
        )
        .bind(local_ref)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Load every `active` room with its full action log, oldest first.
    ///
    /// Rows that cannot be decoded are returned as errors keyed by `local_ref`
    /// so the caller can mark them unrecoverable.
    #[allow(clippy::type_complexity)]
    pub async fn load_active_game_rooms(
        &self,
    ) -> Result<Vec<Result<crate::resume::ActiveGameRoom, (Uuid, String)>>, PersistenceError> {
        self.load_game_rooms("active", false, None).await
    }

    /// Finished rooms that have no stored replay bundle, with their logs.
    #[allow(clippy::type_complexity)]
    pub async fn load_finished_rooms_without_bundle(
        &self,
    ) -> Result<Vec<Result<crate::resume::ActiveGameRoom, (Uuid, String)>>, PersistenceError> {
        self.load_game_rooms("finished", true, None).await
    }

    /// One finished room with its full action log.
    pub async fn load_game_room(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<Result<crate::resume::ActiveGameRoom, (Uuid, String)>>, PersistenceError>
    {
        let rooms = self.load_game_rooms("finished", false, Some(local_ref));
        Ok(rooms.await?.pop())
    }

    /// Whether the durable game log tables (migration 006) exist. A store
    /// opened read-only is not migrated, so a pre-006 production store has
    /// none of them.
    pub async fn has_durable_log(&self) -> Result<bool, PersistenceError> {
        Ok(sqlx::query_scalar(
            "SELECT to_regclass('game_rooms') IS NOT NULL
                AND to_regclass('game_actions') IS NOT NULL
                AND to_regclass('game_replays') IS NOT NULL",
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// `local_ref`s of every stored replay bundle, oldest first.
    pub async fn list_replay_bundles(&self) -> Result<Vec<Uuid>, PersistenceError> {
        Ok(
            sqlx::query_scalar(
                "SELECT local_ref FROM game_replays ORDER BY finished_at, local_ref",
            )
            .fetch_all(&self.pool)
            .await?,
        )
    }

    /// A stored replay bundle as JSON bytes, whatever the room's status.
    pub async fn load_stored_bundle(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<Vec<u8>>, PersistenceError> {
        let row: Option<(Vec<u8>,)> =
            sqlx::query_as("SELECT bundle FROM game_replays WHERE local_ref = $1")
                .bind(local_ref)
                .fetch_optional(&self.pool)
                .await?;
        match row {
            Some((bytes,)) => Ok(Some(crate::resume::decode_bundle_json(&bytes)?)),
            None => Ok(None),
        }
    }

    #[allow(clippy::type_complexity)]
    async fn load_game_rooms(
        &self,
        status: &str,
        without_bundle: bool,
        only: Option<Uuid>,
    ) -> Result<Vec<Result<crate::resume::ActiveGameRoom, (Uuid, String)>>, PersistenceError> {
        let rooms: Vec<(Uuid, String, String, String, i32, String)> = sqlx::query_as(
            "SELECT g.local_ref, g.room_code, g.seats::text, g.config::text, g.rules_rev, g.engine_build
             FROM game_rooms g
             WHERE g.status = $1
               AND (NOT $2 OR NOT EXISTS (SELECT 1 FROM game_replays r WHERE r.local_ref = g.local_ref))
               AND ($3::uuid IS NULL OR g.local_ref = $3)
             ORDER BY g.created_at",
        )
        .bind(status)
        .bind(without_bundle)
        .bind(only)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rooms.len());
        for (local_ref, room_code, seats, config, rules_rev, engine_build) in rooms {
            let rows: Vec<(i32, Option<i32>, String, Vec<u8>)> = sqlx::query_as(
                "SELECT idx, actor_seat, action::text, state_hash FROM game_actions
                 WHERE local_ref = $1 ORDER BY idx",
            )
            .bind(local_ref)
            .fetch_all(&self.pool)
            .await?;

            let decoded = (|| -> Result<crate::resume::ActiveGameRoom, String> {
                let seats = serde_json::from_str(&seats).map_err(|e| format!("seats: {e}"))?;
                let config = serde_json::from_str(&config).map_err(|e| format!("config: {e}"))?;
                let actions = rows
                    .into_iter()
                    .map(|(idx, actor_seat, action, state_hash)| {
                        Ok(crate::resume::LoggedAction {
                            idx: u64::try_from(idx).map_err(|_| format!("negative idx {idx}"))?,
                            actor_seat: actor_seat.map(|s| s as usize),
                            action: serde_json::from_str(&action)
                                .map_err(|e| format!("action {idx}: {e}"))?,
                            state_hash,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(crate::resume::ActiveGameRoom {
                    local_ref,
                    room_code,
                    seats,
                    config,
                    rules_rev: rules_rev as u32,
                    engine_build,
                    actions,
                })
            })();
            out.push(decoded.map_err(|e| (local_ref, e)));
        }
        Ok(out)
    }

    /// A finished game with its stored bundle and who played it. `None` while
    /// it is in progress and for unknown games.
    pub async fn finished_game(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<FinishedGame>, PersistenceError> {
        let row: Option<(Vec<u8>, String, String, Option<String>)> = sqlx::query_as(
            "SELECT r.bundle, g.seats::text, (g.config->'player_names')::text, (g.config->'local')::text
             FROM game_replays r
             JOIN game_rooms g ON g.local_ref = r.local_ref
             WHERE r.local_ref = $1 AND g.status = 'finished'",
        )
        .bind(local_ref)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|(bundle, seats, player_names, local)| {
            let local: Option<crate::local_history::LocalGameInfo> =
                serde_json::from_str(local.as_deref().unwrap_or("null"))?;
            Ok(FinishedGame {
                typed_name: local.is_some_and(|l| !l.account_name),
                bundle,
                seats: serde_json::from_str(&seats)?,
                player_names: serde_json::from_str(&player_names)?,
            })
        })
        .transpose()
    }

    /// Load a finished game's replay bundle as JSON bytes. Returns `None` while
    /// the game is still in progress (full histories are only served after a
    /// game ends).
    pub async fn load_replay_bundle(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<Vec<u8>>, PersistenceError> {
        let row: Option<(Vec<u8>,)> = sqlx::query_as(
            "SELECT r.bundle FROM game_replays r
             JOIN game_rooms g ON g.local_ref = r.local_ref
             WHERE r.local_ref = $1 AND g.status = 'finished'",
        )
        .bind(local_ref)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some((bytes,)) => Ok(Some(crate::resume::decode_bundle_json(&bytes)?)),
            None => Ok(None),
        }
    }
}
