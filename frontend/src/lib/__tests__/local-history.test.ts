import { describe, it, expect, vi, beforeEach } from 'vitest';
import {
  MAX_QUEUED,
  QUEUE_KEY,
  backoffMs,
  enqueue,
  flushQueue,
  loadQueue,
  soleHumanSeat,
  type FlushDeps,
  type LocalSubmission,
} from '../local-history';
import type { PlayConfig } from '@/types';

class MemoryStorage implements Storage {
  private data = new Map<string, string>();
  get length() { return this.data.size; }
  clear() { this.data.clear(); }
  getItem(key: string) { return this.data.get(key) ?? null; }
  key(i: number) { return [...this.data.keys()][i] ?? null; }
  removeItem(key: string) { this.data.delete(key); }
  setItem(key: string, value: string) { this.data.set(key, value); }
}

const config: PlayConfig = {
  num_players: 2,
  player_names: ['Alice', 'Greedy'],
  player_types: ['Human', 'Bot:Greedy'],
  rules: 'Standard',
  seed: 1,
};

function submission(id: string): LocalSubmission {
  return {
    schema: 1,
    client_game_id: id,
    rules_rev: 1,
    engine_build: 'test',
    started_at: '2026-01-01T00:00:00Z',
    ended_at: '2026-01-01T00:10:00Z',
    human_seat: 0,
    record: { config, actions: [] },
  };
}

function json(status: number, body: unknown = {}): Response {
  return new Response(JSON.stringify(body), { status });
}

describe('local history queue', () => {
  let storage: MemoryStorage;
  let now: number;
  let deps: FlushDeps;
  let fetchMock: ReturnType<typeof vi.fn>;
  let getToken: ReturnType<typeof vi.fn>;
  let onSaved: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    storage = new MemoryStorage();
    now = 1_000_000;
    fetchMock = vi.fn();
    getToken = vi.fn(async (force: boolean) => (force ? 'fresh' : 'stale'));
    onSaved = vi.fn();
    deps = {
      storage,
      fetch: fetchMock as unknown as typeof fetch,
      getToken: getToken as unknown as FlushDeps['getToken'],
      now: () => now,
      onSaved: onSaved as unknown as FlushDeps['onSaved'],
    };
  });

  it('finds the single human seat only', () => {
    expect(soleHumanSeat(config)).toBe(0);
    expect(soleHumanSeat({ ...config, player_types: ['Human', 'Human'] })).toBeNull();
    expect(soleHumanSeat({ ...config, player_types: ['Bot:Greedy', 'Bot:Greedy'] })).toBeNull();
  });

  it('persists before sending and removes after success, reporting the replay link', async () => {
    enqueue(storage, submission('a'), now);
    expect(Object.keys(loadQueue(storage))).toEqual(['a']);
    fetchMock.mockResolvedValueOnce(
      json(200, { status: 'stored', local_ref: 'r', replay_url: '/replay/r' }),
    );
    await flushQueue(deps);
    expect(fetchMock).toHaveBeenCalledOnce();
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe('/skyjo/api/history/local');
    expect(init.headers.Authorization).toBe('Bearer stale');
    expect(JSON.parse(init.body).client_game_id).toBe('a');
    expect(loadQueue(storage)).toEqual({});
    expect(onSaved).toHaveBeenCalledWith('a', expect.objectContaining({ replay_url: '/replay/r' }));
  });

  it('drops 409 and 422 without a link, and ignored guests', async () => {
    enqueue(storage, submission('a'), now);
    enqueue(storage, submission('b'), now + 1);
    enqueue(storage, submission('c'), now + 2);
    fetchMock
      .mockResolvedValueOnce(json(409))
      .mockResolvedValueOnce(json(422, { error: 'invalid_record' }))
      .mockResolvedValueOnce(json(200, { status: 'ignored' }));
    await flushQueue(deps);
    expect(loadQueue(storage)).toEqual({});
    expect(onSaved).not.toHaveBeenCalled();
  });

  it('keeps and backs off on network errors, 5xx and 429', async () => {
    enqueue(storage, submission('a'), now);
    enqueue(storage, submission('b'), now + 1);
    enqueue(storage, submission('c'), now + 2);
    fetchMock
      .mockRejectedValueOnce(new TypeError('offline'))
      .mockResolvedValueOnce(json(503))
      .mockResolvedValueOnce(json(429));
    await flushQueue(deps);
    const queue = loadQueue(storage);
    expect(Object.keys(queue).sort()).toEqual(['a', 'b', 'c']);
    for (const entry of Object.values(queue)) {
      expect(entry.attempts).toBe(1);
      expect(entry.next_at).toBe(now + backoffMs(1));
    }
    // Not due yet: nothing is sent.
    await flushQueue(deps);
    expect(fetchMock).toHaveBeenCalledTimes(3);
    // Due: retried, and the backoff grows on another failure.
    now += backoffMs(1);
    fetchMock.mockResolvedValue(json(500));
    await flushQueue(deps);
    expect(fetchMock).toHaveBeenCalledTimes(6);
    expect(loadQueue(storage).a.next_at).toBe(now + backoffMs(2));
    expect(backoffMs(2)).toBeGreaterThan(backoffMs(1));
    expect(backoffMs(100)).toBe(60 * 60_000);
  });

  it('refreshes the token once on 401, then keeps the submission', async () => {
    enqueue(storage, submission('a'), now);
    fetchMock.mockResolvedValueOnce(json(401)).mockResolvedValueOnce(json(200, { status: 'duplicate', local_ref: 'r', replay_url: '/replay/r' }));
    await flushQueue(deps);
    expect(getToken).toHaveBeenCalledWith(true);
    expect(fetchMock.mock.calls[1][1].headers.Authorization).toBe('Bearer fresh');
    expect(loadQueue(storage)).toEqual({});
    expect(onSaved).toHaveBeenCalledOnce();

    enqueue(storage, submission('b'), now);
    fetchMock.mockResolvedValue(json(401));
    await flushQueue(deps);
    expect(loadQueue(storage).b.attempts).toBe(0);
  });

  it('keeps submissions while signed out', async () => {
    enqueue(storage, submission('a'), now);
    getToken.mockRejectedValue(new Error('signed out'));
    await flushQueue(deps);
    expect(fetchMock).not.toHaveBeenCalled();
    expect(loadQueue(storage).a).toBeDefined();
  });

  it('retains at most 50, dropping the oldest, and ignores re-queues', () => {
    for (let i = 0; i < MAX_QUEUED + 5; i++) enqueue(storage, submission(`g${i}`), now + i);
    const queue = loadQueue(storage);
    expect(Object.keys(queue)).toHaveLength(MAX_QUEUED);
    expect(queue.g0).toBeUndefined();
    expect(queue.g4).toBeUndefined();
    expect(queue.g5).toBeDefined();
    enqueue(storage, submission('g5'), now + 999);
    expect(loadQueue(storage).g5.queued_at).toBe(now + 5);
  });

  it('survives corrupt storage', () => {
    storage.setItem(QUEUE_KEY, 'not json');
    expect(loadQueue(storage)).toEqual({});
    enqueue(storage, submission('a'), now);
    expect(Object.keys(loadQueue(storage))).toEqual(['a']);
  });
});
