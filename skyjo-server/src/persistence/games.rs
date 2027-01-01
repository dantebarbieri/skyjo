//! Finished games in tables, round by round and turn by turn.

use skyjo_core::history::{ColumnClearEvent, GameHistory, RoundHistory, TurnAction, TurnRecord};
use skyjo_core::strategy::DeckDrawAction;
use uuid::Uuid;

use super::{Persistence, PersistenceError};

/// Input row for `save_round_turns`.
#[derive(Debug, Clone)]
pub struct RoundTurnRow {
    pub turn_index: i32,
    pub player_index: i32,
    pub action_kind_id: i32,
    pub drawn_card: Option<i16>,
    pub target_position: Option<i32>,
    pub replaced_card: Option<i16>,
    pub flipped_card: Option<i16>,
    /// Which discard pile was drawn from (only for `drew_discard` actions).
    pub pile_index: Option<i32>,
}

/// Input row for `save_column_clears`.
#[derive(Debug, Clone)]
pub struct ColumnClearRow {
    pub clear_kind_id: i32,
    pub turn_index: Option<i32>,
    pub column_index: i32,
    pub card_value: i16,
    pub player_index: i32,
    pub cards_cleared: i32,
}

#[derive(Debug, sqlx::FromRow)]
struct TurnDbRow {
    turn_index: i32,
    player_index: i32,
    action_kind_id: i32,
    drawn_card: Option<i16>,
    target_position: Option<i32>,
    replaced_card: Option<i16>,
    flipped_card: Option<i16>,
    pile_index: Option<i32>,
}

#[derive(Debug, sqlx::FromRow)]
struct ColumnClearDbRow {
    clear_kind_id: i32,
    turn_index: Option<i32>,
    column_index: i32,
    card_value: i16,
    player_index: i32,
}

/// Map rules name to number of rows per player grid.
/// NOTE: Currently only StandardRules exists (3 rows). When new rule variants
/// are added with different grid dimensions, this function must be updated.
fn num_rows_for_rules(rules_name: &str) -> usize {
    match rules_name {
        "Standard" => 3,
        // Default to 3 for unknown rules
        _ => 3,
    }
}

/// Build initial per-player board state from dealt hands.
/// `boards[player][slot]` = card value (i8). Uses `i16::MIN` as sentinel for cleared.
fn build_initial_boards(dealt_hands: &[Vec<i8>]) -> Vec<Vec<i16>> {
    dealt_hands
        .iter()
        .map(|hand| hand.iter().map(|&c| c as i16).collect())
        .collect()
}

/// Mark a column as cleared in the board state.
fn mark_column_cleared(boards: &mut [Vec<i16>], player: usize, column: usize, num_rows: usize) {
    for row in 0..num_rows {
        let idx = column * num_rows + row;
        if idx < boards[player].len() {
            boards[player][idx] = i16::MIN; // sentinel for cleared
        }
    }
}

/// Apply a turn action to the board state tracker.
fn apply_action_to_boards(action: &TurnAction, player: usize, boards: &mut [Vec<i16>]) {
    match action {
        TurnAction::DrewFromDeck {
            drawn_card, action, ..
        } => match action {
            DeckDrawAction::Keep(pos) => {
                boards[player][*pos] = *drawn_card as i16;
            }
            DeckDrawAction::DiscardAndFlip(_pos) => {
                // Card stays; just revealed (no value change in our tracker)
            }
        },
        TurnAction::DrewFromDiscard {
            drawn_card,
            placement,
            ..
        } => {
            boards[player][*placement] = *drawn_card as i16;
        }
    }
}

/// Decomposed relational columns for a turn action.
struct DecomposedTurn {
    action_kind_id: i32,
    drawn_card: Option<i16>,
    target_position: Option<i32>,
    replaced_card: Option<i16>,
    flipped_card: Option<i16>,
    pile_index: Option<i32>,
}

