// The shared host of the games, for tests: a proxy that serves the app at /skyjo/ with the prefix
// removed, as games.danteb.com does, with a stand-in portal, another game and accounts beside it.
import { createHash, generateKeyPairSync, randomUUID, sign } from 'node:crypto';
import { existsSync, readFileSync, statSync } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import { extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';

export const BASE = '/skyjo';
export const OTHER = '/flip7/';
export const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const DIST = join(ROOT, 'frontend/dist');

const TYPES = {
  '.css': 'text/css',
  '.html': 'text/html',
  '.ico': 'image/x-icon',
  '.js': 'text/javascript',
  '.png': 'image/png',
  '.svg': 'image/svg+xml',
  '.wasm': 'application/wasm',
  '.webmanifest': 'application/manifest+json',
};

export const freePort = () =>
  new Promise((resolve) => {
    const probe = net.createServer().listen(0, '127.0.0.1', () => {
      const { port } = probe.address();
      probe.close(() => resolve(port));
    });
  });

/** Has the server started here answered yet? */
export async function answering(api) {
  for (let i = 0; i < 200 && !(await fetch(`${api}/api/health`).catch(() => null))?.ok; i++) {
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

/** What docker/nginx.conf does for files: the file, 404 for a missing build asset, else the app shell. */
function serveFile(build, path, response) {
  const file = join(build, normalize(decodeURIComponent(path)));
  const found = file.startsWith(build) && existsSync(file) && statSync(file).isFile();
  if (!found && path.startsWith('/assets/')) return response.writeHead(404).end();
  const served = found ? file : join(build, 'index.html');
  response.writeHead(200, { 'content-type': TYPES[extname(served)] ?? 'application/octet-stream', 'cache-control': 'no-cache' });
  response.end(readFileSync(served));
}

async function bodyOf(request) {
  let body = '';
  for await (const chunk of request) body += chunk;
  return body;
}

/** The accounts service beside the game: who is signed in, and what it was asked. */
export function fakeAccounts() {
  const accounts = { account: null, down: false, match: { state: 'none' }, queued: [], sessions: [] };
  accounts.handle = async (path, request, response) => {
    const json = (body, status = 200) => response.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(body));
    if (accounts.down) return response.writeHead(502, { 'content-type': 'text/html' }).end('<h1>Bad gateway</h1>');
    if (path === '/login') return response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Sign in</title>');
    const action = /^\/v1\/session\/(ensure|guest|logout)$/.exec(path)?.[1];
    if (action && request.method === 'POST') {
      const { game, scope } = JSON.parse(await bodyOf(request));
      accounts.sessions.push({ action, game, scope });
      if (action === 'guest') accounts.account ??= { id: randomUUID(), name: 'Guest-7Q2K', kind: 'guest', flag: null };
      if (action === 'logout') accounts.account = null;
      if (!accounts.account) return json({ account: null });
      return json({ access_token: scope === 'game' && accounts.sign ? accounts.sign(accounts.account) : `${scope}-jwt`, expires_at: Math.floor(Date.now() / 1000) + 600, account: accounts.account });
    }
    if (request.headers.authorization !== 'Bearer accounts-jwt') return json({ error: 'unauthorized' }, 401);
    if (path === '/v1/me/games') return json([]);
    if (path.startsWith('/v1/me/reviews/skyjo/') && request.method === 'PUT') return json({});
    if (path === '/v1/matchmaking/state') return json(accounts.match);
    if (path === '/v1/matchmaking/queue' || path === '/v1/matchmaking/casual') {
      // As strict as the types of the real service, which refuses in plain text.
      const asked = JSON.parse(await bodyOf(request));
      const types = path.endsWith('casual') ? { game: 'string' } : { game: 'string', variant: 'string', pool: 'string', rated: 'boolean', rules_version: 'string' };
      if (Object.keys(asked).length !== Object.keys(types).length || Object.entries(types).some(([field, type]) => typeof asked[field] !== type)) {
        return response.writeHead(422, { 'content-type': 'text/plain' }).end('Failed to deserialize the JSON body');
      }
      accounts.queued.push(asked.pool ?? 'party');
      accounts.match = { state: 'queued', partition: { pool: asked.pool ?? 'party' } };
      return json({ state: 'queued' });
    }
    if (path === '/v1/events') return response.writeHead(200, { 'content-type': 'text/event-stream' }).write(': hello\n\n');
    json({ error: 'not_found' }, 404);
  };
  return accounts;
}

export const REPLAY = randomUUID();
const board = Array(12).fill({ Revealed: 3 });
const view = {
  num_players: 2, player_names: ['Ann', 'Bo'], num_rows: 3, num_cols: 4, round_number: 0, phase: 'Playing',
  current_player: 0, boards: [board, board], deck: [1, 2], discard_piles: [[7]], cumulative_scores: [36, 36],
};
const replayBundle = {
  replay_format: 1, game: 'skyjo', rules_rev: 2, engine_build: 'check',
  header: { seats: [{ seat: 0, display_name: 'Ann' }, { seat: 1, display_name: 'Bo' }], config: { rules_name: 'Standard', num_players: 2 }, outcome: null },
  steps: [{ idx: 0, label: 'Deal', view_after: view }],
};

/** The shared host. The game server has accounts off in `browser-check.mjs` until `checkSharing`, so what they add to it is imitated. */
export async function startHost(api, accounts, { build = DIST, frontend } = {}) {
  const host = { down: false, unreadable: false, requests: [], rooms: [], origin: '', site: '', close() {} };
  let visitors = 0;
  const page = (title) => `<!doctype html><title>${title}</title><h1>${title}</h1>`;
  const forward = (target, path, request, response) => {
    const { hostname, port } = new URL(target);
    // Another visitor each time, or this check would meet the rate limits.
    const visitor = `203.0.113.${(visitors = (visitors + 1) % 250)}`;
    const headers = { ...request.headers, 'x-real-ip': visitor, 'x-forwarded-for': visitor, 'x-forwarded-proto': 'http' };
    const upstream = http.request({ hostname, port, path, method: request.method, headers }, (answer) => {
      const cookies = answer.headers['set-cookie']?.map((cookie) => cookie.replace(/(;\s*path=)\//i, `$1${BASE}/`));
      response.writeHead(answer.statusCode, { ...answer.headers, ...(cookies && { 'set-cookie': cookies }) });
      answer.pipe(response);
    });
    upstream.on('error', () => (response.headersSent ? response.destroy() : response.writeHead(502).end()));
    request.pipe(upstream);
  };
  const answer = async (request, response) => {
    const { pathname, search } = new URL(request.url, 'http://host.invalid');
    host.requests.push(pathname);
    const html = (body) => response.writeHead(200, { 'content-type': 'text/html' }).end(body);
    const json = (body) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(body));
    if (pathname === '/') return html(page('Portal'));
    if (pathname === OTHER) return html(page('Flip 7'));
    if (pathname === BASE) return response.writeHead(302, { location: `${BASE}/` }).end();
    if (pathname.startsWith('/accounts/')) return accounts.handle(pathname.slice('/accounts'.length), request, response);
    if (!pathname.startsWith(`${BASE}/`)) return response.writeHead(404).end();
    if (host.down) return request.socket.destroy();
    const path = pathname.slice(BASE.length);
    if (path === '/api/matchmaking/config') return json({ ...(await (await fetch(api + path)).json()), enabled: true });
    if (path === '/api/me/rooms') return json(request.headers.authorization === 'Bearer game-jwt' ? host.rooms : []);
    if (host.unreadable && path.startsWith('/api/shared/')) return response.writeHead(422).end();
    if (path === `/api/replays/${REPLAY}`) return json(replayBundle);
    if (path.startsWith('/api/')) return forward(api, path + search, request, response);
    if (frontend) return forward(frontend, path + search, request, response);
    serveFile(build, path, response);
  };
  const server = http.createServer((request, response) => {
    answer(request, response).catch((error) => {
      // A page that closes may drop a request halfway.
      if (error.code !== 'ECONNRESET') throw error;
    });
  });
  server.on('upgrade', (request, socket, head) => {
    host.requests.push(request.url.split('?')[0]);
    if (host.down || !request.url.startsWith(`${BASE}/api/`)) return socket.destroy();
    socket.on('error', () => {});
    if (!request.url.includes('?token=') && !accounts.sign) {
      // An account's seat, while the server has no accounts: one that had would wait for a sign-in.
      const key = createHash('sha1').update(`${request.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`);
      socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${key.digest('base64')}\r\n\r\n`);
      return;
    }
    const { hostname, port } = new URL(api);
    const upstream = net.connect(port, hostname, () => {
      const headers = request.rawHeaders.map((part, i) => (i % 2 ? `${part}\r\n` : `${part}: `)).join('');
      upstream.write(`GET ${request.url.slice(BASE.length)} HTTP/1.1\r\n${headers}\r\n`);
      upstream.write(head);
      socket.pipe(upstream).pipe(socket);
    });
    upstream.on('error', () => socket.destroy());
    socket.on('close', () => upstream.destroy());
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  host.origin = `http://localhost:${server.address().port}`;
  host.site = host.origin + BASE;
  host.close = () => {
    server.close();
    server.closeAllConnections();
  };
  return host;
}

export const PASSWORD = 'check-password';
export const ISSUER = 'https://games.danteb.com';

/** The side of the accounts service that only game servers talk to: its key, and who is suspended. */
export async function startIssuer() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  const { x } = publicKey.export({ format: 'jwk' });
  const streams = new Set();
  const encode = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
  const event = (value) => `id: ${value.seq}\ndata: ${JSON.stringify(value)}\n\n`;
  const server = http.createServer((request, response) => {
    if (!request.url.startsWith('/internal/v1/events')) return response.writeHead(404).end();
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    response.write(event({ seq: 1, type: 'Snapshot', revoked_sids: [], suspended_accounts: [], keys: { keys: [{ kid: 'check', kty: 'OKP', crv: 'Ed25519', x }] } }));
    streams.add(response);
    const alive = setInterval(() => response.write(': alive\n\n'), 10_000);
    response.on('close', () => {
      clearInterval(alive);
      streams.delete(response);
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    sign: (account) => {
      const iat = Math.floor(Date.now() / 1000);
      const claims = { iss: ISSUER, sub: account.id, sid: randomUUID(), aud: 'skyjo', kind: account.kind, name: account.name, flag: null, iat, exp: iat + 600, kv: 1 };
      const text = `${encode({ alg: 'EdDSA', typ: 'JWT', kid: 'check' })}.${encode(claims)}`;
      return `${text}.${sign(null, Buffer.from(text), privateKey).toString('base64url')}`;
    },
    suspend: (id) => streams.forEach((stream) => stream.write(event({ seq: 2, type: 'Suspended', account_id: id }))),
    close: () => {
      server.close();
      server.closeAllConnections();
    },
  };
}

/** Answers every message of the game with the first legal move. Runs in the page and here. */
export function autoplay(socket) {
  let seat, ready;
  socket.addEventListener('message', ({ data }) => {
    const { state } = JSON.parse(data);
    const needed = state?.action_needed;
    if (!needed) return;
    // The server refuses more than a few messages a second.
    const say = (message) => setTimeout(() => socket.send(JSON.stringify(message)), 150);
    seat ??= socket.seat;
    if (needed.type === 'RoundOver') {
      if (ready !== state.round_number) say({ type: 'ReadyForNextRound' });
      ready = state.round_number;
      return;
    }
    if ((needed.player ?? -1) !== seat) return;
    const position = state.boards[seat].indexOf('Hidden');
    const type = { ChooseInitialFlips: 'InitialFlip', ChooseDraw: 'DrawFromDeck', ChooseDeckDrawAction: 'DiscardAndFlip' }[needed.type];
    if (type) say({ type: 'Action', action: type === 'DrawFromDeck' ? { type } : { type, position } });
  });
}
