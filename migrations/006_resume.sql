-- Migration 006: durable action log for resume-after-restart and replay bundles.
--
-- Every accepted game action is committed to game_actions before it is
-- broadcast. On startup, rooms with status 'active' are rebuilt by replaying
-- their actions from (seed, rules) and checking the final state hash.
-- The old game_replays table was dropped by 003; this is a new table.

CREATE TABLE IF NOT EXISTS game_rooms (
    local_ref UUID PRIMARY KEY,
    room_code TEXT NOT NULL,
    seats JSONB NOT NULL,
    config JSONB NOT NULL,
    rules_rev INT NOT NULL,
    engine_build TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active'
        CHECK (status IN ('active', 'finished', 'unrecoverable', 'abandoned')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_game_rooms_active ON game_rooms (status) WHERE status = 'active';

CREATE TABLE IF NOT EXISTS game_actions (
    local_ref UUID NOT NULL REFERENCES game_rooms(local_ref) ON DELETE CASCADE,
    idx INT NOT NULL,
    actor_seat INT,
    action JSONB NOT NULL,
    state_hash BYTEA NOT NULL,
    at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (local_ref, idx)
);

CREATE TABLE IF NOT EXISTS game_replays (
    local_ref UUID PRIMARY KEY REFERENCES game_rooms(local_ref) ON DELETE CASCADE,
    replay_format INT NOT NULL,
    rules_rev INT NOT NULL,
    engine_build TEXT NOT NULL,
    bundle BYTEA NOT NULL,
    finished_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
