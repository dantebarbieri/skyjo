import { spawn, type ChildProcess } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { zstdDecompressSync } from 'node:zlib';
import { test as base } from '@playwright/test';
import { Client } from 'pg';
import type { Sample } from './samples';
import { answering, fakeAccounts, freePort, ISSUER, ROOT, startHost, startIssuer } from '../scripts/host.mjs';

export { expect } from '@playwright/test';

const SERVER = process.env.SKYJO_SERVER ?? join(ROOT, 'target/debug/skyjo-server');
const DATABASES = join(ROOT, 'samples/databases');
/** What the newest version in `samples/` left behind. */
const LATEST = readdirSync(DATABASES).filter((file) => file.endsWith('.json')).map((file) => file.slice(0, -5))
  .filter((name) => readSample(name).share).sort().at(-1)!;

function readSample(name: string): Sample {
  return JSON.parse(readFileSync(join(DATABASES, `${name}.json`), 'utf8'));
}

/** A game server with a database of its own, both gone when it closes. */
export async function startServer(sample = LATEST) {
  const url = process.env.DATABASE_URL;
  if (!url) throw new Error('DATABASE_URL is not set');
  if (!existsSync(SERVER)) throw new Error(`${SERVER} is missing; run: cargo build -p skyjo-server`);
  const name = `skyjo_e2e_${randomUUID().replaceAll('-', '')}`;
  const admin = new Client(url);
  await admin.connect();
  await admin.query(`CREATE DATABASE ${name}`);
  const own = new URL(url);
  own.pathname = `/${name}`;
  const database = new Client(own.href);
  await database.connect();
  await database.query(zstdDecompressSync(readFileSync(join(DATABASES, `${sample}.sql.zst`))).toString());
  await database.end();

  const issuer = await startIssuer();
  const data = mkdtempSync(join(tmpdir(), 'skyjo-e2e-'));
  const [port, adminPort] = [await freePort(), await freePort()];
  const api = `http://127.0.0.1:${port}`;
  let process_: ChildProcess;
  const server = {
    api,
    issuer,
    sample: readSample(sample),
    async start() {
      process_ = spawn(SERVER, ['--port', String(port), '--admin-addr', `127.0.0.1:${adminPort}`, '--data-dir', data], {
        env: {
          PATH: process.env.PATH, DATABASE_URL: own.href, SKYJO_JWT_SECRET: 'e2e', RUST_LOG: 'error',
          ACCOUNTS_INTERNAL_URL: issuer.url, ACCOUNTS_PUBLIC_URL: ISSUER, ACCOUNTS_CREDENTIAL: 'e2e',
        },
        stdio: 'inherit',
      });
      await answering(api);
    },
    /** As a deploy does it. */
    async stop() {
      if (process_.exitCode !== null || process_.signalCode) return;
      const gone = new Promise((resolve) => process_.once('exit', resolve));
      process_.kill('SIGTERM');
      await gone;
    },
    async close() {
      await server.stop();
      issuer.close();
      rmSync(data, { recursive: true, force: true });
      await admin.query(`DROP DATABASE ${name} WITH (FORCE)`);
      await admin.end();
    },
  };
  await server.start();
  return server;
}

export type Server = Awaited<ReturnType<typeof startServer>>;
export type Host = Awaited<ReturnType<typeof openHost>>;

/** The shared host in front of `server`, with its own idea of who is signed in. */
export async function openHost(server: Server, build?: string) {
  const accounts = Object.assign(fakeAccounts(), { sign: server.issuer.sign });
  const host = await startHost(server.api, accounts, build ? { build } : {});
  return Object.assign(host, {
    signIn: (id: string, name: string) => Object.assign(accounts, { account: { id, name, kind: 'full', flag: null } }),
    signOut: () => Object.assign(accounts, { account: null }),
  });
}

export const test = base.extend<{ host: Host }, { server: Server }>({
  server: [
    async ({}, use) => {
      const server = await startServer();
      await use(server);
      await server.close();
    },
    { scope: 'worker', timeout: 60_000 },
  ],
  host: async ({ server }, use) => {
    const host = await openHost(server);
    await use(host);
    host.close();
  },
  baseURL: async ({ host }, use) => use(`${host.site}/`),
  page: async ({ page }, use) => {
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    await page.addInitScript(() => localStorage.setItem('skyjo-bot-speed', 'instant'));
    await use(page);
    base.expect(errors, 'errors in the page').toEqual([]);
  },
});
