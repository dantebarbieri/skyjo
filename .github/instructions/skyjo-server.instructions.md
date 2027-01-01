---
applyTo: "skyjo-server/**/*.rs"
---

# Skyjo Server — Review Guidelines

## Error Handling

- All errors use the `ServerError` enum in `src/error.rs`.
- Each variant maps to an HTTP status code via `status_code()` method.
- `IntoResponse` is implemented to produce JSON: `{ "error": { "code": "...", "message": "..." } }`.
- User-facing messages come from `.message()` — never expose internal details.
- New error variants must include: status code mapping, user-safe message, Display impl, and tests.

## Concurrency

- Room and session state uses `DashMap` for lock-free concurrent access.
- `Persistence` (PostgreSQL via sqlx) is always there: the server does not start without `DATABASE_URL`.
- Be careful with lock ordering to avoid deadlocks — never hold a DashMap guard while awaiting.

## WebSocket Protocol

- Supports dual format: JSON (text frames) and MessagePack (binary frames).
- Client format is auto-detected from frame type via `WireFormat` enum.
- MessagePack encoding **must** use `rmp_serde::to_vec_named` (struct-map) because protocol structs use `skip_serializing_if`.
- Client→Server messages: `ConfigureSlot`, `SetNumPlayers`, `SetRules`, `SetTurnTimer`, `KickPlayer`, `BanPlayer`, `PromoteHost`, `StartGame`, `PlayAgain`, `ReturnToLobby`, `Action`, `ContinueRound`, `Ping`.
- Server→Client messages: `RoomState`, `GameState`, `ActionApplied`, `BotAction`, `TimeoutAction`, `PlayerJoined`, `PlayerLeft`, `PlayerReconnected`, `Kicked`, `Error`, `Pong`.

## Room Management

- Rooms support 2–8 players with 6-character codes.
- Player slots: Human/Bot/Empty.
- IP banning is creator-only.
- Turn timers are optional.
- Automatic cleanup: 5 min after game over, 10 min after disconnect.

## Authentication

- Session tokens authenticate WebSocket connections.
- Tokens are passed as query parameters on WebSocket upgrade.

## Rate Limiting

- `RateLimiter` buckets are keyed by `(IpAddr, resource)`.
- Bucket parameters come from the first config used for a key — callers must use distinct resource strings per limit type.

## Persistence

- PostgreSQL, from `DATABASE_URL`. SQL lives in `src/persistence.rs` and `src/persistence/`.
- The schema is what `migrations/` makes of it. Never change a migration that was released.
- Migrations are tracked in `_migrations` table using `sqlx::raw_sql(include_str!(...))`.

## Testing

- Server tests require the database and run with `--test-threads=1` due to shared DB state.
- Integration tests in `tests/` directory; unit tests inline, in the same file as what they test (helpers that make rooms: `src/room/testing.rs`).
- Use `cargo test --manifest-path skyjo-server/Cargo.toml` to run.
