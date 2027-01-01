# Browser tests

Real browsers, the built site and a real server with a database from
`samples/`. They test what people do and read, found by role and name, so they
should survive a new look.

```bash
cargo build -p skyjo-server
cd frontend
pnpm exec playwright install chromium webkit
VITE_ACCOUNTS=1 pnpm build
DATABASE_URL=postgres://... pnpm test:e2e            # or: pnpm test:e2e local --project=webkit
```

Each worker starts its own server on a free port and makes its own database,
which it drops afterward. The role in `DATABASE_URL` must be allowed to create
databases. `SKYJO_SERVER` names another server to test.

- `local`, `online`, `scorecard`, `history`: playing, by mouse and by keyboard,
  refreshing, a deploy in the middle of a game, and everything in `samples/`
- `start`: how many taps a game is away from the home page, invitations, the hands
  in the rules, and text at twice its size
- `layout`: every page that players see, at 320, 390, 667 (a phone on its
  side), 820, 1280 and 1440 px
- `phone`: a turn never scrolls on a phone, for 2 to 8 players
- `old-page`: the site that is live now, with the new server

`scripts/table.mjs` and `table.ts` know how to find cards, piles and turns. A
redesign that renames them only changes these two. `pnpm check:browser` is a
separate, older check of the shared host: offline use, caches, sign-in, party
links and sharing.

## Known problems

`known-problems.json` lists what was wrong when these tests came, by page,
problem, browser and width (`390-axe`, `390-dark` and `1440-axe` are axe, in
light, dark and light). The list may only get shorter:

- A problem that is not on it fails. Fix it.
- In CI, a problem on it that is gone fails too. Take it off:

```bash
gh run download <run> --pattern 'found-*' --dir /tmp/found   # in frontend/
pnpm known-problems /tmp/found
```

Use the results from CI, because fonts differ between systems. Numbers, cards
and room codes are written as `#` or `(a card)`. The header is the same on
every page, so its problems are only under `rules` and `online-signed-in`.
The list is empty now, and should stay so.
"The page" under `region` means that content is outside any landmark.

`--add` also puts new problems on the list. That is for a new page or a
new check, and for a problem that only changed its name. Say so in the pull
request.

## After a deploy

Put the commit that is live into `live-commit`. The "Old Page, New Server" job
builds that version, runs its own `check:browser` against the new server, and
restarts the server under an open game. An old page can stay open for days, so
the server must keep everything it asks for until that version is no longer
live. In particular, move `live-commit` past a version that still uses
something before the server drops it.