/// Decompose a TurnAction into the relational columns, updating board state.
fn decompose_turn_action(
    action: &TurnAction,
    player_index: usize,
    boards: &mut [Vec<i16>],
) -> DecomposedTurn {
    match action {
        TurnAction::DrewFromDeck {
            drawn_card,
            action: deck_action,
            displaced_card,
        } => match deck_action {
            DeckDrawAction::Keep(pos) => {
                let replaced = displaced_card.map(|c| c as i16);
                boards[player_index][*pos] = *drawn_card as i16;
                // action_kind_id = 1 = 'drew_deck_kept'
                DecomposedTurn {
                    action_kind_id: 1,
                    drawn_card: Some(*drawn_card as i16),
                    target_position: Some(*pos as i32),
                    replaced_card: replaced,
                    flipped_card: None,
                    pile_index: None,
                }
            }
            DeckDrawAction::DiscardAndFlip(pos) => {
                let flipped = boards[player_index][*pos];
                // action_kind_id = 2 = 'drew_deck_flipped'
                DecomposedTurn {
                    action_kind_id: 2,
                    drawn_card: Some(*drawn_card as i16),
                    target_position: Some(*pos as i32),
                    replaced_card: None,
                    flipped_card: Some(flipped),
                    pile_index: None,
                }
            }
        },
        TurnAction::DrewFromDiscard {
            pile_index,
            drawn_card,
            placement,
            displaced_card,
        } => {
            boards[player_index][*placement] = *drawn_card as i16;
            // action_kind_id = 3 = 'drew_discard'
            DecomposedTurn {
                action_kind_id: 3,
                drawn_card: Some(*drawn_card as i16),
                target_position: Some(*placement as i32),
                replaced_card: Some(*displaced_card as i16),
                flipped_card: None,
                pile_index: Some(*pile_index as i32),
            }
        }
    }
}

/// Reconstruct a TurnAction from database row and board state.
fn reconstruct_turn_action(row: &TurnDbRow, boards: &[Vec<i16>]) -> TurnAction {
    let player = row.player_index as usize;
    match row.action_kind_id {
        // 1 = drew_deck_kept
        1 => TurnAction::DrewFromDeck {
            drawn_card: row.drawn_card.unwrap_or(0) as i8,
            action: DeckDrawAction::Keep(row.target_position.unwrap_or(0) as usize),
            displaced_card: row.replaced_card.map(|c| c as i8),
        },
        // 2 = drew_deck_flipped
        2 => {
            let pos = row.target_position.unwrap_or(0) as usize;
            let _flipped_value = row
                .flipped_card
                .unwrap_or_else(|| boards[player].get(pos).copied().unwrap_or(0));
            TurnAction::DrewFromDeck {
                drawn_card: row.drawn_card.unwrap_or(0) as i8,
                action: DeckDrawAction::DiscardAndFlip(pos),
                displaced_card: None,
            }
        }
        // 3 = drew_discard
        _ => TurnAction::DrewFromDiscard {
            pile_index: row.pile_index.unwrap_or(0) as usize,
            drawn_card: row.drawn_card.unwrap_or(0) as i8,
            placement: row.target_position.unwrap_or(0) as usize,
            displaced_card: row.replaced_card.unwrap_or(0) as i8,
        },
    }
}

