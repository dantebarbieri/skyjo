# Samples that must always open

What older versions of Skyjo left behind: databases, saves and scorecards. CI
opens all of them with every change, because people still have such data.
Nothing here is real. Older code played these games with made-up names, so
they can be public.

Never edit or remove a sample to make a check pass. If an old one cannot open
any more, people lose that data. Only Dante decides that something is not needed.

| Directory | What | Checked by |
| --- | --- | --- |
| `databases/` | A whole database as each version left it when it stopped, and what its games looked like (`.json`) | `skyjo-server/tests/samples.rs`, and `frontend/e2e` for the newest |
| `saves/` | Games on one device (`skyjo-play-save`, also the exported file): one unfinished and one finished, and where the old engine left each | `frontend/e2e/local.spec.ts` |
| `scorecards/` | Games with real cards (`skyjo-manual-games-v1`): one unfinished, one finished, one just begun | `frontend/e2e/scorecard.spec.ts` |

Files are named after the date and the commit whose code made them.

## What each database adds

| Commit | Migrations | New in it |
| --- | --- | --- |
| `08e806d` | 3 | Finished games in tables, with no log of moves |
| `7811b0a` | 4 | Lobbies kept over a restart |
| `1457e67` | 5 | The last version without a log of moves |
| `b2c38bd` | 6 | Logs of moves, replays, and games that go on after a restart |
| `0a178c9` | 7 | Accounts, and games on one device in the history |
| `5d2ab34` | 8 | Party links |
| `8171c4e` | 9 | Public game IDs |
| `cd35c96` | 10 | Shared replays |
| `c255b17` | 10 | The version that was live when these were made |

Each has a game without accounts, one with the old sign-in, one that a player
left, one interrupted in the middle of a round and one between rounds, and a
lobby. Later ones add a game with an account, one on one device, a party and a
shared replay.

Version 2 of the database is missing: migration 003 dropped its tables, so
nothing of it is left anywhere.

## Saves from before December 9, 2026

A save holds a seed and every move, so it opens right only while the same seed
deals the same cards. Two old changes broke that, in April and on December 9,
2026 (`b2c38bd`). Dante decided on December 31, 2026 that nobody needs saves from
before. They are refused in plain words, and never stand in the way of a new
game. `LOST` in `local.spec.ts` lists the samples, so that no newer save can
join them unnoticed.

`frontend/src/lib/save-age.ts` tells them apart:

| A save with | Written by | Opens |
| --- | --- | --- |
| `rules_rev` | Versions since this check | If it is the engine's `RULES_REV` |
| `client_game_id` or `started_at` | `0a178c9` (December 14) and later | Yes |
| Neither | `b2c38bd` (December 9) up to then, or older | Unless its moves prove that the cards or the bots were others |
| No `player_types` | `4b20f27` (April) | No |

## Adding a sample

Add one whenever something stored changes: a migration, the replay format, the
rules revision, a save or a scorecard. Make it with the code from **before**
the change, from a checkout of that commit:

```bash
# A database, with an empty one and pg_dump 17 or older at hand
cargo build -p skyjo-server         # in the old checkout
DATABASE_URL=postgres://... node samples/make/database.mjs --server old/target/debug/skyjo-server --name 2026-12-31-c255b17

# A save, with that version's wasm-pack output
node samples/make/saves.mjs --engine old/frontend/pkg --name 2026-12-31-c255b17 --types --meta

# A scorecard, with that version's source
node samples/make/scorecards.mjs --source old/frontend/src/lib/manual-scorecard.ts --name 2026-12-31-cc74cad
```

They need Node 24 and a built `frontend/pkg`. Two versions built in the same
Cargo target directory can be mixed up, so give each its own.
