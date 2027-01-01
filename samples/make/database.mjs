// Plays games on a server of an older version and keeps its database as a sample. See ../README.md.
//
//   DATABASE_URL=postgres://.../empty node samples/make/database.mjs --server BINARY --name NAME
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { zstdCompressSync } from 'node:zlib';
import { answering, freePort, ISSUER, ROOT, startIssuer } from '../../frontend/scripts/host.mjs';
import { initSync, apply_action, apply_bot_action, create_interactive_game } from '../../frontend/pkg/skyjo_wasm.js';

const pg = createRequire(join(ROOT, 'frontend/package.json'))('pg');
const { values: options } = parseArgs({ options: { server: { type: 'string' }, name: { type: 'string' } } });
const url = process.env.DATABASE_URL;
const db = new pg.Client(url);
await db.connect();
const existing = await db.query("SELECT 1 FROM information_schema.tables WHERE table_schema = 'public'");
if (existing.rowCount) throw new Error('DATABASE_URL must be an empty database');

const data = mkdtempSync(join(tmpdir(), 'skyjo-sample-'));
const [port, admin] = [await freePort(), await freePort()];
const api = `http://127.0.0.1:${port}`;
const issuer = await startIssuer();
const env = { PATH: process.env.PATH, DATABASE_URL: url, SKYJO_JWT_SECRET: 'sample', SKYJO_ADMIN_ADDR: `127.0.0.1:${admin}`, RUST_LOG: 'error' };
const start = (more) => spawn(options.server, ['--port', String(port), '--data-dir', data], { env: { ...env, ...more }, stdio: 'inherit' });
/** As `docker stop` does, so lobbies are saved too. */
const stop = (server) => new Promise((resolve) => server.on('exit', resolve).kill('SIGTERM'));
let server = start();

let visitors = 0;
/** Asks as a new visitor each time, because of the rate limits. */
async function ask(method, path, body, token) {
  const visitor = `203.0.113.${++visitors % 250}`;
  const headers = { 'content-type': 'application/json', 'x-real-ip': visitor, 'x-forwarded-for': visitor, ...(token && { authorization: `Bearer ${token}` }) };
  const response = await fetch(api + path, { method, headers, body: body && JSON.stringify(body) });
  const text = await response.text();
  if (!response.ok) throw Object.assign(new Error(`${method} ${path}: ${response.status} ${text}`), { status: response.status });
  return text ? JSON.parse(text) : null;
}
/** Whether this version has the endpoint at all. */
const has = (path) => fetch(api + path, { method: 'POST' }).then(({ status, headers }) => status !== 404 || !!headers.get('content-type')?.includes('json'));

/** Takes a seat and answers the game until `enough` says so or it is over. */
function sit(code, seat, { token, account, start, enough = () => false }) {
  const person = { state: null, over: false };
  const socket = new WebSocket(`${api.replace('http', 'ws')}/api/rooms/${code}/ws${token ? `?token=${token}` : ''}`);
  const say = (message) => setTimeout(() => socket.readyState === 1 && socket.send(JSON.stringify(message)), 120);
  let answered = '';
  person.done = new Promise((resolve, reject) => {
    socket.addEventListener('error', () => reject(new Error(`socket of seat ${seat} in ${code}`)));
    socket.addEventListener('open', () => {
      if (account) socket.send(JSON.stringify({ type: 'Hello', token: account }));
      if (start) setTimeout(() => start(say), 300);
      // Changing the table takes everyone's ready back.
      else setTimeout(() => say({ type: 'SetReady', ready: true }), 1000);
    });
    socket.addEventListener('message', ({ data: text }) => {
      const message = JSON.parse(text);
      if (message.type === 'Error' && !/unknown variant/.test(text)) console.error(code, seat, text);
      const state = message.state;
      const needed = state?.action_needed;
      if (!needed) return;
      person.state = state;
      if (needed.type === 'GameOver') return resolve();
      if (enough(state)) return resolve();
      const key = JSON.stringify([needed, state.boards, state.round_number]);
      if (key === answered) return;
      answered = key;
      if (needed.type === 'RoundOver') {
        say({ type: 'ReadyForNextRound' });
        return say({ type: 'ContinueRound' });
      }
      if ((needed.player ?? -1) !== seat) return;
      const position = state.boards[seat].indexOf('Hidden');
      const type = { ChooseInitialFlips: 'InitialFlip', ChooseDraw: 'DrawFromDeck', ChooseDeckDrawAction: needed.drawn_card < 3 ? 'KeepDeckDraw' : 'DiscardAndFlip' }[needed.type];
      if (type) say({ type: 'Action', action: type === 'DrawFromDeck' ? { type } : { type, position } });
    });
  });
  // Older servers stop without closing sockets, which only matters to who still waits.
  person.done.catch(() => {});
  person.leave = () => socket.close();
  return person;
}

