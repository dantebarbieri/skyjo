// Drives the production build in a real browser, behind a proxy that serves it at /skyjo/ with the
// prefix removed, as games.danteb.com does. Beside it are a stand-in portal at /, another game at
// /flip7/ and an accounts service at /accounts/, to show that this game leaves them alone. Needs
// `VITE_ACCOUNTS=1 pnpm build`, a server (`cargo build -p skyjo-server`), a Postgres database it may
// fill (DATABASE_URL) and a browser (`pnpm exec playwright install chromium`).
//
//   pnpm check:browser [--browser webkit] [--server path/to/skyjo-server]
//                      [--frontend http://127.0.0.1:8090]
//
// `--frontend` tests a running nginx with docker/nginx.conf instead of serving dist/ from here. Its
// /api/ is not used: that always goes to the server started here.
import { spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import * as playwright from 'playwright';

const root = fileURLToPath(new URL('../../', import.meta.url));
const build = join(root, 'frontend/dist');
const BASE = '/skyjo';
const OTHER = '/flip7/';
const { values: options } = parseArgs({
  options: {
    browser: { type: 'string', default: 'chromium' },
    server: { type: 'string', default: join(root, 'target/debug/skyjo-server') },
    frontend: { type: 'string' },
  },
});
for (const [ok, problem] of [
  [existsSync(join(build, 'index.html')), 'dist/ is missing; run: VITE_ACCOUNTS=1 pnpm build'],
  [existsSync(options.server), `${options.server} is missing; run: cargo build -p skyjo-server`],
  [process.env.DATABASE_URL, 'DATABASE_URL is not set'],
]) {
  if (!ok) {
    console.error(problem);
    process.exit(1);
  }
}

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

const freePort = () =>
  new Promise((resolve) => {
    const probe = net.createServer().listen(0, '127.0.0.1', () => {
      const { port } = probe.address();
      probe.close(() => resolve(port));
    });
  });

/** What docker/nginx.conf does for files: the file, 404 for a missing build asset, else the app shell. */
function serveFile(path, response) {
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
function fakeAccounts() {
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
      return json({ access_token: `${scope}-jwt`, expires_at: Math.floor(Date.now() / 1000) + 600, account: accounts.account });
    }
    if (request.headers.authorization !== 'Bearer accounts-jwt') return json({ error: 'unauthorized' }, 401);
    if (path === '/v1/me/games') return json([]);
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

const REPLAY = randomUUID();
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

/** The shared host. The game server here has accounts off, so what they add to it is imitated. */
async function startHost(api, accounts) {
  const host = { down: false, requests: [], rooms: [] };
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
    if (path === `/api/replays/${REPLAY}`) return json(replayBundle);
    if (path.startsWith('/api/')) return forward(api, path + search, request, response);
    if (options.frontend) return forward(options.frontend, path + search, request, response);
    serveFile(path, response);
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
    if (!request.url.includes('?token=')) {
      // An account's seat: a server with accounts opens the socket and waits for a sign-in.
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

let failed = 0;
function check(ok, what, detail = '') {
  if (!ok) failed += 1;
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}${!ok && detail ? `: ${detail}` : ''}`);
}

const button = (page, name) => page.getByRole('button', { name, exact: true });
const nameBox = (page) => page.getByPlaceholder('Your Name');
const linksOf = (page) => page.$$eval('a[href]', (links) => links.filter((link) => link.origin === location.origin).map((link) => link.pathname));
const inside = (path) => path === '/' || path.startsWith(`${BASE}/`) || path.startsWith('/accounts/');
const ROOM = /\/skyjo\/rooms\/([A-Z0-9]{6})$/;

/** Creates a room from the open online page and gives its code. */
async function createRoom(page, name) {
  await button(page, 'Create Room').click();
  if (name) await nameBox(page).fill(name);
  await button(page, 'Create').click();
  await page.waitForURL(ROOM);
  return ROOM.exec(page.url())[1];
}

/** The cards and piles a player may click grow under the mouse. */
const OFFERS = '[class*="hover:scale-1"][class*="cursor-pointer"]';

/** Clicks whatever the game offers until `done`. */
async function playUntil(page, done) {
  for (let i = 0; i < 200; i++) {
    if (await done()) return true;
    await page.evaluate((selector) => {
      const offers = [...document.querySelectorAll(selector)];
      const start = [...document.querySelectorAll('button')].find((el) => el.textContent === 'Start Playing');
      (start ?? offers[Math.floor(Math.random() * offers.length)])?.click();
    }, OFFERS);
    await page.waitForTimeout(100);
  }
  return false;
}

/** Starts a game against the computer and plays until the bot has moved too. */
async function playTheComputer(page) {
  await page.evaluate(() => localStorage.removeItem('skyjo-play-save'));
  await page.goto(`${page.site}/play/local`);
  await page.getByRole('combobox').nth(3).click();
  await page.getByRole('option', { name: /Greedy/ }).first().click();
  await button(page, 'Start New Game').click();
  // Two flips each, then at least one whole turn each.
  return playUntil(page, () => page.evaluate(() => (JSON.parse(localStorage.getItem('skyjo-play-save') ?? '{}').actions?.length ?? 0) >= 9));
}

async function checkSite(browser, host, accounts) {
  const { origin, site } = host;
  const errors = [];
  const open = async (context) => {
    const page = await context.newPage();
    page.site = site;
    page.on('pageerror', (error) => errors.push(String(error)));
    return page;
  };
  const first = await browser.newContext();
  const ann = await open(first);

  // What another game left in the browser.
  await ann.goto(`${origin}/`);
  await ann.evaluate(async () => {
    await (await caches.open('flip7-1')).put('/flip7/x', new Response('kept'));
    localStorage.setItem('flip7-save', 'kept');
  });

  await ann.goto(site);
  await ann.waitForURL(`${site}/rules`);
  check(true, 'home opens');
  check((await ann.getByRole('link', { name: 'All games' }).first().getAttribute('href')) === '/', '"All games" leads to the portal');
  check((await linksOf(ann)).every(inside), 'home links stay inside the game', (await linksOf(ann)).join());

  await ann.evaluate(() => navigator.serviceWorker.ready);
  const worker = await ann.evaluate(async () => ({
    scopes: (await navigator.serviceWorker.getRegistrations()).map((registration) => registration.scope),
    caches: await caches.keys(),
  }));
  check(worker.scopes.join() === `${site}/`, 'the worker is scoped to the game', worker.scopes.join());
  check(worker.caches.includes('flip7-1') && worker.caches.every((name) => /^(flip7|skyjo)-/.test(name)), 'caches are named after their game', worker.caches.join());

  check(await playTheComputer(ann), 'local game: the computer answers a move');
  await ann.reload();
  await button(ann, 'Resume Saved Game').click();
  await ann.getByText('Bot Speed:').waitFor();
  check(true, 'local game: resumed after a refresh');

  await ann.goto(`${site}/simulator`);
  await button(ann, 'Run & Save Histories').click();
  await ann.getByText('Win Rate').first().waitFor();
  await ann.waitForFunction(() => localStorage.getItem('skyjo_cache_index'));
  check(true, 'simulator runs and keeps its result');

  await ann.goto(`${site}/play/online`);
  const code = await createRoom(ann, 'Ann');
  await ann.evaluate(() => {
    navigator.clipboard.writeText = async (text) => { window.copied = text; };
  });
  await button(ann, 'Copy Link').click();
  const invite = await ann.evaluate(() => window.copied);
  check(invite === `${site}/rooms/${code}`, 'invitation link', invite);
  const bo = await open(await browser.newContext());
  await bo.goto(invite);
  await nameBox(bo).fill('Bo');
  await button(bo, 'Join').click();
  await button(bo, 'Ready Up').click();
  await button(ann, 'Start Game').click();
  const mayMove = (page) => page.locator(OFFERS).count();
  await ann.waitForFunction(() => !document.body.innerText.includes('Start Game'));
  let turns = 0;
  for (let i = 0; i < 30 && turns < 5; i++) {
    for (const page of [ann, bo]) {
      if (!(await mayMove(page))) continue;
      const before = await page.evaluate(() => document.body.innerText);
      await playUntil(page, async () => (await page.evaluate(() => document.body.innerText)) !== before);
      turns += 1;
    }
    await ann.waitForTimeout(150);
  }
  check(turns >= 5, 'online game: both play over a WebSocket', `${turns} moves`);
  const boardOf = (page) => page.evaluate(() => /Connected/.test(document.body.innerText) && !/Join Room/.test(document.body.innerText));
  await bo.reload();
  await bo.getByText('Connected', { exact: true }).waitFor();
  check((await boardOf(bo)) && bo.url() === invite, 'online game: rejoined after a refresh', bo.url());
  await bo.goto(`${site}/play/online/${code}`);
  await bo.waitForURL(invite);
  check(true, 'online game: the old room address leads to the new one');
  await bo.goto(`${site}/play/online`);
  await bo.waitForURL(invite);
  check(true, 'online game: "Play Online" goes back to it');

  const party = `${site}/party/${randomUUID()}`;
  const cy = await open(await browser.newContext());
  await cy.goto(`${party}#name=Cy`);
  await cy.waitForURL(ROOM);
  const di = await open(await browser.newContext());
  await di.goto(`${party}#name=Di`);
  await di.waitForURL(cy.url());
  await cy.getByText('Di').first().waitFor();
  check(true, 'party link seats both players in one room');

  await di.goto(`${site}/replay/${REPLAY}`);
  await di.getByTestId('step-label').waitFor();
  check(true, 'replay link in a fresh browser');

  for (const path of ['/rules', '/rules/strategies', '/rules/strategies/Greedy', '/rules/strategies/Genetic', '/play', '/play/local', '/simulator', '/leaderboard', '/login']) {
    await di.goto(site + path);
    await di.reload();
    await di.locator('h1, h2, [data-slot=card-title]').first().waitFor();
    check((await linksOf(di)).every(inside), `${path} opens directly`, (await linksOf(di)).join());
  }

  const signIn = await di.evaluate(async (password) => {
    const ask = async (path, body) => (await fetch(`/skyjo/api/auth/${path}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })).status;
    return [await ask('login', { username: 'check', password }), await ask('refresh', {})];
  }, PASSWORD);
  const cookies = (await di.context().cookies()).filter(({ name }) => name === 'refresh_token');
  check(signIn.join() === '200,200' && cookies.length === 1 && cookies[0].path === `${BASE}/api/auth`, 'old sign-in: its cookie stays under the game', JSON.stringify([signIn, cookies.map((c) => c.path)]));

  const keys = await ann.evaluate(() => [...Object.keys(localStorage), ...Object.keys(sessionStorage)]);
  check(keys.includes('flip7-save'), "another game's storage is kept");
  const foreign = keys.filter((key) => key !== 'flip7-save' && !/^skyjo[-_]/.test(key));
  check(foreign.length === 0, 'storage names start with the game', foreign.join());

  for (const path of ['/', OTHER]) {
    await ann.goto(origin + path);
    check(await ann.evaluate(() => navigator.serviceWorker.controller === null), `the worker does not control ${path}`);
  }

  check(errors.length === 0, 'no page errors', errors.join(' | '));
  await ann.goto(`${site}/rules`);
  await ann.waitForFunction(() => navigator.serviceWorker.controller);
  host.down = true;
  accounts.down = true;
  await ann.reload();
  await ann.getByRole('link', { name: 'Simulator' }).first().waitFor();
  check(true, 'offline: a page reloads');
  await ann.goto(`${site}/rooms/ABC234`);
  await ann.getByText('Server unavailable').waitFor();
  check(true, 'offline: a deep link gets the app');
  check(await playTheComputer(ann), 'offline: the computer answers a move');
  host.down = false;
  accounts.down = false;

  const kept = await ann.evaluate(async () => {
    const urls = [];
    for (const name of await caches.keys()) {
      if (name.startsWith('skyjo-')) for (const request of await (await caches.open(name)).keys()) urls.push(new URL(request.url).pathname);
    }
    return { urls, other: (await caches.keys()).includes('flip7-1') };
  });
  check(kept.other, "the worker keeps another game's cache");
  check(kept.urls.length > 10 && kept.urls.every((path) => /^\/skyjo\/(?!skyjo|api)/.test(path)), "the worker's cache holds only this game's files", kept.urls.join());
  check(!accounts.sessions.some(({ action }) => action === 'guest'), 'playing by name makes no guest');
}

/** Signed out, signed in, a guest, an ended session, and accounts out of reach. */
async function checkAccounts(browser, host, accounts) {
  const { origin, site } = host;
  const context = await browser.newContext();
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(String(error)));
  /** The `Authorization` of each request for a seat. */
  const seats = [];
  page.on('request', (request) => {
    if (request.method() === 'POST' && /\/api\/(rooms|party)/.test(request.url())) seats.push(request.headers().authorization ?? '');
  });
  const guests = () => accounts.sessions.filter(({ action }) => action === 'guest').length;
  const bar = page.locator('accounts-header');
  const lobby = async () => {
    await page.evaluate(() => sessionStorage.clear());
    await page.goto(`${site}/play/online`);
  };
  /** What the sign-in page does when it is done, in another tab. */
  const signInElsewhere = async (account) => {
    accounts.account = account;
    const tab = await context.newPage();
    await tab.goto(`${origin}/accounts/login`);
    await tab.evaluate(() => new BroadcastChannel('accounts-session-invalidated').postMessage({ type: 'clear' }));
    await tab.waitForTimeout(200);
    await tab.close();
  };
  /** The address and first message of the next socket. */
  const nextSocket = () => page.waitForEvent('websocket').then(async (socket) => [socket.url(), String((await socket.waitForEvent('framesent')).payload)].join(' '));
  const helloIn = (code) => `${site.replace('http', 'ws')}/api/rooms/${code}/ws ${JSON.stringify({ type: 'Hello', token: 'game-jwt' })}`;
  const ada = { id: randomUUID(), name: 'Ada', kind: 'full', flag: null };

  accounts.sessions.length = 0;
  for (const path of ['/rules', '/play/local', '/simulator', `/replay/${REPLAY}`, '/play/online']) {
    await page.goto(site + path);
    await bar.getByRole('link', { name: 'Sign in' }).waitFor();
  }
  const asked = accounts.sessions.every(({ action, game }) => action === 'ensure' && game === 'skyjo');
  check(asked && guests() === 0, 'signed out: opening the game only asks who is signed in', JSON.stringify(accounts.sessions));
  const target = new URL(await page.getByRole('link', { name: 'sign in', exact: true }).last().getAttribute('href'), origin);
  check(target.pathname === '/accounts/login' && target.searchParams.get('return_to') === `${BASE}/play/online`, 'signed out: "sign in" comes back to the lobby', target.href);
  const code = await createRoom(page, 'Ann');
  await button(page, 'Ready Up').or(button(page, 'Leave')).first().waitFor();
  check(seats.join('|') === '', 'signed out: a room is created by name, without a token', seats.join('|'));

  // A turn alert opens the room's address, on a device that has never seen the game.
  host.rooms = [{ room_code: code, player_index: 0, phase: 'in_game' }];
  await page.evaluate(() => sessionStorage.clear());
  await page.goto(`${site}/rooms/${code}`);
  const offer = page.getByText('If your account already has a seat here').getByRole('link', { name: 'sign in' });
  await offer.waitFor();
  const back = new URL(await offer.getAttribute('href'), origin).searchParams.get('return_to');
  check(back === `${BASE}/rooms/${code}`, 'alert, signed out: "sign in" comes back to the room', back);
  let socket = nextSocket();
  await signInElsewhere(ada);
  check((await socket) === helloIn(code), 'alert, signed out: signing in goes back to the seat', await socket);

  seats.length = 0;
  const mine = { room_code: 'ZZZZZZ', session_token: 'anonymous', player_index: 1 };
  await page.evaluate((seat) => {
    sessionStorage.clear();
    sessionStorage.setItem('skyjo-online-seat-ZZZZZZ', JSON.stringify(seat));
    sessionStorage.setItem('skyjo-online-room', 'ZZZZZZ');
  }, mine);
  socket = nextSocket();
  await page.goto(`${site}/rooms/${code}`);
  check((await socket) === helloIn(code) && seats.length === 0, 'alert, signed in: goes straight back to the seat', await socket);
  check(page.url() === `${site}/rooms/${code}`, 'alert: the page keeps the address that alerts look for', page.url());
  const other = await page.evaluate(() => sessionStorage.getItem('skyjo-online-seat-ZZZZZZ'));
  check(other === JSON.stringify(mine), 'alert: a seat without an account in another room is kept', String(other));
  const where = await page.evaluate(() => new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = (event) => resolve(event.data);
    navigator.serviceWorker.dispatchEvent(new MessageEvent('message', { data: { type: 'accounts:where' }, ports: [port2] }));
  }));
  check(where === `${BASE}/rooms/${code}`, 'alert: an open room answers where it is', where);

  accounts.account = null;
  await page.evaluate(() => dispatchEvent(new Event('focus')));
  await page.getByText(/Your seat in room .* belongs to an account/).waitFor();
  const seat = await page.evaluate((key) => sessionStorage.getItem(key), `skyjo-online-seat-${code}`);
  check(JSON.parse(seat ?? '{}').session_token === 'account', "session ended: an account's seat is kept and asks for a sign-in", String(seat));
  socket = nextSocket();
  await signInElsewhere(ada);
  check((await socket) === helloIn(code), 'session ended: signing in goes back to the seat', await socket);
  host.rooms = [];

  await lobby();
  await page.getByText('Playing as Ada').waitFor();
  seats.length = 0;
  await createRoom(page);
  check(seats.join('|') === 'Bearer game-jwt', 'signed in: the room is created with the account', seats.join('|'));

  await lobby();
  await page.getByRole('combobox').click();
  await page.getByRole('option', { name: 'Rated' }).click();
  await button(page, 'Find Match').click();
  await page.getByText('Searching for a Rated match').waitFor();
  accounts.match = { state: 'none' };
  await page.reload();
  await button(page, 'Find Match').click();
  await page.getByText('Searching for a Casual match').waitFor();
  check(accounts.queued.join() === 'skyjo:ffa,party', "find a match: accounts takes both requests, and casual is the portal's queue", accounts.queued.join());
  accounts.match = { state: 'reserved', request_id: 'r' };
  await page.reload();
  await page.getByText('Match found!').waitFor();
  accounts.match = { state: 'assigned', request_id: 'r', url: `${site}/party/${randomUUID()}` };
  await page.waitForURL(ROOM);
  check(true, 'find a match: a casual match leads to its party');
  accounts.match = { state: 'none' };

  await lobby();
  await page.getByText('Playing as Ada').waitFor();
  accounts.down = true;
  await page.reload();
  await bar.getByText(/Accounts is unavailable/).waitFor();
  await page.getByText('You can still play with just a name.').waitFor();
  seats.length = 0;
  await createRoom(page, 'Ann');
  check(seats.join('|') === '', 'accounts out of reach: a new page plays by name', seats.join('|'));
  accounts.down = false;
  await bar.getByRole('button', { name: 'Try again' }).click().catch(() => {});
  await bar.getByText('Ada').first().waitFor();
  check(true, 'accounts back: the account is found again');

  await bar.getByRole('button', { name: 'Sign out' }).click();
  await bar.getByRole('link', { name: 'Sign in' }).waitFor();
  await page.reload();
  await bar.getByRole('link', { name: 'Sign in' }).waitFor();
  check(guests() === 0, 'signing out leaves the visitor signed out');
  await bar.getByRole('button', { name: 'Continue as guest' }).click();
  await bar.getByText('Guest-7Q2K').first().waitFor();
  await lobby();
  await page.getByText('Playing as Guest-7Q2K').waitFor();
  seats.length = 0;
  await createRoom(page);
  check(guests() === 1 && seats.join('|') === 'Bearer game-jwt', 'guest: made only by the button, and seated with the account', seats.join('|'));

  check(errors.length === 0, 'accounts: no page errors', errors.join(' | '));
  const outside = host.requests.filter((path) => path !== '/' && path !== OTHER && path !== BASE && path !== '/favicon.ico' && path !== '/accounts/login' && !path.startsWith(`${BASE}/`) && !path.startsWith('/accounts/v1/'));
  check(outside.length === 0, 'nothing was requested outside the game and /accounts/v1', [...new Set(outside)].join());
}

const PASSWORD = 'check-password';
const data = mkdtempSync(join(tmpdir(), 'skyjo-check-'));
const [port, adminPort] = [await freePort(), await freePort()];
const args = ['--port', String(port), '--admin-addr', `127.0.0.1:${adminPort}`, '--data-dir', data];
const env = { PATH: process.env.PATH, DATABASE_URL: process.env.DATABASE_URL, SKYJO_JWT_SECRET: randomUUID(), RUST_LOG: 'warn' };
const game = spawn(options.server, args, { env, stdio: 'inherit' });
const api = `http://127.0.0.1:${port}`;
let browser, host;
try {
  for (let i = 0; i < 200 && !(await fetch(`${api}/api/health`).catch(() => null))?.ok; i++) {
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  // Without a first user every page leads to the setup page.
  await fetch(`${api}/api/auth/setup`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username: 'check', password: PASSWORD, confirm_password: PASSWORD, display_name: null }),
  });
  browser = await playwright[options.browser].launch();
  const accounts = fakeAccounts();
  host = await startHost(api, accounts);
  await checkSite(browser, host, accounts);
  await checkAccounts(browser, host, accounts);
} catch (error) {
  check(false, 'the check ran to the end', String(error));
} finally {
  await browser?.close();
  host?.close();
  game.kill();
  rmSync(data, { recursive: true, force: true });
}
console.log(failed ? `${failed} failed` : 'browser check: ok');
process.exit(failed ? 1 : 0);
