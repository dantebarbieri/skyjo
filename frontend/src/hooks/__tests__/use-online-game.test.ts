import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { renderHook, act, waitFor } from '@testing-library/react';

// --- Mock auth context ---

const mockAuth = { accessToken: null as string | null };
vi.mock('@/contexts/auth-context', () => ({
  useAuth: () => mockAuth,
}));

// --- Mock shared accounts ---

const mockShared = {
  enabled: false,
  signedOut: false,
  account: null as { id: string; name: string; kind: 'full' } | null,
  getGameToken: vi.fn((_force?: boolean) => Promise.resolve('game-token')),
};
vi.mock('@/lib/shared-accounts', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/lib/shared-accounts')>()),
  useSharedAccount: () => mockShared,
}));

// --- Mock WebSocket ---

type WsHandler = {
  onopen: (() => void) | null;
  onclose: ((event: { code: number; reason: string }) => void) | null;
  onerror: (() => void) | null;
  onmessage: ((event: { data: string }) => void) | null;
  close: ReturnType<typeof vi.fn>;
  send: ReturnType<typeof vi.fn>;
  readyState: number;
};

let mockWsInstances: WsHandler[] = [];

class MockWebSocket {
  static OPEN = 1;
  static CLOSED = 3;

  onopen: (() => void) | null = null;
  onclose: ((event: { code: number; reason: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  close = vi.fn();
  send = vi.fn();
  readyState = MockWebSocket.OPEN;
  url: string;

  constructor(url: string) {
    this.url = url;
    mockWsInstances.push(this);
  }
}

vi.stubGlobal('WebSocket', MockWebSocket);

// --- Mock fetch ---

let fetchResponses: Array<{ ok: boolean; status: number }> = [];

const mockFetch = vi.fn(() => {
  const resp = fetchResponses.shift() ?? { ok: true, status: 200 };
  return Promise.resolve({
    ok: resp.ok,
    status: resp.status,
    json: () => Promise.resolve({ valid: true }),
  });
});

vi.stubGlobal('fetch', mockFetch);

import { useOnlineGame } from '../use-online-game';

// --- Setup / Teardown ---

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  mockWsInstances = [];
  fetchResponses = [];
  mockAuth.accessToken = null;
  mockShared.enabled = false;
  mockShared.signedOut = false;
  mockShared.account = null;
  mockFetch.mockClear();
  mockShared.getGameToken.mockReset().mockResolvedValue('game-token');
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  // Re-stub for next test (beforeEach runs after afterEach)
  vi.stubGlobal('WebSocket', MockWebSocket);
  vi.stubGlobal('fetch', mockFetch);
});

// --- Tests ---

describe('useOnlineGame', () => {
  describe('session validation before WebSocket connect', () => {
    it('creates WebSocket when session validation succeeds', async () => {
      fetchResponses.push({ ok: true, status: 200 });

      const { result } = renderHook(() =>
        useOnlineGame('ABCDEF', 'valid-token', 0),
      );

      expect(result.current.connectionStatus).toBe('connecting');

      // Wait for fetch + WS creation
      await waitFor(() => {
        expect(mockWsInstances.length).toBe(1);
      });
    });

    it('sets sessionExpired when session validation returns 401', async () => {
      fetchResponses.push({ ok: false, status: 401 });

      const { result } = renderHook(() =>
        useOnlineGame('ABCDEF', 'stale-token', 0),
      );

      await waitFor(() => {
        expect(result.current.sessionExpired).toBe(true);
      });

      expect(result.current.connectionStatus).toBe('disconnected');
      // No WebSocket should have been created
      expect(mockWsInstances.length).toBe(0);
    });

    it('does not create WebSocket when session validation fails', async () => {
      fetchResponses.push({ ok: false, status: 401 });

      renderHook(() => useOnlineGame('ABCDEF', 'stale-token', 0));

      await waitFor(() => {
        expect(mockFetch).toHaveBeenCalledTimes(1);
      });

      // Should never attempt WS
      expect(mockWsInstances.length).toBe(0);
    });

    it('retries on non-401 validation error (e.g. 500) without setting sessionExpired', async () => {
      fetchResponses.push({ ok: false, status: 500 });
      fetchResponses.push({ ok: true, status: 200 });

      const { result } = renderHook(() =>
        useOnlineGame('ABCDEF', 'valid-token', 0),
      );

      // Wait for first fetch to complete
      await waitFor(() => {
        expect(result.current.connectionStatus).toBe('disconnected');
      });

      // Should NOT set sessionExpired for 500
      expect(result.current.sessionExpired).toBe(false);
      expect(mockWsInstances.length).toBe(0);

      // Advance timer to trigger retry
      await act(async () => {
        vi.advanceTimersByTime(1500);
      });

      // Should have retried
      await waitFor(() => {
        expect(mockFetch).toHaveBeenCalledTimes(2);
      });
    });
  });

  describe('WS close code handling', () => {
    it('sets sessionExpired on WS close code 4001', async () => {
      fetchResponses.push({ ok: true, status: 200 });

      const { result } = renderHook(() =>
        useOnlineGame('ABCDEF', 'valid-token', 0),
      );

      await waitFor(() => {
        expect(mockWsInstances.length).toBe(1);
      });

      // Simulate WS close with session expired code
      act(() => {
        mockWsInstances[0].onclose?.({ code: 4001, reason: 'session_expired' });
      });

      expect(result.current.sessionExpired).toBe(true);
      expect(result.current.connectionStatus).toBe('disconnected');
    });

    it('retries on normal WS close code 1006 (abnormal)', async () => {
      fetchResponses.push({ ok: true, status: 200 });
      // Second validation for reconnect
      fetchResponses.push({ ok: true, status: 200 });

      const { result } = renderHook(() =>
        useOnlineGame('ABCDEF', 'valid-token', 0),
      );

      await waitFor(() => {
        expect(mockWsInstances.length).toBe(1);
      });

      // Simulate abnormal close
      act(() => {
        mockWsInstances[0].onclose?.({ code: 1006, reason: '' });
      });

      expect(result.current.sessionExpired).toBe(false);
      expect(result.current.connectionStatus).toBe('disconnected');

      // Advance timer to trigger reconnect
      await act(async () => {
        vi.advanceTimersByTime(1500);
      });

      // Should have attempted a second validation fetch
      await waitFor(() => {
        expect(mockFetch).toHaveBeenCalledTimes(2);
      });
    });

    it('does not set sessionExpired on normal WS close code 1000', async () => {
      fetchResponses.push({ ok: true, status: 200 });

      const { result } = renderHook(() =>
        useOnlineGame('ABCDEF', 'valid-token', 0),
      );

      await waitFor(() => {
        expect(mockWsInstances.length).toBe(1);
      });

      act(() => {
        mockWsInstances[0].onopen?.();
      });

      act(() => {
        mockWsInstances[0].onclose?.({ code: 1000, reason: 'normal' });
      });

      // Normal close still retries (existing behavior) but never sets sessionExpired
      expect(result.current.sessionExpired).toBe(false);
      expect(result.current.connectionStatus).toBe('disconnected');
    });
  });

  describe('disconnect clears sessionExpired', () => {
    it('resets sessionExpired on disconnect', async () => {
      fetchResponses.push({ ok: false, status: 401 });

      const { result } = renderHook(() =>
        useOnlineGame('ABCDEF', 'stale-token', 0),
      );

      await waitFor(() => {
        expect(result.current.sessionExpired).toBe(true);
      });

      act(() => {
        result.current.disconnect();
      });

      expect(result.current.sessionExpired).toBe(false);
    });
  });

  // --- Helper: connect and open WS ---

  async function connectWs() {
    fetchResponses.push({ ok: true, status: 200 });
    const hook = renderHook(() => useOnlineGame('ABCDEF', 'valid-token', 0));
    await waitFor(() => expect(mockWsInstances.length).toBe(1));
    const ws = mockWsInstances[0];
    act(() => { ws.onopen?.(); });
    return { hook, ws };
  }

  function makeGameState(currentPlayer: number) {
    return {
      num_players: 2,
      player_names: ['Alice', 'Bob'],
      num_rows: 3,
      num_cols: 4,
      round_number: 0,
      current_player: currentPlayer,
      action_needed: { type: 'ChooseDraw', player: currentPlayer, drawable_piles: [0] },
      boards: [[{ Revealed: 5 }], [{ Revealed: 3 }]],
      discard_tops: [3],
      discard_sizes: [1],
      deck_remaining: 100,
      cumulative_scores: [0, 0],
      going_out_player: null,
      is_final_turn: false,
      last_column_clears: [],
    };
  }

  it('does not go back to an older state when a move comes while a cleared column is shown', async () => {
    const { hook, ws } = await connectWs();
    const send = (action: object, state: object) => act(() => {
      ws.onmessage?.({ data: JSON.stringify({ type: 'ActionApplied', player: 0, action, state }) });
    });
    const cleared = {
      ...makeGameState(1),
      boards: [['Cleared', 'Cleared', 'Cleared'], [{ Revealed: 3 }]],
      last_column_clears: [{ player_index: 0, column: 0, card_value: 5, displaced_card: null }],
    };
    send({ type: 'DiscardAndFlip', position: 2 }, cleared);
    expect(hook.result.current.pendingClearColumns).toEqual([{ playerIndex: 0, column: 0 }]);
    expect(hook.result.current.gameState?.boards[0][0]).toEqual({ Revealed: 5 });
    send({ type: 'DrawFromDeck' }, { ...cleared, last_column_clears: [], deck_remaining: 99 });
    act(() => { vi.advanceTimersByTime(5000); });
    expect(hook.result.current.pendingClearColumns).toBeNull();
    expect(hook.result.current.gameState?.deck_remaining).toBe(99);
  });

  describe('shared accounts', () => {
    it('authenticates an account seat with a first-frame Hello instead of a URL token', async () => {
      mockShared.enabled = true;
      mockShared.account = { id: 'a1', name: 'Ada', kind: 'full' };
      const { result } = renderHook(() => useOnlineGame('ABCDEF', 'account', 0));

      await waitFor(() => expect(mockWsInstances.length).toBe(1));
      expect(mockFetch).not.toHaveBeenCalled();
      const ws = mockWsInstances[0] as WsHandler & { url: string };
      expect(ws.url).toMatch(/\/api\/rooms\/ABCDEF\/ws$/);

      act(() => ws.onopen?.());
      await waitFor(() =>
        expect(ws.send).toHaveBeenCalledWith(JSON.stringify({ type: 'Hello', token: 'game-token' })),
      );

      act(() => ws.onmessage?.({ data: JSON.stringify({ type: 'Welcome', seat: 0 }) }));
      expect(result.current.lastError).toBeNull();
    });

    it('stops reconnecting when the server closes with 4401 (account revoked)', async () => {
      mockShared.enabled = true;
      const { result } = renderHook(() => useOnlineGame('ABCDEF', 'account', 0));
      await waitFor(() => expect(mockWsInstances.length).toBe(1));

      act(() => mockWsInstances[0].onclose?.({ code: 4401, reason: '' }));
      expect(result.current.sessionExpired).toBe(false);
      await waitFor(() => expect(mockWsInstances.length).toBe(2));
      expect(mockShared.getGameToken).toHaveBeenCalledWith(true);

      act(() => mockWsInstances[1].onclose?.({ code: 4401, reason: '' }));
      expect(result.current.sessionExpired).toBe(true);
    });

    it('waits for a sign-in instead of giving up an account seat', async () => {
      mockShared.enabled = true;
      mockShared.signedOut = true;
      const { result, rerender } = renderHook(() => useOnlineGame('ABCDEF', 'account', 0));
      await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
      expect(result.current.signInNeeded).toBe(true);
      expect(result.current.sessionExpired).toBe(false);
      expect(mockWsInstances.length).toBe(0);

      mockShared.signedOut = false;
      mockShared.account = { id: 'a1', name: 'Ada', kind: 'full' };
      rerender();
      await waitFor(() => expect(mockWsInstances.length).toBe(1));
      expect(result.current.signInNeeded).toBe(false);
    });

    it('tries again, ever less often, while the server cannot check sign-ins', async () => {
      mockShared.enabled = true;
      mockShared.account = { id: 'a1', name: 'Ada', kind: 'full' };
      const { result } = renderHook(() => useOnlineGame('ABCDEF', 'account', 0));
      for (const [tries, wait] of [[1, 1100], [2, 2100], [3, 4100]]) {
        await waitFor(() => expect(mockWsInstances.length).toBe(tries));
        const ws = mockWsInstances[tries - 1];
        act(() => ws.onopen?.());
        act(() => ws.onclose?.({ code: 1013, reason: '' }));
        expect(result.current.sessionExpired).toBe(false);
        await act(async () => { await vi.advanceTimersByTimeAsync(wait); });
      }
      expect(mockShared.getGameToken).toHaveBeenLastCalledWith(true);

      await waitFor(() => expect(mockWsInstances.length).toBe(4));
      act(() => mockWsInstances[3].onmessage?.({ data: JSON.stringify({ type: 'Welcome', seat: 0 }) }));
      expect(result.current.reconnectAttempt).toBe(0);
    });

    it('spaces out its attempts while no token can be had', async () => {
      mockShared.enabled = true;
      mockShared.getGameToken.mockRejectedValue(new Error('network'));
      const { result } = renderHook(() => useOnlineGame('ABCDEF', 'account', 0));
      await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
      expect(mockWsInstances.length).toBe(0);
      expect(result.current.reconnectAttempt).toBeGreaterThan(1);
      expect(mockShared.getGameToken.mock.calls.length).toBeLessThan(6);
    });
  });

  describe('deploy pause and restart', () => {
    it('shows updating and resends the last move after Paused', async () => {
      const { hook, ws } = await connectWs();
      const action = { type: 'DrawFromDeck' };

      act(() => { hook.result.current.applyAction(action as never); });
      expect(ws.send).toHaveBeenCalledTimes(1);

      act(() => {
        ws.onmessage?.({ data: JSON.stringify({ type: 'Paused', retry_after_ms: 500 }) });
      });
      expect(hook.result.current.updating).toBe(true);

      await act(async () => { vi.advanceTimersByTime(600); });
      expect(ws.send).toHaveBeenCalledTimes(2);
      expect(JSON.parse(ws.send.mock.calls[1][0])).toEqual({ type: 'Action', action });

      act(() => {
        ws.onmessage?.({ data: JSON.stringify({
          type: 'ActionApplied', player: 0, action, state: makeGameState(0),
        }) });
      });
      expect(hook.result.current.updating).toBe(false);
    });

    it('reconnects promptly on close 1012 without spending a retry', async () => {
      fetchResponses.push({ ok: true, status: 200 });
      const { hook, ws } = await connectWs();

      act(() => { ws.onclose?.({ code: 1012, reason: 'Server restarting' }); });
      await act(async () => { vi.advanceTimersByTime(1100); });

      await waitFor(() => expect(mockFetch).toHaveBeenCalledTimes(2));
      expect(hook.result.current.reconnectAttempt).toBe(0);
    });
  });

  it('stands down when the seat is opened in another tab, until retried', async () => {
    fetchResponses.push({ ok: true, status: 200 });
    const { hook, ws } = await connectWs();

    act(() => { ws.onclose?.({ code: 4002, reason: 'Opened somewhere else' }); });
    await act(async () => { vi.advanceTimersByTime(60_000); });
    expect(mockFetch).toHaveBeenCalledTimes(1);
    expect(hook.result.current.connectionStatus).toBe('disconnected');
    expect(hook.result.current.lastError).toContain('another tab');

    act(() => { hook.result.current.retryConnect(); });
    await waitFor(() => expect(mockFetch).toHaveBeenCalledTimes(2));
  });

  describe('returning to a party room', () => {
    const show = (state: 'visible' | 'hidden') => {
      vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(state);
      act(() => { document.dispatchEvent(new Event('visibilitychange')); });
    };
    const join = async (isParty: boolean) => {
      const hook = renderHook(() => useOnlineGame('ABCDEF', 'valid-token', 0, isParty));
      await waitFor(() => expect(mockWsInstances.length).toBe(1));
      act(() => { mockWsInstances[0].onopen?.(); });
      return hook;
    };
    afterEach(() => { vi.restoreAllMocks(); });

    it('reconnects at once after giving up while hidden, and reports a lost seat', async () => {
      const { result } = await join(true);
      show('hidden');
      fetchResponses = Array.from({ length: 11 }, () => ({ ok: false, status: 500 }));
      act(() => { mockWsInstances[0].onclose?.({ code: 1006, reason: '' }); });
      await act(async () => { await vi.advanceTimersByTimeAsync(15 * 60_000); });
      expect(result.current.reconnectAttempt).toBe(10);
      expect(result.current.sessionExpired).toBe(false);

      fetchResponses = [{ ok: false, status: 401 }];
      show('visible');
      await waitFor(() => expect(result.current.sessionExpired).toBe(true));
    });

    it('replaces a socket that no longer answers', async () => {
      await join(true);
      show('visible');
      expect(mockWsInstances[0].send).toHaveBeenCalledWith(JSON.stringify({ type: 'Ping' }));
      await act(async () => { await vi.advanceTimersByTimeAsync(4100); });
      await waitFor(() => expect(mockWsInstances.length).toBe(2));
    });

    it('keeps a socket that answers', async () => {
      await join(true);
      show('visible');
      act(() => { mockWsInstances[0].onmessage?.({ data: JSON.stringify({ type: 'Pong' }) }); });
      await act(async () => { await vi.advanceTimersByTimeAsync(4100); });
      expect(mockWsInstances.length).toBe(1);
    });

    it('does not take the seat back from a newer tab', async () => {
      await join(true);
      act(() => { mockWsInstances[0].onclose?.({ code: 4002, reason: '' }); });
      show('visible');
      await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
      expect(mockFetch).toHaveBeenCalledTimes(1);
    });

    it('leaves other rooms alone', async () => {
      await join(false);
      show('visible');
      expect(mockWsInstances[0].send).not.toHaveBeenCalled();
    });
  });

  describe('deadlineKey increments on new deadlines (#26)', () => {
    it('deadlineKey starts at 0', async () => {
      const { hook } = await connectWs();
      expect(hook.result.current.deadlineKey).toBe(0);
    });

    it('increments deadlineKey on GameState with deadline', async () => {
      const { hook, ws } = await connectWs();

      act(() => {
        ws.onmessage?.({ data: JSON.stringify({
          type: 'GameState',
          state: makeGameState(0),
          turn_deadline_secs: 30,
        }) });
      });

      expect(hook.result.current.deadlineKey).toBe(1);
      expect(hook.result.current.turnDeadlineSecs).toBe(30);
    });

    it('does not increment deadlineKey when deadline is null', async () => {
      const { hook, ws } = await connectWs();

      act(() => {
        ws.onmessage?.({ data: JSON.stringify({
          type: 'GameState',
          state: makeGameState(0),
          turn_deadline_secs: null,
        }) });
      });

      expect(hook.result.current.deadlineKey).toBe(0);
      expect(hook.result.current.turnDeadlineSecs).toBeNull();
    });

    it('increments deadlineKey on TimeoutAction even with same deadline value', async () => {
      const { hook, ws } = await connectWs();

      // First: GameState sets deadline to 30
      act(() => {
        ws.onmessage?.({ data: JSON.stringify({
          type: 'GameState',
          state: makeGameState(0),
          turn_deadline_secs: 30,
        }) });
      });

      expect(hook.result.current.deadlineKey).toBe(1);

      // Timeout: same deadline value (30) — this is the bug scenario
      act(() => {
        ws.onmessage?.({ data: JSON.stringify({
          type: 'TimeoutAction',
          player: 0,
          action: { type: 'DrawFromDeck' },
          state: makeGameState(1),
          turn_deadline_secs: 30,
        }) });
      });

      // Key must increment even though value is still 30
      expect(hook.result.current.deadlineKey).toBe(2);
      expect(hook.result.current.turnDeadlineSecs).toBe(30);
      expect(hook.result.current.wasTimeout).toBe(true);
    });

    it('reads bot seats from GameState', async () => {
      const { hook, ws } = await connectWs();

      act(() => {
        ws.onmessage?.({ data: JSON.stringify({
          type: 'GameState',
          state: makeGameState(0),
          bots: [null, { strategy: 'Greedy', stand_in: false }, { strategy: 'Random', stand_in: true }],
        }) });
      });

      expect(hook.result.current.seatBots).toEqual([
        null,
        { strategy: 'Greedy', standIn: false },
        { strategy: 'Random', standIn: true },
      ]);
    });

    it('knows the finished game only until the next one', async () => {
      const { hook, ws } = await connectWs();
      const receive = (message: object) => act(() => ws.onmessage?.({ data: JSON.stringify(message) }));
      const action = { type: 'DiscardAndFlip', position: 0 };

      receive({ type: 'ActionApplied', player: 0, action, state: makeGameState(0), replay_ref: 'finished' });
      expect(hook.result.current.replayRef).toBe('finished');
      receive({ type: 'PlayerLeft', player_index: 1 });
      expect(hook.result.current.replayRef).toBe('finished');
      receive({ type: 'GameState', state: makeGameState(0) });
      expect(hook.result.current.replayRef).toBeNull();
    });

    it('increments deadlineKey on ActionApplied', async () => {
      const { hook, ws } = await connectWs();

      act(() => {
        ws.onmessage?.({ data: JSON.stringify({
          type: 'ActionApplied',
          player: 0,
          action: { type: 'DrawFromDeck' },
          state: makeGameState(1),
          turn_deadline_secs: 30,
        }) });
      });

      expect(hook.result.current.deadlineKey).toBe(1);
    });

    it('increments deadlineKey on BotAction', async () => {
      const { hook, ws } = await connectWs();

      act(() => {
        ws.onmessage?.({ data: JSON.stringify({
          type: 'BotAction',
          player: 1,
          action: { type: 'DrawFromDeck' },
          state: makeGameState(0),
          turn_deadline_secs: 30,
        }) });
      });

      expect(hook.result.current.deadlineKey).toBe(1);
    });

    it('increments on each successive message (monotonic)', async () => {
      const { hook, ws } = await connectWs();

      // Simulate 3 turns all with deadline=30
      for (let i = 0; i < 3; i++) {
        act(() => {
          ws.onmessage?.({ data: JSON.stringify({
            type: 'ActionApplied',
            player: i % 2,
            action: { type: 'DrawFromDeck' },
            state: makeGameState((i + 1) % 2),
            turn_deadline_secs: 30,
          }) });
        });
      }

      expect(hook.result.current.deadlineKey).toBe(3);
    });
  });

  describe('network error on validation', () => {
    it('retries when validation fetch throws (network error)', async () => {
      // First call throws (network error), second succeeds
      mockFetch
        .mockRejectedValueOnce(new TypeError('Failed to fetch'))
        .mockResolvedValueOnce({
          ok: true,
          status: 200,
          json: () => Promise.resolve({ valid: true }),
        } as Response);

      const { result } = renderHook(() =>
        useOnlineGame('ABCDEF', 'valid-token', 0),
      );

      // Wait for first fetch to fail
      await waitFor(() => {
        expect(result.current.connectionStatus).toBe('disconnected');
      });

      // Should NOT set sessionExpired on network errors
      expect(result.current.sessionExpired).toBe(false);

      // Advance timer to trigger retry
      await act(async () => {
        vi.advanceTimersByTime(2000);
      });

      // Second fetch should happen
      await waitFor(() => {
        expect(mockFetch).toHaveBeenCalledTimes(2);
      });
    });
  });
});
