# Skyjo Simulator

[![Rust CI](https://github.com/dantebarbieri/skyjo/actions/workflows/rust.yml/badge.svg)](https://github.com/dantebarbieri/skyjo/actions/workflows/rust.yml)
[![Server CI](https://github.com/dantebarbieri/skyjo/actions/workflows/server.yml/badge.svg)](https://github.com/dantebarbieri/skyjo/actions/workflows/server.yml)
[![Frontend CI](https://github.com/dantebarbieri/skyjo/actions/workflows/frontend.yml/badge.svg)](https://github.com/dantebarbieri/skyjo/actions/workflows/frontend.yml)
[![Docker Build](https://github.com/dantebarbieri/skyjo/actions/workflows/docker.yml/badge.svg)](https://github.com/dantebarbieri/skyjo/actions/workflows/docker.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

A web-based [Skyjo](https://magilano.com/en/products/skyjo) card game — play it in your browser or simulate thousands of games in seconds. Powered by a Rust engine compiled to WebAssembly.

**[Live Demo →](https://games.danteb.com/skyjo/)**

## Features

### Play
- **Local multiplayer** — play with friends on the same device (2–8 players)
- **Play vs bots** — challenge AI opponents using any of 11 strategies, or mix humans and bots
- **Online multiplayer** — create or join rooms by code, play in real time over WebSocket
- **Save & resume** — save your game to a file and pick up where you left off
- **PWA support** — install as an app, works offline

### Simulate
- **Bots against bots** — let them play up to 10,000 games and see who wins
- **11 AI strategies** — Random, Greedy, Gambler, Rusher, Defensive, Clearer, Mimic, Saboteur, Survivor, Statistician, and Genetic (neural network)
- **Extensible rules** — the engine supports alternate rule sets (currently Standard rules; the architecture allows adding variants like "Aunt Janet Rules")
- **Game replay** — step through any game turn-by-turn with an animated board
- **Shared replays** — turn a finished online game into a link anyone can open, with nobody's name but yours
- **Deterministic** — every simulation is seeded and fully reproducible

## Architecture

```
skyjo-core/     Rust library — game engine, simulation, 11 AI strategies
skyjo-wasm/     wasm-bindgen wrapper exposing the engine to JavaScript
skyjo-server/   Axum game server — WebSocket multiplayer, static file serving
frontend/       React + TypeScript + Tailwind CSS (Vite)
```

All game logic lives in Rust. The frontend is a pure consumer — it reads histories and stats from the WASM module (local play, simulation) or the game server (online multiplayer). Simulations run in a Web Worker so the UI stays responsive.

Both game engines use the explicitly version-pinned `chacha20::ChaCha12Rng`, not
`StdRng`, whose algorithm is allowed to change. Dependency upgrades must preserve
the RNG stream and sampling behavior: compare serialized seeded histories before
and after an upgrade, and keep the golden-history tests passing. The rand 0.10
migration was compared against 1,500 pre-upgrade games covering 2-8 players and all
11 strategies, with byte-identical histories.

Interactive games (local play and the server) draw each bot decision's randomness
from a fresh RNG seeded by the game seed and action count (`RngMode::PerDecision`,
`RULES_REV` 2), so a game rebuilt from its action log continues identically.
Batch simulations and older saved histories use `RngMode::Legacy`, one shared
stream, and replay exactly as before. Online games commit every action to
Postgres before broadcasting it and resume after a server restart.

For zero-loss deploys, pause writes first with
`docker exec <container> game-admin quiesce --ttl 120` and resume them with
`docker exec <container> game-admin release` (the pause auto-releases after its
TTL). Players see "Updating…" and their move goes through after release, with
paused time credited back to turn timers. On shutdown the server closes sockets
with code 1012 so clients reconnect straight away.

Deploy-gate commands (design §8.5):

- `docker exec <old> game-admin drain on|off` stops (or resumes) new games on
  the running server; games in progress continue. Drain lives in memory, so a
  new container starts with it off. With shared accounts enabled it also sets
  the accounts service's `games.accepting_new` (off while draining) and reports
  the result as `accepting_new` in its JSON (an `error` object if that call
  failed; `null` without accounts).
- `docker run --rm -e DATABASE_URL=… <candidate> game-admin check-compat` opens
  the live store read-only and replays every active game with the candidate
  build. It prints a JSON report and exits 1 if any game has a different
  `rules_rev` or doesn't reproduce its stored `state_hash`es (2 on errors).
  It never migrates: a store from before migration 006 has no game log, so
  it reports `"durable_log": false` with no active games and exits 0 (as does
  `export-replays`, with an empty export).
- `game-admin check-stored [--ids]` opens everything the store keeps with the
  candidate build: score sheets, replays (also played again from their logs),
  shared links, running games and lobbies. It only reads and prints counts,
  never names or room codes, and exits 1 if anything is wrong. The store must
  have had all of the candidate's migrations, so run it on a copy: see
  [Check a copy of the real database](#check-a-copy-of-the-real-database).
- `game-admin export-replays <dir>` (same setup) writes every stored replay
  bundle plus one built now for each finished game missing one, and an
  `index.json`. It exits 1 if any bundle couldn't be built.

### Shared accounts

Skyjo can use the shared accounts service (from
[dantebarbieri/game-accounts](https://github.com/dantebarbieri/game-accounts)).
It is **off unless `ACCOUNTS_INTERNAL_URL` is set**; without it the server and
frontend behave exactly as before.

| Variable | Where | Purpose |
|---|---|---|
| `ACCOUNTS_INTERNAL_URL` | server | Internal API base (e.g. `http://accounts:8080`); enables the integration |
| `ACCOUNTS_PUBLIC_URL` | server | Public issuer origin used to verify tokens (required when enabled) |
| `ACCOUNTS_GAME_ID` | server | Game id registered with the accounts service (default `skyjo`) |
| `ACCOUNTS_CREDENTIAL_FILE` / `ACCOUNTS_CREDENTIAL` | server | Game credential (secret); prefer the file form |
| `VITE_ACCOUNTS` | frontend build arg | `1` turns the browser client on; anything else keeps the UI unchanged |

The pages find accounts at `/accounts` on their own address, so the frontend needs
no URL. The server crates and the browser packages in `frontend/vendor/` share
one pin, in the root `Cargo.toml`: after changing it, run
`node scripts/vendor-accounts-packages.mjs` and `pnpm install` in `frontend/`.

When enabled:
- people without an account play casual rooms and party links by name, and are
  never made guests by opening a page. Matched rooms, `/api/me/rooms` and history
  need an account, and a bad token is refused, not treated as no account;
- while the server can't check tokens because accounts is unreachable, it answers
  503 `AccountsUnreachable` and closes the WebSocket with **1013**. The page
  tries again;
- room create/join accept `Authorization: Bearer <game token>` and bind the seat
  to the account, so no room session token is returned;
- account seats open the WebSocket without `?token=` and send
  `{"type":"Hello","token":…}` as the first frame; the server answers `Welcome`
  and closes with **4401** if the session is later revoked;
- games where every seat is an account (bots resolve to their bot profiles) are
  recorded in the accounts ledger as casual matches;
- the legacy `/api/auth/*`, `/api/users/me/*` and `/api/admin/users*` endpoints
  answer 410 Gone, while `password_hash` is kept for the rollback window;
- every page shows the shared `<accounts-header>` widget in a strip under the
  nav bar (`src/components/account-header.tsx`). It shows the account and offers
  Sign in, Continue as guest, Save account, Sign out and Account settings, and it replaces the
  nav bar's own sign-in controls.

### Features that are being removed

These are off unless the server is started with their setting. Nothing stored changes either way,
and a later release removes the code.

| Variable | Turns on again |
|---|---|
| `SKYJO_LEGACY_LOGIN=1` | Skyjo's own login, registration, setup, settings and admin pages with `/api/auth/*`, `/api/users/me/*` and `/api/admin/*`. While shared accounts are on, all but `/api/admin/settings` still answer 410 |
| `SKYJO_GENETIC_TRAINING=1` | Training and the saved networks of Genetic at `/rules/strategies/Genetic/manage`, with the model file in the data folder. Games use the fixed network either way |
| `SKYJO_GAME_LIST=1` | The list of everyone's games at `/leaderboard`. Off, `GET /api/games` gives callers only their own |

Empty, `0` and `false` leave them off. `GET /api/features` tells the pages. Off, those addresses stay
and say what replaced them, and `/leaderboard` also lists the caller's own games, because the history
in shared accounts begins later and has none of guests. Score sheets (`/leaderboard/:id`) and replays
open as before. `game-admin legacy-sync` needs none of these.

#### Legacy account migration (§14)

Existing Skyjo users move to shared accounts by claiming them with their old
password on the accounts site. Skyjo's database is only ever written by Skyjo:

1. Accounts side, after the scratch-restore gate (`scripts/restore-test.sh`)
   passes: `accounts-admin legacy import-skyjo --database-url-env SKYJO_DATABASE_URL --restore-verified`
   (a read-only `SELECT` of `users`).
2. Skyjo side: `docker exec <container> game-admin legacy-sync`. It pages
   `GET /internal/v1/legacy/skyjo/map` with the game credential and, in one
   transaction, fills `legacy_account_map`, sets `game_players.account_id`
   for those users' past seats, and copies moderator/admin levels into
   `skyjo_roles`. It needs `DATABASE_URL` and the `ACCOUNTS_*` variables (both
   already set in the server container), prints a JSON summary, and is
   idempotent: rerun it after each import and periodically as users claim.
   Mappings for users missing locally are skipped; a mapping that disagrees
   with an existing row is reported as a conflict (exit 1), never overwritten.

`users.password_hash` is never modified; it is dropped only after the 30-day
rollback window.

#### Party links

`/party/:id` (any UUID) seats everyone who opens it in the same casual room. The
first person creates it, and it grows as people join, up to 8. It works with or
without an account; `#name=Mom` suggests a name for players who are not signed
in. Once the room is gone, the same link starts a new one.

Players who leave the page keep their seat in a party lobby for 10 minutes, unless
the host kicks them. If the seat is gone when they return, the page joins the
party again under the same name.

#### Matchmaking

With accounts enabled, signed-in players get a **Find match** panel on
`/play/online` that queues them through the accounts service. **Rated** uses the
`skyjo:ffa` pool. **Casual** uses the games portal's own queue
(`/v1/matchmaking/casual`), so players find each other from either page, and the
match meets at a party link. `GET /api/matchmaking/config` reports whether
queueing is available and what to send: accounts pairs only identical requests,
and opens a rated match only under the same `variant` and `rules_version`.

For rated matches the server listens for the service's `CreateRoom` events and creates a
*matchmade* room with a reserved seat per account. Match links have the form
`/rooms/:code`, which is every room's page, and join the reserved seat
automatically. Turn alerts open the same page: a signed-in player with a seat
goes straight back to it on any device. Matchmade lobbies have no host: slot, rules and kick
controls are rejected, the game starts as soon as every seat has joined, and the
room is closed if seats are still empty at the join deadline.

Games against bots never earn or lose rating points. Queue fill seats bots only
in casual games, and the server refuses a rated `CreateRoom` request that
includes a bot seat with `bot_present`. A bot that takes over a forfeited rated
seat (below) is never a rated participant. Bot ratings stay on bot profiles and
seat badges for comparison.

Disconnects in **rated** (`skyjo:ffa`) games follow design §9.3: a player keeps
their seat for 120 s while it's their turn and 300 s otherwise. After that the
server records a forfeit in the accounts ledger and the default bot (Greedy)
plays the seat out so the others can finish. The leaver stays the rated
participant and ranks below every non-leaver, earliest leaver last, even if
they reconnect. While the accounts service is unhealthy (penalties not
allowed), nothing is forfeited and the grace restarts in full. Casual games keep
the room's disconnect-to-bot timeout and record no forfeits.

The `@danteb/accounts-*` packages aren't on npm, so `frontend/vendor/` holds
tarballs packed from a pinned game-accounts commit, installed through `file:`
dependencies. CI and Docker need no access to that repo for the frontend. To
update them, change the commit in `scripts/vendor-accounts-packages.mjs` (the
crates have their own in `Cargo.toml`), then run
`node scripts/vendor-accounts-packages.mjs` and `pnpm install` in `frontend/`.

**Bot accounts.** [`bots.json`](bots.json) lists the 11 room strategies with a
version, bot-account name, description and the `default` bot (Greedy, the
calibration anchor). Bot account names are unique across every game on the
accounts service, so Skyjo's carry a `-SJ` suffix (`Greedy-SJ`); profiles and
calibration still match bots by strategy id. The accounts owner creates or updates the 🤖 accounts
with `accounts-admin bots sync --manifest bots.json`. Bot seats resolve to the
profile whose strategy matches exactly, then by base strategy, so rooms that name
a former Genetic version (`Genetic:<name>`) use the Genetic account. Bump a bot's `version`
whenever its behavior changes; a test keeps the list in sync with
`available_strategies()`.

**Calibration.** [`calibration/skyjo-ffa.json`](calibration/skyjo-ffa.json)
holds the fitted starting ratings for the `skyjo:ffa` pool, and
[`skyjo-ffa.md`](calibration/skyjo-ffa.md) is its report. They come from the
`skyjo-calibrate` crate: 10,000 games × 5 seeds of 4-player mixed lineups,
Greedy anchored at 1500, with held-out, live-probe, synthetic-recovery and
golden-hash checks. Random (under 1% wins) is excluded. Genetic was added later
with `skyjo-calibrate add`, which rates one more bot and moves no other; its network
and how it was chosen are in [`genetic.md`](calibration/genetic.md). A file can't contain its own commit SHA,
so before import the deploy re-binds `engine_build` to the deployed commit.
`restamp` replays the golden run and refuses if the engine plays differently:

```sh
docker exec skyjo skyjo-calibrate restamp --engine-build "$GIT_SHA" \
  --file /usr/share/skyjo/calibration/skyjo-ffa.json --out /tmp/skyjo-ffa.json
accounts-admin calibration import /tmp/skyjo-ffa.json
```

The accounts service needs `ACCOUNTS_ENGINE_BUILD_SKYJO=$GIT_SHA` and
`ACCOUNTS_RULES_VERSION_SKYJO=2` (`skyjo_core::RULES_REV`). To refit after an
engine change, run `cargo run --release -p skyjo-calibrate -- run
--engine-build <sha>`, then `… -- add --bot Genetic`, and commit both files.

### Address

The site lives at `https://games.danteb.com/skyjo/`, beside the other games. The
proxy there removes `/skyjo`, so the server and nginx keep their root routes, and
the frontend adds it (`base` in `frontend/vite.config.ts`, `src/lib/paths.ts`).
All the games share one browser storage: names must start with `skyjo`, and a
full storage must not stop play.

Rate limits and room bans use the address in `X-Real-IP`, which `docker/nginx.conf`
sets and the server believes only from a private network. nginx never logs query
strings, since WebSocket URLs carry seat tokens. `scripts/smoke-frontend.sh`
checks a running nginx.

## Getting Started

### Docker (recommended)

Build and run the production image:

```bash
docker build -t skyjo .
docker run -p 8080:8080 skyjo
```

Then open [http://localhost:8080/skyjo/](http://localhost:8080/skyjo/).

### Docker Compose

```bash
docker compose up --build
```

The app is served at `/skyjo/` on port **8080** by default. Override with `PORT=3000 docker compose up --build`.

### Backup restore test

`scripts/restore-test.sh` restores a `skyjo_postgres` backup into a throwaway
`postgres:17-alpine` container and checks it: every migration and core table
is present, every `users` row still has its argon2 `password_hash` (the
account claim depends on it), `game_players` references are intact and, with
`--source-container`, row counts match the live database. With `--image` it
also runs `game-admin check-compat` on the copy as restored, boots
`skyjo-server` from that image against it (which applies any newer
migrations to the real data), and runs `check-compat` again on the migrated
copy. Only Docker is needed. It must pass before the
shared-accounts migration (design §13.4, §14).

```bash
scripts/restore-test.sh --dump /path/to/skyjo.sql.gz --image skyjo:live   # a nightly dump (.sql, .sql.gz, .sql.zst or pg_dump -Fc)
scripts/restore-test.sh --source-container skyjo-db --image skyjo:live    # dump the live container now
```

It exits 0 on pass, 1 on any failed check and 2 on usage errors; `--keep` leaves the scratch containers up.

#### Check a copy of the real database

Before each larger change, check that the new build opens everything people
have stored. Build its image, take a dump (or a nightly backup) and run one
command:

```bash
scripts/restore-test.sh --dump /path/to/skyjo.sql.gz --image skyjo:candidate
```

Everything happens in a throwaway container, so neither the dump nor the real
database changes. After the candidate has migrated the copy, `check-stored`
prints something like this:

```json
{
  "finished_games": 412,
  "stored_replays": 388,
  "replays_built_now": 0,
  "replay_links": 3,
  "running_games": 1,
  "saved_lobbies": 2,
  "problems": {}
}
```

To look into a problem, add `--keep` and run
`game-admin check-stored --ids` against the copy, which lists the internal IDs
of the games concerned. The script does not touch production by itself unless
you ask for `--source-container`, which only reads.

### Development

Prerequisites: [Rust](https://rustup.rs/), [wasm-pack](https://rustwasm.github.io/wasm-pack/installer/), [Node.js ≥ 22](https://nodejs.org/), and [pnpm](https://pnpm.io/).

1. **Build the WASM module**

   ```bash
   cd skyjo-wasm
   wasm-pack build --target web --out-dir ../frontend/pkg
   ```

2. **Install frontend dependencies**

   ```bash
   cd frontend
   pnpm install
   ```

3. **Start the game server** (for online multiplayer / the rest of the online game)

   ```bash
   cargo run --package skyjo-server -- --port 3001
   ```

4. **Start the dev server**

   ```bash
   cd frontend
   pnpm dev
   ```

   Vite will start at [http://localhost:5173/skyjo/](http://localhost:5173/skyjo/) with hot-module replacement. API requests are proxied to the game server on port 3001.

To rebuild WASM after Rust changes, re-run the `wasm-pack build` command above, or use `pnpm dev` from the repo root if the [dev skill](.copilot/skills/dev.md) is configured (it watches for Rust changes automatically).

### Lint & Test

```bash
# Rust
cargo fmt --all --check                        # format check (CI enforced)
cargo clippy --manifest-path skyjo-core/Cargo.toml -- -D warnings
cargo clippy --manifest-path skyjo-server/Cargo.toml -- -D warnings
cargo test --manifest-path skyjo-core/Cargo.toml
cargo test --manifest-path skyjo-server/Cargo.toml

# Frontend
cd frontend && pnpm lint                       # tsc --noEmit
cd frontend && pnpm test                       # Vitest
```

Browser tests, with their list of known layout and accessibility problems, are
described in [frontend/e2e/README.md](frontend/e2e/README.md). What older
versions stored and every version must open is in [samples/](samples/README.md).

To check the production build on the shared host in a real browser, at `/skyjo/` behind a
stand-in for the shared host, with an empty Postgres database:

```bash
cargo build -p skyjo-server
cd frontend
pnpm exec playwright install chromium webkit
VITE_ACCOUNTS=1 pnpm build
DATABASE_URL=postgres://... pnpm check:browser                    # or --browser webkit
```

`--screenshots <directory>` also saves pictures of the share dialog and a shared replay.

## License

MIT — see [LICENSE](LICENSE).

This project is not affiliated with Magilano GmbH.
