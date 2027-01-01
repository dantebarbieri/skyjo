# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

Skyjo board game simulator, playable web app, and online multiplayer server. Rust core compiled to WebAssembly, with a TypeScript/React frontend and an Axum-based game server. Users can **play Skyjo** (local multiplayer, vs bots, or online multiplayer), **run simulations** (batch games with configurable AI strategies, full replay, and statistical analysis).

### Game Rules (Skyjo)

- **Deck**: 150 cards total — 5×(-2), 10×(-1), 15×(0), 10× each of [1–12]
- **Setup**: Each player gets cards in a grid (standard: 4 columns × 3 rows = 12 cards), all hidden. Each player flips 2 cards to start. Grid dimensions are configurable via the Rules trait.
- **Turn**: Draw from deck OR discard pile.
  - **Deck draw**: Keep it (replace any board card, discarding the replaced card) OR discard it and flip one hidden card.
  - **Discard pile draw**: Must keep it — replace any board card (hidden or revealed), discarding the replaced card. Cannot discard the drawn card.
- **Column clearing**: When all cards in a column are revealed and match, first discard the card that completed the match, then discard all cards in the column. The last discarded card becomes the new top of the discard pile. Column clearing also applies during the final reveal step at end of round.
- **Deck exhaustion**: Shuffle the discard pile to form a new draw pile, flip its top card to start a new discard pile (standard rule).
- **Going out**: When a player reveals all cards, their turn ends. Remaining players each get 1 final turn in order until play would return to the going-out player. The going-out player does NOT get an additional turn.
- **Going out penalty**: The going-out player must have the **solo lowest** score (ties do NOT count as lowest). If their positive score is not solo lowest, it is doubled. Scores ≤ 0 are never penalized.
- **Scoring**: Each player's score = sum of all their remaining cards (cleared columns count as 0). Cumulative across rounds.
- **Game end**: After a round ends, if any player's cumulative score ≥ 100, the game is over. Lowest cumulative score wins. Ties are possible (multiple winners).
- **Turn order**: Round 1 — highest sum of initially flipped cards goes first (tiebreak: first in player order). Subsequent rounds — the player who went out last round goes first.
- **Tiebreak policies**: Two abstracted tiebreak situations: (1) who starts a round when initial flip sums tie, (2) who wins when final cumulative scores tie. Both configurable via Rules trait.

## Architecture

### Separation of Concerns

```
skyjo-core/      — Rust library crate (game engine, simulation, strategies)
skyjo-wasm/      — Rust crate that wraps skyjo-core with wasm-bindgen exports
skyjo-server/    — Rust binary crate (Axum game server: WebSocket multiplayer, genetic training, static file serving)
frontend/        — React + TypeScript + Tailwind CSS (UI for play, simulation, replay)
```

### Rust Core (`skyjo-core`)

The core is designed around **trait-based extensibility** for both player strategies and rule variants:

- **`Rules` trait** — Abstracts game rules (e.g., standard rules vs "Aunt Janet Rules" with per-player discard piles). Implementations control discard pile behavior, end-of-round scoring penalties, column-clearing rules, etc. New rule variants are added by implementing this trait — no conditionals scattered through game logic. Currently one implementation: `StandardRules` (3×4 grid, 2 initial flips, 100-point threshold).
- **`Strategy` trait** — Defines player decision-making: which cards to flip initially, whether to draw from deck or discard, whether to keep or discard a drawn card, which board position to place/reveal. Strategies receive a `StrategyView` with all public knowledge: own board, opponent boards, full discard pile contents (for card counting), deck size, cumulative scores, and whether it's the final turn.
- **`Game` struct** — Orchestrates rounds, turns, and scoring. Parameterized by a `Rules` implementation. Records a full `GameHistory` of every action for deterministic replay.
- **`InteractiveGame`** — Turn-by-turn game control for interactive play. Exposes `ActionNeeded` (which decision the current player must make) and `PlayerAction` (the response). Used by both WASM interactive API and the game server.
- **`GameHistory`** — Complete record of a game: initial deck order, all player actions per turn. Sufficient to reconstruct and replay any game state. Serializable (serde) for passing to the frontend.
- **`Simulator`** — Runs batches of games with given strategies/rules, collects aggregate statistics (score distributions, win rates, average game length, etc.).

#### Strategies (11 total)

