-- Migration 009: public game ids. The leaderboard identifies games by a random
-- id of their own; `games.id` stays internal.
--
-- Purely additive. The default is volatile, so existing rows each get their own
-- id, and a previous build that does not know the column can still insert games.

ALTER TABLE games ADD COLUMN IF NOT EXISTS public_id UUID NOT NULL DEFAULT gen_random_uuid();
CREATE UNIQUE INDEX IF NOT EXISTS idx_games_public_id ON games(public_id);
