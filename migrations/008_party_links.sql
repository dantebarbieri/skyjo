-- Migration 008: party links. A restored room keeps the party it was opened for,
-- so the same link still leads to it after a restart.

ALTER TABLE room_snapshots ADD COLUMN IF NOT EXISTS party_id UUID;