| Strategy | Complexity | Description |
|----------|-----------|-------------|
| Random | Trivial | Completely random decisions |
| Greedy | Low | Locally optimal card value comparisons |
| Gambler | Low | High-variance, aggressive hidden card flipping |
| Rusher | Low | Ends rounds fast, speed over optimization |
| Defensive | Medium | Opponent denial via discard pile control |
| Clearer | Medium | Column clearing as primary mechanic |
| Mimic | Medium | Copies the leader's board patterns |
| Saboteur | Medium | Poisons discard pile for next player |
| Survivor | Medium | Adaptive risk based on cumulative score |
| Statistician | High | Expected value calculations + card counting |
| Genetic | High | Feedforward neural network (48→32→39) with evolved, fixed weights (`genetic_network.f32`, see `calibration/genetic.md`) |

Shared strategy utilities live in `strategies/common.rs`: card counting (`deck_distribution`, `count_visible`, `count_remaining`), expected value calculations (`average_unknown_value`, `expected_score`), column analysis (`column_analysis`), and opponent denial scoring (`card_usefulness_to_player`).

### WASM Bridge (`skyjo-wasm`)

Thin wasm-bindgen layer exposing simulation, interactive play, and genetic model loading to JS via JSON strings. Fifteen exported functions:

**Simulation:**
- `simulate(config_json)` — batch simulation, returns `AggregateStats` as JSON
- `simulate_with_histories(config_json)` — batch simulation, returns `{ stats, histories }` as JSON
- `simulate_one(config_json)` — single game, returns `GameStats` as JSON (used by Web Worker for incremental progress)
- `simulate_one_with_history(config_json)` — single game, returns `{ stats, history }` as JSON

**Strategy & Rules info:**
- `get_available_strategies()` — returns strategy name list as JSON
- `get_available_rules()` — returns rule set name list as JSON
- `get_strategy_descriptions()` — returns strategy metadata + common concepts as JSON
- `get_rules_info(rules_name)` — returns grid size, initial flips, penalties, etc. as JSON

**Interactive game (turn-by-turn):**
- `create_interactive_game(config_json)` — creates a new game, returns game ID + initial state
- `get_game_state(game_id, player_index)` — query game state (player-specific view)
- `apply_action(game_id, action_json)` — apply a human player's action
- `apply_bot_action(game_id, strategy_name)` — bot plays its turn using named strategy
- `destroy_interactive_game(game_id)` — clean up game from memory

**Engine info:** `engine_build()`, `rules_rev()` (sent with local history submissions)

**Genetic model:**
The network is part of the engine, so nothing has to be loaded. Pages from before still call these:
- `set_genetic_genome(model_json)` — replace the network
- `is_genetic_loaded()` — always true

Config structs: `WasmSimConfig { num_games, seed, strategies[], rules? }`, `SingleGameConfig { seed, strategies[], rules?, max_turns_per_round? }`, `InteractiveGameConfig { num_players, player_names[], rules?, seed }`. Strategy/rule names are mapped to concrete types via match statements in `lib.rs`. All serialization uses `serde_json` (string-based JSON, not `serde-wasm-bindgen`). All functions return JSON strings except `is_genetic_loaded()` which returns a raw `bool`. Errors are `{"error": "message"}`.

Interactive games are stored in thread-local `HashMap<u32, InteractiveGame>` with auto-incrementing IDs. The genetic genome is cached in thread-local storage.

The WASM module is built to `frontend/pkg/` via `wasm-pack build --target web --out-dir ../frontend/pkg`. The `pkg/` directory is gitignored in `frontend/.gitignore`.

### Game Server (`skyjo-server`)

Axum-based multiplayer game server providing room management, real-time WebSocket gameplay, genetic algorithm training, and static file serving.

**Core state:** `AppState` wraps a `Lobby` (room management) and `GeneticTrainingState` (background training). Concurrent access uses `DashMap` for rooms/sessions and `Arc<Mutex<>>` for genetic state.