impl Persistence {
    /// Insert a new game row with state = in_progress.
    pub async fn save_game(
        &self,
        game_id: Uuid,
        room_code: &str,
        rules_name: &str,
        seed: Option<i64>,
    ) -> Result<(), PersistenceError> {
        sqlx::query(
            "INSERT INTO games (id, room_code, rules_name, seed, game_state_id)
             VALUES ($1, $2, $3, $4, (SELECT id FROM game_states WHERE name = 'in_progress'))",
        )
        .bind(game_id)
        .bind(room_code)
        .bind(rules_name)
        .bind(seed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Insert players for a game.
    /// Each tuple: (player_index, player_name, user_id, strategy_name).
    pub async fn save_game_players(
        &self,
        game_id: Uuid,
        players: &[(usize, &str, Option<Uuid>, Option<&str>)],
    ) -> Result<(), PersistenceError> {
        for &(idx, name, user_id, strategy) in players {
            sqlx::query(
                "INSERT INTO game_players (game_id, player_index, player_name, user_id, strategy_name)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(game_id)
            .bind(idx as i32)
            .bind(name)
            .bind(user_id)
            .bind(strategy)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Insert a game row and its players atomically in a single transaction.
    pub async fn save_game_with_players(
        &self,
        game_id: Uuid,
        room_code: &str,
        rules_name: &str,
        seed: Option<i64>,
        players: &[(usize, &str, Option<Uuid>, Option<&str>)],
    ) -> Result<(), PersistenceError> {
        let mut tx = self.pool.begin().await?;

        sqlx::query(
            "INSERT INTO games (id, room_code, rules_name, seed, game_state_id)
             VALUES ($1, $2, $3, $4, (SELECT id FROM game_states WHERE name = 'in_progress'))",
        )
        .bind(game_id)
        .bind(room_code)
        .bind(rules_name)
        .bind(seed)
        .execute(&mut *tx)
        .await?;

        for &(idx, name, user_id, strategy) in players {
            sqlx::query(
                "INSERT INTO game_players (game_id, player_index, player_name, user_id, strategy_name)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(game_id)
            .bind(idx as i32)
            .bind(name)
            .bind(user_id)
            .bind(strategy)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Bind a game's players to shared accounts (accounts mode only).
    pub async fn set_game_player_accounts(
        &self,
        game_id: Uuid,
        accounts: &[(usize, Uuid)],
    ) -> Result<(), PersistenceError> {
        for &(idx, account_id) in accounts {
            sqlx::query(
                "UPDATE game_players SET account_id = $3 WHERE game_id = $1 AND player_index = $2",
            )
            .bind(game_id)
            .bind(idx as i32)
            .bind(account_id)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Insert a round and its associated initial deck, dealt cards, and setup flips.
    /// Returns the auto-generated round_id.
    ///
    /// `dealt_cards`: (player_index, slot_index, card_value)
    /// `setup_flips`: (player_index, flip_index, slot_index)
    #[allow(clippy::too_many_arguments)]
    pub async fn save_game_round(
        &self,
        game_id: Uuid,
        round_number: i32,
        starting_player: i32,
        going_out_player: Option<i32>,
        truncated: bool,
        initial_deck: &[i8],
        dealt_cards: &[(i32, i32, i8)],
        setup_flips: &[(i32, i32, i32)],
    ) -> Result<i32, PersistenceError> {
        let round_id: i32 = sqlx::query_scalar(
            "INSERT INTO game_rounds (game_id, round_number, starting_player, going_out_player, truncated)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(game_id)
        .bind(round_number)
        .bind(starting_player)
        .bind(going_out_player)
        .bind(truncated)
        .fetch_one(&self.pool)
        .await?;

        // Initial deck order
        for (pos, &card) in initial_deck.iter().enumerate() {
            sqlx::query(
                "INSERT INTO round_initial_deck (round_id, position, card_value)
                 VALUES ($1, $2, $3)",
            )
            .bind(round_id)
            .bind(pos as i32)
            .bind(card as i16)
            .execute(&self.pool)
            .await?;
        }

        // Dealt cards
        for &(player_idx, slot_idx, card_val) in dealt_cards {
            sqlx::query(
                "INSERT INTO round_dealt_cards (round_id, player_index, slot_index, card_value)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(round_id)
            .bind(player_idx)
            .bind(slot_idx)
            .bind(card_val as i16)
            .execute(&self.pool)
            .await?;
        }

        // Setup flips
        for &(player_idx, flip_idx, slot_idx) in setup_flips {
            sqlx::query(
                "INSERT INTO round_setup_flips (round_id, player_index, flip_index, slot_index)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(round_id)
            .bind(player_idx)
            .bind(flip_idx)
            .bind(slot_idx)
            .execute(&self.pool)
            .await?;
        }

        Ok(round_id)
    }

    /// Insert round scores. Each tuple: (player_index, raw_score, adjusted_score).
    pub async fn save_round_scores(
        &self,
        round_id: i32,
        scores: &[(i32, i32, i32)],
    ) -> Result<(), PersistenceError> {
        for &(player_idx, raw, adjusted) in scores {
            sqlx::query(
                "INSERT INTO round_scores (round_id, player_index, raw_score, adjusted_score)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(round_id)
            .bind(player_idx)
            .bind(raw)
            .bind(adjusted)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Insert round turns.
    pub async fn save_round_turns(
        &self,
        round_id: i32,
        turns: &[RoundTurnRow],
    ) -> Result<(), PersistenceError> {
        for t in turns {
            sqlx::query(
                "INSERT INTO round_turns (round_id, turn_index, player_index, action_kind_id,
                    drawn_card, target_position, replaced_card, flipped_card, pile_index)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(round_id)
            .bind(t.turn_index)
            .bind(t.player_index)
            .bind(t.action_kind_id)
            .bind(t.drawn_card)
            .bind(t.target_position)
            .bind(t.replaced_card)
            .bind(t.flipped_card)
            .bind(t.pile_index)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Insert column clears for a round.
    pub async fn save_column_clears(
        &self,
        round_id: i32,
        clears: &[ColumnClearRow],
    ) -> Result<(), PersistenceError> {
        for c in clears {
            sqlx::query(
                "INSERT INTO column_clears (round_id, clear_kind_id, turn_index,
                    column_index, card_value, player_index, cards_cleared)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(round_id)
            .bind(c.clear_kind_id)
            .bind(c.turn_index)
            .bind(c.column_index)
            .bind(c.card_value)
            .bind(c.player_index)
            .bind(c.cards_cleared)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Update game state (e.g. "completed", "abandoned").
    pub async fn update_game_state(
        &self,
        game_id: Uuid,
        state_name: &str,
    ) -> Result<(), PersistenceError> {
        sqlx::query(
            "UPDATE games SET game_state_id = (SELECT id FROM game_states WHERE name = $1)
             WHERE id = $2",
        )
        .bind(state_name)
        .bind(game_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Save the game history (rounds, turns, scores) for an existing game.
    /// Called at game completion — the `games` and `game_players` rows already exist.
    pub async fn save_game_history(
        &self,
        game_id: Uuid,
        rules_name: &str,
        history: &GameHistory,
    ) -> Result<(), PersistenceError> {
        let num_rows = num_rows_for_rules(rules_name);
        let mut tx = self.pool.begin().await?;

        for round in &history.rounds {
            let _round_id = self
                .save_round_in_tx(&mut tx, game_id, round, num_rows)
                .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Save a complete game from a `GameHistory` in a single transaction.
    /// Used when the game was not tracked incrementally (e.g., imported replays).
    pub async fn save_complete_game(
        &self,
        game_id: Uuid,
        room_code: &str,
        rules_name: &str,
        seed: Option<i64>,
        history: &GameHistory,
        players: &[(usize, &str, Option<Uuid>, Option<&str>)],
    ) -> Result<(), PersistenceError> {
        let num_rows = num_rows_for_rules(rules_name);
        let mut tx = self.pool.begin().await?;

        // 1. Create game row (completed)
        sqlx::query(
            "INSERT INTO games (id, room_code, rules_name, seed, game_state_id)
             VALUES ($1, $2, $3, $4, (SELECT id FROM game_states WHERE name = 'completed'))",
        )
        .bind(game_id)
        .bind(room_code)
        .bind(rules_name)
        .bind(seed)
        .execute(&mut *tx)
        .await?;

        // 2. Save players
        for &(idx, name, user_id, strategy) in players {
            sqlx::query(
                "INSERT INTO game_players (game_id, player_index, player_name, user_id, strategy_name)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(game_id)
            .bind(idx as i32)
            .bind(name)
            .bind(user_id)
            .bind(strategy)
            .execute(&mut *tx)
            .await?;
        }

        // 3. Save each round
        for round in &history.rounds {
            let round_id = self
                .save_round_in_tx(&mut tx, game_id, round, num_rows)
                .await?;
            let _ = round_id;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Save a single round within an existing transaction.
    async fn save_round_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        game_id: Uuid,
        round: &RoundHistory,
        num_rows: usize,
    ) -> Result<i32, PersistenceError> {
        let round_id: i32 = sqlx::query_scalar(
            "INSERT INTO game_rounds (game_id, round_number, starting_player, going_out_player, truncated)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(game_id)
        .bind(round.round_number as i32)
        .bind(round.starting_player as i32)
        .bind(round.going_out_player.map(|p| p as i32))
        .bind(round.truncated)
        .fetch_one(&mut **tx)
        .await?;

        // Initial deck order
        for (pos, &card) in round.initial_deck_order.iter().enumerate() {
            sqlx::query(
                "INSERT INTO round_initial_deck (round_id, position, card_value)
                 VALUES ($1, $2, $3)",
            )
            .bind(round_id)
            .bind(pos as i32)
            .bind(card as i16)
            .execute(&mut **tx)
            .await?;
        }

        // Dealt cards: dealt_hands is Vec<Vec<CardValue>> — one vec per player
        for (player_idx, hand) in round.dealt_hands.iter().enumerate() {
            for (slot_idx, &card) in hand.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO round_dealt_cards (round_id, player_index, slot_index, card_value)
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(round_id)
                .bind(player_idx as i32)
                .bind(slot_idx as i32)
                .bind(card as i16)
                .execute(&mut **tx)
                .await?;
            }
        }

        // Setup flips: setup_flips is Vec<Vec<usize>> — one vec of slot indices per player
        for (player_idx, flips) in round.setup_flips.iter().enumerate() {
            for (flip_idx, &slot_idx) in flips.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO round_setup_flips (round_id, player_index, flip_index, slot_index)
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(round_id)
                .bind(player_idx as i32)
                .bind(flip_idx as i32)
                .bind(slot_idx as i32)
                .execute(&mut **tx)
                .await?;
            }
        }

        // Turns: build board state to compute flipped_card values
        let mut boards = build_initial_boards(&round.dealt_hands);
        let mut all_clears: Vec<ColumnClearRow> = Vec::new();

        for (turn_idx, turn) in round.turns.iter().enumerate() {
            let dt = decompose_turn_action(&turn.action, turn.player_index, &mut boards);

            sqlx::query(
                "INSERT INTO round_turns (round_id, turn_index, player_index, action_kind_id,
                    drawn_card, target_position, replaced_card, flipped_card, pile_index)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(round_id)
            .bind(turn_idx as i32)
            .bind(turn.player_index as i32)
            .bind(dt.action_kind_id)
            .bind(dt.drawn_card)
            .bind(dt.target_position)
            .bind(dt.replaced_card)
            .bind(dt.flipped_card)
            .bind(dt.pile_index)
            .execute(&mut **tx)
            .await?;

            // Column clears during turns (clear_kind_id = 1 = 'turn')
            for clear in &turn.column_clears {
                all_clears.push(ColumnClearRow {
                    clear_kind_id: 1,
                    turn_index: Some(turn_idx as i32),
                    column_index: clear.column as i32,
                    card_value: clear.card_value as i16,
                    player_index: clear.player_index as i32,
                    cards_cleared: num_rows as i32,
                });
                mark_column_cleared(&mut boards, clear.player_index, clear.column, num_rows);
            }
        }

        // End-of-round clears (clear_kind_id = 2 = 'round_end')
        for clear in &round.end_of_round_clears {
            all_clears.push(ColumnClearRow {
                clear_kind_id: 2,
                turn_index: None,
                column_index: clear.column as i32,
                card_value: clear.card_value as i16,
                player_index: clear.player_index as i32,
                cards_cleared: num_rows as i32,
            });
        }

        // Write all column clears
        for c in &all_clears {
            sqlx::query(
                "INSERT INTO column_clears (round_id, clear_kind_id, turn_index,
                    column_index, card_value, player_index, cards_cleared)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(round_id)
            .bind(c.clear_kind_id)
            .bind(c.turn_index)
            .bind(c.column_index)
            .bind(c.card_value)
            .bind(c.player_index)
            .bind(c.cards_cleared)
            .execute(&mut **tx)
            .await?;
        }

        // Round scores: use raw_round_scores if available, fall back to inference.
        for (player_idx, &adjusted) in round.round_scores.iter().enumerate() {
            let raw = round
                .raw_round_scores
                .get(player_idx)
                .copied()
                .unwrap_or(adjusted);
            sqlx::query(
                "INSERT INTO round_scores (round_id, player_index, raw_score, adjusted_score)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(round_id)
            .bind(player_idx as i32)
            .bind(raw)
            .bind(adjusted)
            .execute(&mut **tx)
            .await?;
        }

        Ok(round_id)
    }

    /// Reconstruct a `GameHistory` from relational tables.
    /// This is the inverse of `save_complete_game`.
    pub async fn reconstruct_game_history(
        &self,
        game_id: Uuid,
    ) -> Result<GameHistory, PersistenceError> {
        // Game metadata
        let game_row: Option<(String, i64)> =
            sqlx::query_as("SELECT rules_name, COALESCE(seed, 0) FROM games WHERE id = $1")
                .bind(game_id)
                .fetch_optional(&self.pool)
                .await?;

        let (rules_name, seed) =
            game_row.ok_or_else(|| PersistenceError::NotFound(format!("game {game_id}")))?;

        // Players
        let player_rows: Vec<(i32, String, Option<String>)> = sqlx::query_as(
            "SELECT player_index, player_name, strategy_name
             FROM game_players WHERE game_id = $1 ORDER BY player_index",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;

        let num_players = player_rows.len();
        let strategy_names: Vec<String> = player_rows
            .iter()
            .map(|(_, name, strategy)| strategy.as_deref().unwrap_or(name.as_str()).to_string())
            .collect();

        // Rounds
        let round_rows: Vec<(i32, i32, i32, Option<i32>, bool)> = sqlx::query_as(
            "SELECT id, round_number, starting_player, going_out_player, truncated
             FROM game_rounds WHERE game_id = $1 ORDER BY round_number",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;

        let mut rounds = Vec::with_capacity(round_rows.len());
        let mut cumulative_scores = vec![0i32; num_players];

        for (round_id, round_number, starting_player, going_out_player, truncated) in &round_rows {
            // Initial deck order
            let deck_rows: Vec<(i32, i16)> = sqlx::query_as(
                "SELECT position, card_value FROM round_initial_deck
                 WHERE round_id = $1 ORDER BY position",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;
            let initial_deck_order: Vec<i8> = deck_rows.iter().map(|(_, v)| *v as i8).collect();

            // Dealt cards
            let dealt_rows: Vec<(i32, i32, i16)> = sqlx::query_as(
                "SELECT player_index, slot_index, card_value FROM round_dealt_cards
                 WHERE round_id = $1 ORDER BY player_index, slot_index",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;
            let mut dealt_hands: Vec<Vec<i8>> = vec![Vec::new(); num_players];
            for (pi, _si, cv) in &dealt_rows {
                dealt_hands[*pi as usize].push(*cv as i8);
            }

            // Setup flips
            let flip_rows: Vec<(i32, i32, i32)> = sqlx::query_as(
                "SELECT player_index, flip_index, slot_index FROM round_setup_flips
                 WHERE round_id = $1 ORDER BY player_index, flip_index",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;
            let mut setup_flips: Vec<Vec<usize>> = vec![Vec::new(); num_players];
            for (pi, _fi, si) in &flip_rows {
                setup_flips[*pi as usize].push(*si as usize);
            }

            // Turns
            let turn_rows: Vec<TurnDbRow> = sqlx::query_as(
                "SELECT turn_index, player_index, action_kind_id, drawn_card,
                        target_position, replaced_card, flipped_card, pile_index
                 FROM round_turns WHERE round_id = $1 ORDER BY turn_index",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;

            // Column clears (turn-based)
            let clear_rows: Vec<ColumnClearDbRow> = sqlx::query_as(
                "SELECT clear_kind_id, turn_index, column_index, card_value, player_index
                 FROM column_clears WHERE round_id = $1 ORDER BY id",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;

            // Reconstruct turns with their column clears
            let mut boards = build_initial_boards(&dealt_hands);
            let mut turns = Vec::with_capacity(turn_rows.len());

            // went_out is true on the going-out player's last turn in the round
            // (the turn where all their cards became revealed). After going out,
            // the player gets no more turns, so their last turn is the going-out turn.
            let going_out_turn_idx: Option<i32> = going_out_player.and_then(|gop| {
                turn_rows
                    .iter()
                    .rev()
                    .find(|t| t.player_index == gop)
                    .map(|t| t.turn_index)
            });

            for turn_row in &turn_rows {
                let action = reconstruct_turn_action(turn_row, &boards);

                // Collect clears for this turn (clear_kind_id = 1)
                let turn_clears: Vec<ColumnClearEvent> = clear_rows
                    .iter()
                    .filter(|c| c.clear_kind_id == 1 && c.turn_index == Some(turn_row.turn_index))
                    .map(|c| ColumnClearEvent {
                        player_index: c.player_index as usize,
                        column: c.column_index as usize,
                        card_value: c.card_value as i8,
                        displaced_card: match &action {
                            TurnAction::DrewFromDeck { displaced_card, .. } => *displaced_card,
                            TurnAction::DrewFromDiscard { displaced_card, .. } => {
                                Some(*displaced_card)
                            }
                        },
                    })
                    .collect();

                // Update boards based on action
                apply_action_to_boards(&action, turn_row.player_index as usize, &mut boards);
                let num_rows = num_rows_for_rules(&rules_name);
                for clear in &turn_clears {
                    mark_column_cleared(&mut boards, clear.player_index, clear.column, num_rows);
                }

                // The going_out player's last turn in the round has went_out = true.
                let is_going_out_turn = going_out_turn_idx == Some(turn_row.turn_index);

                turns.push(TurnRecord {
                    player_index: turn_row.player_index as usize,
                    action,
                    column_clears: turn_clears,
                    went_out: is_going_out_turn,
                });
            }

            // End-of-round clears (clear_kind_id = 2)
            let end_of_round_clears: Vec<ColumnClearEvent> = clear_rows
                .iter()
                .filter(|c| c.clear_kind_id == 2)
                .map(|c| ColumnClearEvent {
                    player_index: c.player_index as usize,
                    column: c.column_index as usize,
                    card_value: c.card_value as i8,
                    displaced_card: None,
                })
                .collect();

            // Scores
            let score_rows: Vec<(i32, i32, i32)> = sqlx::query_as(
                "SELECT player_index, raw_score, adjusted_score FROM round_scores
                 WHERE round_id = $1 ORDER BY player_index",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;
            let raw_round_scores: Vec<i32> = score_rows.iter().map(|(_, r, _)| *r).collect();
            let round_scores: Vec<i32> = score_rows.iter().map(|(_, _, s)| *s).collect();

            for (i, &s) in round_scores.iter().enumerate() {
                if i < cumulative_scores.len() {
                    cumulative_scores[i] += s;
                }
            }

            rounds.push(RoundHistory {
                round_number: *round_number as usize,
                initial_deck_order,
                dealt_hands,
                setup_flips,
                starting_player: *starting_player as usize,
                turns,
                going_out_player: going_out_player.map(|p| p as usize),
                end_of_round_clears,
                round_scores,
                raw_round_scores,
                cumulative_scores: cumulative_scores.clone(),
                truncated: *truncated,
            });
        }

        // Final scores and winners
        let final_score_rows: Vec<(i32, i64)> = sqlx::query_as(
            "SELECT player_index, final_score FROM game_final_scores
             WHERE game_id = $1 ORDER BY player_index",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;
        let final_scores: Vec<i32> = final_score_rows.iter().map(|(_, s)| *s as i32).collect();

        let winner_rows: Vec<(i32,)> = sqlx::query_as(
            "SELECT player_index FROM game_winners WHERE game_id = $1 ORDER BY player_index",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;
        let winners: Vec<usize> = winner_rows.iter().map(|(i,)| *i as usize).collect();

        Ok(GameHistory {
            seed: seed as u64,
            num_players,
            strategy_names,
            rules_name,
            rounds,
            final_scores,
            winners,
            rng_mode: Default::default(),
        })
    }

    /// Find games stuck in 'in_progress' state (for cleanup on server restart).
    /// Excludes games associated with the given room codes (which were restored).
    pub async fn find_orphaned_in_progress_games(
        &self,
        restored_room_codes: &[String],
    ) -> Result<Vec<Uuid>, PersistenceError> {
        if restored_room_codes.is_empty() {
            let rows: Vec<(Uuid,)> = sqlx::query_as(
                "SELECT g.id FROM games g
                 JOIN game_states gs ON gs.id = g.game_state_id
                 WHERE gs.name = 'in_progress'",
            )
            .fetch_all(&self.pool)
            .await?;
            return Ok(rows.into_iter().map(|(id,)| id).collect());
        }

        let rows: Vec<(Uuid,)> = sqlx::query_as(
            "SELECT g.id FROM games g
             JOIN game_states gs ON gs.id = g.game_state_id
             WHERE gs.name = 'in_progress'
               AND (g.room_code IS NULL OR g.room_code != ALL($1))",
        )
        .bind(restored_room_codes)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }
}