/** The server announces the end of a game before it has saved it. */
async function saved(code) {
  const find = "SELECT 1 FROM games g JOIN game_states s ON s.id = g.game_state_id WHERE g.room_code = $1 AND s.name = 'completed'";
  for (let i = 0; !(await db.query(find, [code])).rowCount; i++) {
    if (i === 100) throw new Error(`${code} was not saved`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

/** A game for three: the host, a friend without an account, and the computer. */
async function play(names, { account, enough, friendLeaves } = {}) {
  const made = await ask('POST', '/api/rooms', { player_name: names[0], num_players: 3 }, account);
  const code = made.room_code;
  const joined = await ask('POST', `/api/rooms/${code}/join`, { player_name: names[1] });
  const host = sit(code, 0, {
    token: made.session_token || undefined,
    account: made.session_token ? undefined : account,
    enough,
    start: (say) => {
      say({ type: 'ConfigureSlot', slot: 2, player_type: 'Bot:Greedy' });
      say({ type: 'SetTurnTimer', secs: null });
      setTimeout(() => say({ type: 'StartGame' }), 1500);
    },
  });
  const friend = sit(code, joined.player_index, { token: joined.session_token, enough: friendLeaves ?? enough });
  if (friendLeaves) friend.done.then(() => friend.leave());
  await host.done;
  if (host.state.action_needed.type === 'GameOver') await saved(code);
  return { code, host, friend, tokens: [made.session_token || null, joined.session_token] };
}

const midTurn = (state) => state.boards[0].filter((slot) => slot !== 'Hidden').length > 5 && state.action_needed.type === 'ChooseDraw' && state.action_needed.player === 0;
const roundOver = (state) => state.action_needed.type === 'RoundOver';
const finished = [], running = [];
const keep = (kind, { code, host, tokens }, more) =>
  finished.push({ kind, room_code: code, names: host.state.player_names, final_scores: host.state.action_needed.final_scores, tokens, ...more });

try {
  await answering(api);
  const password = 'sample-password';
  // Versions since January 2027 have no sign-in of their own.
  const legacy = await ask('POST', '/api/auth/setup', { username: 'sample', password, confirm_password: password, display_name: null })
    .then(() => ask('POST', '/api/auth/login', { username: 'sample', password }))
    .then((answer) => answer.access_token, (error) => { if (error.status !== 410) throw error; });
  const ada = { id: randomUUID(), name: 'Sample Ada', kind: 'full' };
  // Turning shared accounts on ends the old sign-in, so its game comes first.
  const old = legacy && await play(['Sample Cleo', 'Sample Dan'], { account: legacy });
  const withAccounts = await has('/api/history/local');
  await stop(server);
  server = start({ ACCOUNTS_INTERNAL_URL: issuer.url, ACCOUNTS_PUBLIC_URL: ISSUER, ACCOUNTS_CREDENTIAL: 'sample' });
  await answering(api);
  const account = withAccounts ? issuer.sign(ada) : undefined;

  const [plain, left, own] = await Promise.all([
    play(['Sample Ann', 'Sample Ben']),
    play(['Sample Eve', 'Sample Flo'], { friendLeaves: (state) => state.round_number === 0 && state.action_needed.type === 'ChooseDraw' }),
    withAccounts && play(['', 'Sample Gus'], { account }),
  ]);
  keep('anonymous', plain);
  if (old) keep('legacy user', old);
  keep('friend left', left);
  if (own) keep('account', own, { account: ada.id });

  if (withAccounts) {
    initSync({ module: readFileSync(join(ROOT, 'frontend/pkg/skyjo_wasm_bg.wasm')) });
    const config = { num_players: 2, player_names: ['Sample Ada', 'Greedy'], player_types: ['Human', 'Bot:Greedy'], rules: 'Standard', seed: 20 };
    const game = JSON.parse(create_interactive_game(JSON.stringify(config)));
    const actions = [];
    let state = game.state;
    while (state.action_needed.type !== 'GameOver') {
      const next = { type: 'ContinueToNextRound' };
      const done = JSON.parse(state.action_needed.type === 'RoundOver' ? apply_action(game.game_id, JSON.stringify(next)) : apply_bot_action(game.game_id, 'Greedy'));
      actions.push(done.action ?? next);
      state = done.state;
    }
    const at = (minutes) => new Date(Date.now() - minutes * 60_000).toISOString();
    const saved = await ask('POST', '/api/history/local', {
      schema: 1, client_game_id: randomUUID(), rules_rev: 2, engine_build: 'skyjo-wasm/sample', started_at: at(10), ended_at: at(1), human_seat: 0, record: { config, actions },
    }, account);
    finished.push({ kind: 'on one device', local_ref: saved.local_ref, names: config.player_names, final_scores: state.action_needed.final_scores, tokens: [], account: ada.id });
  }

  // Interrupted in the middle of a round, and between two.
  for (const [kind, enough] of [['mid turn', midTurn], ['round over', roundOver]]) {
    let room;
    // A game can end with its first round.
    do room = await play(['Sample Hal', 'Sample Ida'], { enough });
    while (room.host.state.action_needed.type === 'GameOver');
    await new Promise((resolve) => setTimeout(resolve, 500));
    running.push({ kind, room_code: room.code, tokens: room.tokens, round_number: room.host.state.round_number, needs: room.host.state.action_needed.type, scores: room.host.state.cumulative_scores, names: room.host.state.player_names });
  }
  const lobby = await ask('POST', '/api/rooms', { player_name: 'Sample Jo', num_players: 2 });
  let party = null;
  if (await has('/api/party/x')) {
    const id = randomUUID();
    party = { party_id: id, ...(await ask('POST', `/api/party/${id}`, { player_name: 'Sample Kit' })) };
  }

  const table = async (name) => (await db.query('SELECT to_regclass($1) IS NOT NULL AS there', [name])).rows[0].there;
  const log = await table('game_rooms');
  for (const game of [...finished, ...running]) {
    const where = game.local_ref ? ['id', game.local_ref] : ['room_code', game.room_code];
    game.local_ref ??= (await db.query(`SELECT id FROM games WHERE ${where[0]} = $1`, [where[1]])).rows[0]?.id;
    if (log) game.actions = (await db.query('SELECT count(*)::int AS n FROM game_actions WHERE local_ref = $1', [game.local_ref])).rows[0].n;
  }
  const mine = finished.find(({ kind }) => kind === 'account');
  let share = null;
  if (mine && (await table('game_accounts.replay_shares'))) share = await ask('POST', `/api/replays/${mine.local_ref}/share`, {}, account);

  const migrations = (await db.query('SELECT name FROM _migrations ORDER BY name')).rows.map(({ name }) => name);
  // A lobby is kept only while someone is in it.
  for (const seat of [lobby, party]) if (seat) await new Promise((resolve) => sit(seat.room_code, 0, { token: seat.session_token, start: resolve }));
  await stop(server);
  const dump = execFileSync('pg_dump', ['--no-owner', '--no-privileges', '--inserts', '-d', url], { maxBuffer: 1 << 28, env: { ...process.env, PGTZ: 'UTC' } })
    .toString()
    .replace(/^(SELECT pg_catalog\.set_config\('search_path'.*|\\(un)?restrict .*|SET transaction_timeout.*)\n/gm, '');
  const file = join(ROOT, 'samples/databases', options.name);
  writeFileSync(`${file}.sql.zst`, zstdCompressSync(Buffer.from(dump), { params: { 100: 19 } }));
  writeFileSync(`${file}.json`, `${JSON.stringify({ migrations: migrations.length, finished, running, lobby: { room_code: lobby.room_code, saved: dump.includes(`INSERT INTO public.room_snapshots VALUES ('${lobby.room_code}'`) }, party, share }, null, 2)}\n`);
  console.log(`${options.name}: ${finished.length} finished, ${running.length} running, ${migrations.length} migrations, share ${JSON.stringify(share)}`);
} finally {
  server.kill();
  issuer.close();
  await db.end();
  rmSync(data, { recursive: true, force: true });
}
process.exit(0);