**REST API:**
- `POST /api/rooms` — create a room (returns room code + session token)
- `GET /api/rooms/{code}` — room info
- `POST /api/rooms/{code}/join` — join a room (returns session token)
- `POST /api/party/{party_id}` — open a party link (`/party/{uuid}`): the first caller hosts a new default room (2 seats, Standard rules, 60 s turns), later callers join it, and a full party lobby grows by a seat per join, up to 8. Body `{player_name}`; returns the join response plus `room_code` and `created`. The mapping lives in `Lobby::parties` as long as the room and is saved with room snapshots and game logs
- `GET /api/rooms/{code}/ws?token=...` — WebSocket upgrade (authenticated via session token)
- `POST /api/history/local` — history for a finished browser-played game (one signed-in full account vs computer players). Bearer game token, ≤1 MiB `{schema, client_game_id, rules_rev, engine_build, started_at, ended_at, human_seat, record: {config, actions}}`. The server replays the record with its engine (legal actions, must reach GameOver), stores it like a finished room game (`room_code` `LOCAL`, `config.local` holds the body hash) and stages `report_history` (facet `mode: local`) in one transaction. Returns `stored`/`duplicate` with `/replay/<local_ref>` (`local_ref` = UUIDv5 of `<game>:<account>:<client_game_id>`), `ignored` for guests, 401, 409 (different body), 422 `invalid_record`/`unsupported_rules`, 429 (120/account/hour). Code: `local_history.rs`; browser queue: `frontend/src/lib/local-history.ts`
- `GET /api/replays/{local_ref}` — replay bundle (JSON) for a finished game; 404 while the game is live. If any human seat was bound to a shared account, requires `Authorization: Bearer <game token>` of one of those accounts (404 otherwise); all-anonymous games stay open, but as `shared::build_nameless`: people are "Player N", because nobody can prove to have played
- `GET|POST|DELETE /api/replays/{local_ref}/share` — read, make or stop the caller's own public link to a finished game. Only for a seated account (guests too); 404 for everyone else. `GET /api/shares` lists the caller's links. Links are kept by the `game-accounts` crate (`replay_shares`, no migration here); the contract is `docs/replay-links.md` in game-accounts
- `GET /api/shared/{token}` — the public copy of a shared replay, for anyone. `shared::build` makes it field by field from the stored bundle: only the sharer and regular bots keep their names, in seats, views and labels alike. A bot with a typed name, from a game played in the browser, is "Computer N", and the sharer is "Player N" in such games from before the server put the account's name on the seat. A new field in the bundle does not compile there until someone decides whether to publish it. 422 when this version cannot read the replay
- `GET /api/games`, `GET /api/games/{id}` — public leaderboard and score sheets. People have names only in games the caller played (game token or legacy token; `yours` in the answer). In all others `shared::hide_names` makes them "Player N", bots with typed names are "Computer N", and there is no room code and only the day. `player_name` then finds only the game's own bot names, so the filter gives no one away. `mine=true` lists the caller's own games. `{id}` is `games.public_id` (migration 009). `games.id` is internal and never belongs in a public response. The detail's `can_replay` says whether this caller may load the replay
- `GET /api/games/{id}/replay` — full history of a finished leaderboard game, only for people who played in it (Bearer game token of a seated account, or a legacy token for a legacy `user_id`; the two are linked only through `legacy_account_map`). 404 otherwise, including games whose humans were all anonymous; bot-only games stay open unless a seat has a name that could be a person's

**Code layout (`skyjo-server/src`):** A large module keeps its public names in `name.rs` and its parts in `name/`; tests sit beside what they test.

