/**
 * History for browser-played games: finished local games against the
 * computer are queued in localStorage and sent to `POST /api/history/local`
 * in the background (game-accounts docs/history.md, "Browser-played games").
 */

import type { PlayConfig, PlayerAction } from '@/types';
import { API } from '@/lib/paths';

export const LOCAL_HISTORY_URL = `${API}/history/local`;
export const QUEUE_KEY = 'skyjo-local-history-queue';
export const MAX_QUEUED = 50;
const BASE_BACKOFF_MS = 30_000;
const MAX_BACKOFF_MS = 60 * 60_000;

export interface LocalSubmission {
  schema: 1;
  client_game_id: string;
  rules_rev: number;
  engine_build: string;
  started_at: string;
  ended_at: string;
  human_seat: number;
  record: { config: PlayConfig; actions: PlayerAction[] };
}

export interface QueueEntry {
  submission: LocalSubmission;
  queued_at: number;
  attempts: number;
  next_at: number;
}

export type Queue = Record<string, QueueEntry>;

export interface SavedResult {
  status: 'stored' | 'duplicate';
  local_ref: string;
  replay_url: string;
}

/** The single human seat of a game against the computer, or null. */
export function soleHumanSeat(config: PlayConfig): number | null {
  const humans = config.player_types
    .map((t, i) => (t === 'Human' ? i : -1))
    .filter(i => i >= 0);
  return humans.length === 1 && config.player_types.length > 1 ? humans[0] : null;
}

export function loadQueue(storage: Storage): Queue {
  try {
    const raw = storage.getItem(QUEUE_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : {};
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? (parsed as Queue) : {};
  } catch {
    return {};
  }
}

function saveQueue(storage: Storage, queue: Queue) {
  try {
    storage.setItem(QUEUE_KEY, JSON.stringify(queue));
  } catch { /* storage full: keep what was there */ }
}

/** Persist a submission (before sending it), keeping the newest `MAX_QUEUED`. */
export function enqueue(storage: Storage, submission: LocalSubmission, now: number) {
  const queue = loadQueue(storage);
  if (queue[submission.client_game_id]) return;
  queue[submission.client_game_id] = { submission, queued_at: now, attempts: 0, next_at: 0 };
  const ids = Object.keys(queue).sort((a, b) => queue[a].queued_at - queue[b].queued_at);
  for (const id of ids.slice(0, Math.max(0, ids.length - MAX_QUEUED))) delete queue[id];
  saveQueue(storage, queue);
}

export function backoffMs(attempts: number): number {
  return Math.min(BASE_BACKOFF_MS * 2 ** Math.max(0, attempts - 1), MAX_BACKOFF_MS);
}

export interface FlushDeps {
  storage: Storage;
  fetch: typeof fetch;
  /** Game-scoped token; `force` refreshes it. Rejects when signed out. */
  getToken: (force: boolean) => Promise<string>;
  now: () => number;
  onSaved?: (clientGameId: string, result: SavedResult) => void;
}

type Outcome = 'done' | 'retry' | 'keep';

async function send(deps: FlushDeps, submission: LocalSubmission): Promise<Outcome> {
  const post = (token: string) =>
    deps.fetch(LOCAL_HISTORY_URL, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${token}` },
      body: JSON.stringify(submission),
    });
  let res: Response;
  try {
    res = await post(await deps.getToken(false));
    if (res.status === 401) res = await post(await deps.getToken(true));
  } catch {
    // A network error, or no token: try again later.
    return 'retry';
  }
  if (res.status === 401) return 'keep';
  if (res.ok) {
    try {
      const body = await res.json();
      if (body?.status === 'stored' || body?.status === 'duplicate') {
        deps.onSaved?.(submission.client_game_id, body as SavedResult);
      }
    } catch { /* stored; the link is optional */ }
    return 'done';
  }
  if (res.status === 409 || res.status === 422) return 'done';
  return 'retry';
}

let flushing: Promise<void> | null = null;

/** Send every due submission once. Concurrent calls share one run. */
export function flushQueue(deps: FlushDeps): Promise<void> {
  if (!flushing) {
    flushing = run(deps).finally(() => {
      flushing = null;
    });
  }
  return flushing;
}

async function run(deps: FlushDeps) {
  const due = Object.values(loadQueue(deps.storage)).filter(e => e.next_at <= deps.now());
  for (const entry of due) {
    const outcome = await send(deps, entry.submission);
    const queue = loadQueue(deps.storage);
    const id = entry.submission.client_game_id;
    if (!queue[id]) continue;
    if (outcome === 'done') {
      delete queue[id];
    } else if (outcome === 'retry') {
      const attempts = queue[id].attempts + 1;
      queue[id] = { ...queue[id], attempts, next_at: deps.now() + backoffMs(attempts) };
    }
    saveQueue(deps.storage, queue);
  }
}
