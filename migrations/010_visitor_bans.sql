-- Migration 010: forget room bans that hold the proxy's address.
--
-- Until now a ban stored the address the connection came from, which behind
-- nginx was nginx's own and so stood for every visitor.
DELETE FROM room_snapshot_banned_ips;

UPDATE game_rooms SET config = jsonb_set(config, '{banned_ips}', '[]')
WHERE status = 'active' AND jsonb_array_length(COALESCE(config->'banned_ips', '[]')) > 0;