- `main.rs`: settings, startup, resuming and restoring rooms, shutdown. `lib.rs`: `AppState`, `build_app` (all routes), `spawn_maintenance` (cleanup and periodic snapshots), and the room handlers.
- `room.rs`: the `Room` type and its settings. `room/seats.rs` (lobby, seats, host, bans), `play.rs` (moves, bots, rounds, timeouts), `presence.rs` (who is connected), `send.rs` (messages to players), `snapshot.rs` (saving and restoring), `testing.rs` (rooms for tests).
- `ws.rs`: one socket and the messages it receives. `ws/upgrade.rs` (who may open one), `turns.rs` (bots, turn timers, host promotion), `record.rs` (committing moves, and the record of a finished game).
- `messages.rs`: the protocol. `messages/delta.rs`: what one move changes. `strategies.rs`: the lists of bots and rules.
- `persistence.rs`: the connection, migrations and small lookups. `persistence/game_log.rs` (action log and replays), `games.rs` (recorded games), `history.rs` (reports to the shared history), `leaderboard.rs`, `score_sheets.rs`, `snapshots.rs`.
- Kept apart because they will be removed: `auth.rs` with `auth/routes.rs` and `auth/middleware.rs` (the old login), `genetic.rs` with `genetic/routes.rs` (training), and `persistence/leaderboard.rs` (the public list, but also the caller's own games, which stay).

**Durable games and resume:** Every accepted game action is committed to `game_actions` (migration 006) before it is broadcast; if the commit fails, the room rolls back to the last committed state. On startup, `resume::resume_active_rooms` rebuilds each `active` room from its seed, rules and action log, checks the stored state hash, and restores it with all seats disconnected (players reconnect with their old session token, matched by hash). Logs that fail verification are marked `unrecoverable`. The final commit stores a replay bundle in `game_replays`. Server games use per-decision strategy RNG (`RngMode::PerDecision`) so bot play is identical after a resume.

**Features that are being removed (`features.rs`):** the old login (`/auth/*`, `/users/me/*`, `/admin/*`), Genetic training (the routes below that change something) and the list of everyone's games are off by default and answer 410, or for `GET /api/games` only the caller's own games. `SKYJO_LEGACY_LOGIN`, `SKYJO_GENETIC_TRAINING` and `SKYJO_GAME_LIST` turn them on again. `GET /api/features` tells the pages, which show what replaced them (`src/components/removed.tsx`).

**Genetic training API** (off; the GETs serve the fixed network, for any version name):
- `GET /api/genetic/model` — current best genome
- `POST /api/genetic/train` — start training (configurable generations, fitness threshold)
- `POST /api/genetic/stop` — stop training
- `POST /api/genetic/reset` — reset population
- `POST /api/genetic/load` — load saved generation
- `GET /api/genetic/status` — training progress
- `GET /api/genetic/saved` — list saved generations
- `POST /api/genetic/saved` — save current generation
- `POST /api/genetic/saved/import` — import external genome
- `DELETE /api/genetic/saved/{name}` — delete a saved generation
- `GET /api/genetic/saved/{name}/model` — get a specific saved genome

**WebSocket protocol (client → server):** `ConfigureSlot`, `SetNumPlayers`, `SetRules`, `SetTurnTimer`, `KickPlayer`, `BanPlayer`, `PromoteHost`, `StartGame`, `PlayAgain`, `ReturnToLobby`, `Action`, `ContinueRound`, `Ping`, and `Hello { token }` (first frame only, for shared-account seats connecting without `?token=`)

**WebSocket protocol (server → client):** `RoomState`, `GameState`, `ActionApplied`, `BotAction`, `TimeoutAction`, `PlayerJoined`, `PlayerLeft`, `PlayerReconnected`, `Kicked`, `Error`, `Pong`, `Paused`, `ServerShutdown`, `Welcome { seat }` (reply to `Hello`)

**Shared accounts (`accounts.rs`):** Inert unless `ACCOUNTS_INTERNAL_URL` is set (also `ACCOUNTS_PUBLIC_URL`, `ACCOUNTS_GAME_ID` default `skyjo`, `ACCOUNTS_CREDENTIAL_FILE`/`ACCOUNTS_CREDENTIAL`). When enabled, REST create/join accept a Bearer game token and bind the seat to the account (no session token is minted); `GET /api/me/rooms` lists the caller's rooms; account seats authenticate the WebSocket with `Hello` and are closed with 4401 on revocation; all-account games (bots via bot profiles) open a casual ledger match in the same transaction as the game record and report the result with the final action; on boot, unresumed ledger matches are abandoned; every started game with a human action and a full-account seat also stages a `HistoryReport` (`report_history`) in its final transaction (abandoned/unrecoverable games are reported as `abandoned`); legacy account endpoints return 410. A token that can't be checked because accounts is unreachable gets 503 `AccountsUnreachable` or close 1013, never 401/4401. The frontend gates on the `VITE_ACCOUNTS=1` build arg (`src/lib/shared-accounts.tsx`) and uses tarballs vendored in `frontend/vendor/` (rebuild with `scripts/vendor-accounts-packages.mjs`, which reads the pin in the root `Cargo.toml`).

**Room features:** 2–8 player rooms with 6-character codes, player slots (Human/Bot/Empty), IP banning (creator-only), optional turn timers, automatic cleanup (5min after game over, 10min after disconnect).

**Bot names:** Bots get a short name unique at the table (`bot_names.rs`, same list in `frontend/src/lib/bot-names.ts`); `Room::name_bots` settles them in the lobby and the game record then keeps them. Never identify a bot or its strategy by name: use the slot type or `strategy_name`. `GameState.bots` tells clients which strategy plays each seat. The frontend shows bots through `SeatName`, whose `BotBadge` opens a bubble with the type, the `bots.json` description (copied in `bot-names.ts`) and who a stand-in plays for.

**Genetic training:** Population of 50, 10 games per individual, 3-way tournament selection, 5% mutation rate (σ=0.3), 0.5% reset rate, parallel evaluation via `rayon`, persistent save/load with lineage tracking, max 10,000 generations per session (100,000 in `until_fitness` mode).

**CLI args:** `--port` (default 8080), `--static-dir` (default `./static`), `--genetic-model-path` (default `./genetic_model.json`), `--admin-addr` / `SKYJO_ADMIN_ADDR` (default `127.0.0.1:9090`).

**Deploy barrier and restart:** A container-local admin listener (`quiesce.rs`, loopback only) serves `POST /admin/quiesce {ttl_secs}`, `POST /admin/release` and `GET /admin/status`; drive it with the `game-admin` CLI inside the container: `docker exec <ctr> game-admin quiesce --ttl 120`, then `game-admin release` (set `GAME_ADMIN_ADDR` to override the address). Quiesce takes the store write lock after in-flight commits finish and auto-releases after its TTL (max 120 s). While held, room creation returns 503 `Updating`, action commits return `Paused`, and turn timers, disconnect grace and bot turns pause; on release the paused time is credited back like downtime. On SIGTERM the server snapshots, closes every WebSocket with code 1012 (Service Restart) and waits up to 5 s; clients reconnect after ~1 s without spending a retry. A socket whose seat connects from another tab or device is closed with 4002, and that client does not reconnect on its own.

**Dependencies:** axum (HTTP + WebSocket), tokio (async runtime), tower-http (static files, gzip compression), dashmap (concurrent state), rayon (parallel genetic eval), clap (CLI), tracing (structured logging).

### Frontend (`frontend`)

- **React 19 + TypeScript + Tailwind CSS 4 + shadcn/ui**, bundled with Vite 6
- **PWA support**: vite-plugin-pwa with Workbox for offline caching and install prompts. Scope and cache names are limited to `/skyjo/`, because other games share the host
- **Base path**: the site is served under `/skyjo/`. Router links leave it out; everything else uses `BASE`/`API` from `src/lib/paths.ts`. `src/lib/__tests__/paths.test.ts` fails on root-absolute paths and storage names without the `skyjo` prefix
- **Look**: colors are tokens in `src/index.css`, one set for light and one for dark (`.dark` on `<html>`), so components never use literal Tailwind colors. `src/lib/theme.ts` keeps the choice as `skyjo-theme`; a script in `index.html` applies it before the first paint. Headings and card numbers use Londrina Solid, text uses Atkinson Hyperlegible Next, both self-hosted. The glass facets in `src/assets/` are drawn by `scripts/mosaic.mjs`, and a `.pane` of `PaneTile`s is the large menu on `/` and `/play`
- **Shared pieces**: `src/components/ui/` also has `Field` (label, control, hint), `Notice` (messages to the player) and `More` (what most people never need). `App.tsx` owns the only `<main>`, the skip link, the footer, and focus after navigation
- **Component architecture**: React components in `src/components/`, custom hooks in `src/hooks/`, pure logic in `src/lib/`, route components in `src/routes/`
- **WASM context**: `WasmProvider` (`src/contexts/wasm-context.tsx`) loads and provides the WASM module to the component tree
- **Async simulation via Web Worker**: Simulations run in a dedicated Web Worker (`src/worker.ts`) to avoid blocking the main thread. The worker loads WASM independently, runs games one at a time via `simulate_one()`, accumulates stats incrementally, and posts progress updates to the main thread every ~50ms.
- **Simulator** (`src/routes/simulator.tsx`): choose bots and a number of games, then see who wins. It keeps nothing. The live view, game list and saved results (`realtime-section`, `game-list`, `cache-panel`, `src/cache.ts`) are not shown any more and go in the next stage; what browsers stored is left alone
- **Score sheets** (`round-scorecard.tsx`): rounds in rows and players in columns, for games, old score sheets and the rules
- **Game replay**: Step through `GameHistory` turn-by-turn. Board state is reconstructed in TypeScript from the history (deal → flips → turns → end-of-round). Column-major board layout (index = col * numRows + row).
- **Skyjo card component**: CSS-only cards replicating real Skyjo aesthetics — correct color scheme (purple/blue/green/yellow/red), hexagonal mosaic pattern overlay, corner numbers in white circles
- **Interactive play mode** (`src/routes/play.tsx`): Full playable Skyjo — local multiplayer (multiple humans on one device), vs bots (any AI strategy), or mixed. `src/components/game-setup.tsx` opens ready to start against one bot; rules, kinds of bots, the seed and save files are under "More options". Saves carry `rules_rev`, and `src/lib/save-age.ts` refuses those from before the cards were dealt as they are now. Bot turns are automated via `src/hooks/use-bot-turns.ts`; human turns are played by mouse, touch or keyboard. Game state is driven by `src/hooks/use-interactive-game.ts` which calls into WASM for action validation and state transitions.
- **Online multiplayer** (`src/routes/play-online.tsx`): WebSocket-based multiplayer — create/join rooms by code or link (`src/components/online/`), a lobby where the host fills free seats, `Invite` with the share sheet and copying, real-time game play, reconnection support, session persistence via `sessionStorage`. Game hook: `src/hooks/use-online-game.ts`.
- **The table** (`src/components/table/`): One board for local games, online games, replays and the rules page. `view.ts` turns any of their states into a `TableView` and reads moves from two of them, `words.ts` has every sentence, `layout.ts` picks card sizes. On a phone a turn must never scroll, for 2 to 8 players (`e2e/phone.spec.ts`). During a game `src/lib/game-screen.ts` hides the site header and footer; `game-bar.tsx` has the menu with everything from them.
- **Rules** (`src/routes/rules.tsx`): short hands to play (`src/components/rules/demo.tsx`) on the real table. Other pages link to the section ids, so keep them
- **The bots** (`src/routes/strategies.tsx`): each bot in plain words, and under "Exactly how it decides" what the engine says about it. One bot is at `/rules/strategies/:name`
- **Genetic algorithm manager** (`src/routes/genetic-manage.tsx`): Shown only while `SKYJO_GENETIC_TRAINING` is on. Neural network visualization (`src/components/neural-network-viz.tsx`).

**Routes:**
| Path | Component | Purpose |
|------|-----------|---------|
| `/` | redirect | → `/rules` |
| `/` | HomeRoute | Start page: continue a saved game, play now, play with friends, rules, scorecard |
| `/rules` | RulesRoute | Game rules documentation |
| `/rules/strategies` | StrategiesRoute | Strategy list and details |
| `/rules/strategies/:name` | StrategiesRoute | Individual strategy deep-dive |
| `/rules/strategies/Genetic/manage` | TrainingOverRoute | Says that Genetic is not trained any more |
| `/login`, `/register`, `/setup`, `/settings`, `/admin` | OldLoginRoute | Say that shared accounts replaced them |
| `/leaderboard` | YourGamesRoute | Says where the list went, links to the history in Accounts, and lists the caller's own games |
| `/leaderboard/:gameId` | GameDetailRoute | Score sheet of a finished game |
| `/simulator` | SimulatorRoute | Bots against bots, many games at once |
| `/play` | PlayMenuRoute | Choice between local, online and real cards |
| `/play/local` | PlayRoute | Local multiplayer + vs bots |
| `/play/online` | PlayOnlineRoute | Online multiplayer lobby |
| `/rooms/:roomCode` | PlayOnlineRoute | An online room; turn alerts look for exactly this address |
| `/play/online/:roomCode` | redirect | → `/rooms/:roomCode` |
| `/scorecard` | ScorecardRoute | Manual scorecard for in-person games (localStorage, no replay; logic in `src/lib/manual-scorecard.ts`). With a saved account, finished sheets save to Accounts and claim links go to the other players (`src/components/scorecard-account.tsx`, game-accounts `docs/manual-games.md`) |
| `/scorecard/history/:id` | SavedScorecardRoute | A hand-scored game from the history in Accounts, for its players, with sharing |
| `/scorecard/shared#<token>` | SharedScorecardRoute | A scorecard someone made public; asks for no account |
| `/party/:partyId` | PartyRoute | Party link: joins the party's room, then redirects to it |
| `/replay/:id` | ReplayRoute | Online game replay from stored per-step views |
| `/shared/:token` | SharedReplayRoute | A replay someone made public; asks for no account |

**Key files:** `src/App.tsx` (root), `src/main.tsx` (router + bootstrap), `src/contexts/wasm-context.tsx` (WASM provider), `src/hooks/use-simulation.ts` (worker management), `src/hooks/use-replay.ts` (replay state), `src/hooks/use-interactive-game.ts` (play mode state), `src/hooks/use-online-game.ts` (online multiplayer), `src/hooks/use-bot-turns.ts` (bot automation), `src/lib/replay-engine.ts` (board reconstruction), `src/components/skyjo-card.tsx` (card rendering), `src/types.ts` (TypeScript interfaces + worker message types), `src/worker.ts` (WASM simulation loop)

## Build Commands

```bash
# Build Rust core (check/test without WASM)
cd skyjo-core && cargo build
cd skyjo-core && cargo test
cd skyjo-core && cargo test <test_name>    # single test

# Build WASM (outputs to frontend/pkg/)
cd skyjo-wasm && wasm-pack build --target web --out-dir ../frontend/pkg

# Build/run game server
cd skyjo-server && cargo build
cd skyjo-server && cargo run -- --port 3001 --static-dir ../frontend/dist

# Frontend dev
cd frontend && pnpm install
cd frontend && pnpm dev                     # dev server (Vite, proxies /skyjo/api → localhost:3001)
cd frontend && pnpm build                   # production build

# Full rebuild (WASM + frontend)
cd skyjo-wasm && wasm-pack build --target web --out-dir ../frontend/pkg && cd ../frontend && pnpm build

# Format
cargo fmt --all --check                     # check formatting (CI enforced)
cargo fmt --all                             # auto-fix formatting

# Lint
cd skyjo-core && cargo clippy -- -D warnings
cd skyjo-wasm && cargo clippy -- -D warnings
cd skyjo-server && cargo clippy -- -D warnings
cd frontend && pnpm lint                    # tsc --noEmit
bash scripts/check-american-spelling.sh     # American English only (CI enforced)

# Test
cargo test --manifest-path skyjo-core/Cargo.toml
cargo test --manifest-path skyjo-server/Cargo.toml
cd frontend && pnpm test                    # Vitest (single run)
cd frontend && pnpm test:watch              # Vitest (watch mode)
cd frontend && pnpm test:coverage           # Vitest with coverage
cd frontend && pnpm test:e2e                # Playwright, see frontend/e2e/README.md
```

- Before changing anything that is stored (a migration, replays, `RULES_REV`, saves, scorecards), add a sample made with the code from before: `samples/README.md`. Never change a sample to make a check pass.
- Browser tests find things by role and name. `frontend/e2e/known-problems.json` may only get shorter.
- After a deploy, put the live commit into `frontend/e2e/live-commit`.

## Key Design Principles

- **Trait objects for hot-swappability**: `Rules` and `Strategy` are trait objects (`Box<dyn Rules>`, `Box<dyn Strategy>`), allowing runtime selection without recompilation. This is the mechanism for rule/strategy variations.
- **Deterministic replay**: All randomness flows through a seedable RNG. Combined with `GameHistory`, any game can be reproduced exactly.
- **Parameterized grid**: Grid dimensions (rows × columns) are defined by the Rules trait, not hardcoded. Board state uses `Vec<Slot>` sized to `rows * cols`. Column operations are index-based.
- **Frontend is purely a consumer**: All game logic lives in Rust. The frontend never computes game state — it reads histories and stats from WASM (local play/simulation) or from the server (online multiplayer).
- **Serialization boundary**: The WASM↔JS boundary passes JSON-serialized structs. No complex bindings — keep the interface narrow. The server↔client boundary uses JSON over WebSocket.
- **Server is authoritative for online play**: The game server owns game state for multiplayer rooms. Clients send actions, server validates and broadcasts state updates.

## Card Representation

Cards use a compact representation: `i8` value (-2 to 12), with board slots tracked as `enum Slot { Hidden(i8), Revealed(i8), Cleared }`. The hidden value exists in the slot but is not visible to strategies (strategies see `VisibleSlot` — `Hidden` variant has no value). Grid size is determined by `Rules::num_rows()` and `Rules::num_cols()`; standard is 3×4=12 slots.
