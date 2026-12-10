-- Migration 007: shared accounts (design §8, §14 "Skyjo schema").
--
-- Purely additive. `users` (including `password_hash`) and every `user_id`
-- column are untouched, so the previous build still works during the 30-day
-- rollback window. Nothing here is used until ACCOUNTS_INTERNAL_URL is set.

-- The game-accounts crate's own tables (accounts_ledger, accounts_cache, and
-- its generic game_rooms/game_actions/... which would clash with Skyjo's) live
-- in their own schema; the crate connects with search_path=game_accounts.
CREATE SCHEMA IF NOT EXISTS game_accounts;

-- Seats bind to the shared account. `user_id` keeps its FK to users(id).
ALTER TABLE game_players ADD COLUMN IF NOT EXISTS account_id UUID;
CREATE INDEX IF NOT EXISTS idx_game_players_account_id ON game_players(account_id);

ALTER TABLE room_snapshot_players ADD COLUMN IF NOT EXISTS account_id UUID;

-- Legacy Skyjo user -> shared account, filled from the accounts-side import
-- (`skyjo_legacy_users`). Immutable once written.
CREATE TABLE IF NOT EXISTS legacy_account_map (
    legacy_user_id UUID PRIMARY KEY REFERENCES users(id),
    account_id UUID NOT NULL UNIQUE,
    mapped_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Skyjo-local roles (genetic training, settings) keyed by shared account.
CREATE TABLE IF NOT EXISTS skyjo_roles (
    account_id UUID PRIMARY KEY,
    permission_level_id INT NOT NULL REFERENCES permission_levels(id),
    granted_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Views gain account_id (appended, so existing user_id consumers keep working).
CREATE OR REPLACE VIEW game_final_scores AS
SELECT DISTINCT ON (gr.game_id, rs.player_index)
    gr.game_id,
    rs.player_index,
    gp.player_name,
    gp.user_id,
    SUM(rs.adjusted_score) OVER (
        PARTITION BY gr.game_id, rs.player_index
        ORDER BY gr.round_number
    ) AS final_score,
    gp.account_id
FROM round_scores rs
JOIN game_rounds gr ON gr.id = rs.round_id
JOIN game_players gp ON gp.game_id = gr.game_id AND gp.player_index = rs.player_index
ORDER BY gr.game_id, rs.player_index, gr.round_number DESC;

CREATE OR REPLACE VIEW game_winners AS
SELECT
    gfs.game_id,
    gfs.player_index,
    gfs.player_name,
    gfs.user_id,
    gfs.final_score,
    gfs.account_id
FROM game_final_scores gfs
WHERE gfs.final_score = (
    SELECT MIN(gfs2.final_score)
    FROM game_final_scores gfs2
    WHERE gfs2.game_id = gfs.game_id
);

-- Lifetime stats grouped by shared account (player_lifetime_stats stays
-- grouped by legacy user_id until the rollback window closes).
CREATE OR REPLACE VIEW account_lifetime_stats AS
SELECT
    gfs.account_id,
    COUNT(*) AS games_played,
    COUNT(*) FILTER (WHERE gw.account_id IS NOT NULL) AS games_won,
    SUM(gfs.final_score) AS total_score,
    MIN(gfs.final_score) AS best_score,
    MAX(gfs.final_score) AS worst_score
FROM game_final_scores gfs
JOIN games g ON g.id = gfs.game_id
JOIN game_states gs ON gs.id = g.game_state_id AND gs.name = 'completed'
LEFT JOIN game_winners gw ON gw.game_id = gfs.game_id AND gw.account_id = gfs.account_id
WHERE gfs.account_id IS NOT NULL
GROUP BY gfs.account_id;
