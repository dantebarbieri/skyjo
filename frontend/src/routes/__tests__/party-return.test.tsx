import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, Routes, Route } from 'react-router-dom';

vi.hoisted(() => {
  window.matchMedia = (() => ({ matches: false, addEventListener: () => {} })) as unknown as typeof window.matchMedia;
});
vi.mock('@/contexts/auth-context', () => ({
  useAuth: () => ({ user: null, isAuthenticated: false, isLoading: false, backendAvailable: true, accessToken: null }),
}));

import PartyRoute from '@/routes/party';
import PlayOnlineRoute from '@/routes/play-online';
import { loadOnlineSession, loadPartySeat, rememberPlayerName, savePartySeat, storeOnlineSession } from '@/lib/online-session';

const PARTY = '0b5e7f0e-6a51-4c39-9f0b-6f2f3c1d2e4a';
const oldSeat = { room_code: 'ABC234', session_token: 'old', player_index: 1 };

/** Sockets to a pretend server that knows the tokens in `live`. */
let live: Set<string>;
let sockets: FakeSocket[];
class FakeSocket {
  static OPEN = 1;
  readyState = 1;
  onopen: (() => void) | null = null;
  onclose: ((e: { code: number }) => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  send = vi.fn();
  close = vi.fn();
  constructor() {
    sockets.push(this);
    setTimeout(() => {
      this.onopen?.();
      this.onmessage?.({ data: JSON.stringify({ type: 'RoomState', state: lobby }) });
    });
  }
}
const player = (slot: number, name: string) => ({
  slot, name, player_type: { kind: 'Human' }, connected: true, ready: false,
});
const lobby = {
  room_code: 'ABC234', num_players: 2, rules: 'Standard', creator: 0,
  players: [player(0, 'Dante'), player(1, 'Mom')], available_strategies: [], available_rules: ['Standard'],
  idle_timeout_secs: null, turn_timer_secs: 60, last_winners: [], genetic_games_trained: 0, genetic_generation: 0,
};

let offline: boolean;
let joinResult: () => Response;
const posts = vi.fn();
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });

const setVisible = (state: 'visible' | 'hidden') => {
  vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(state);
  act(() => { document.dispatchEvent(new Event('visibilitychange')); });
};

async function openRoom() {
  savePartySeat(PARTY, oldSeat);
  storeOnlineSession(oldSeat);
  rememberPlayerName('Mom');
  render(
    <MemoryRouter initialEntries={['/rooms/ABC234']}>
      <Routes>
        <Route path="party/:partyId" element={<PartyRoute />} />
        <Route path="rooms/:roomCode" element={<PlayOnlineRoute />} />
        <Route path="play/online" element={<p>Online home</p>} />
      </Routes>
    </MemoryRouter>,
  );
  await screen.findByRole('heading', { name: 'Room ABC234' });
}

/** Switch to another app long enough for the server to release the seat. */
async function goAwayAndReturn() {
  setVisible('hidden');
  offline = true;
  live.clear();
  act(() => { sockets.at(-1)!.onclose?.({ code: 1006 }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(11 * 60_000); });
  offline = false;
  setVisible('visible');
}

describe('returning to a party lobby after the seat was released', () => {
  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    localStorage.clear();
    sessionStorage.clear();
    live = new Set(['old']);
    sockets = [];
    offline = false;
    posts.mockReset();
    joinResult = () => {
      live.add('new');
      return json({ room_code: 'ABC234', session_token: 'new', player_index: 1, created: false });
    };
    vi.stubGlobal('WebSocket', FakeSocket);
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      if (offline) throw new TypeError('offline');
      if (init?.method === 'POST') {
        posts(url, JSON.parse(init.body as string));
        return joinResult();
      }
      const token = /token=(\w+)/.exec(url)?.[1];
      return token && !live.has(token) ? json({}, 401) : json({});
    }));
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it('seats the player again under the same name, every time', async () => {
    await openRoom();
    for (const times of [1, 2]) {
      await goAwayAndReturn();
      await waitFor(() => expect(posts).toHaveBeenCalledTimes(times));
      expect(posts).toHaveBeenLastCalledWith(`/skyjo/api/party/${PARTY}`, { player_name: 'Mom' });
      expect(await screen.findByRole('heading', { name: 'Room ABC234' })).toBeInTheDocument();
      expect(loadPartySeat(PARTY)?.session_token).toBe('new');
      expect(loadOnlineSession()?.session_token).toBe('new');
    }
  });

  it('shows the party error when the game started without them', async () => {
    await openRoom();
    joinResult = () => json({ error: { code: 'GameAlreadyStarted', message: '' } }, 400);
    await goAwayAndReturn();
    expect(await screen.findByRole('alert')).toHaveTextContent('already started');
    expect(screen.getByRole('button', { name: 'Try again' })).toBeInTheDocument();
    expect(posts).toHaveBeenCalledTimes(1);
  });

  it('gives up after one attempt when the new seat is refused too', async () => {
    await openRoom();
    joinResult = () => json({ room_code: 'ABC234', session_token: 'dead', player_index: 1, created: false });
    await goAwayAndReturn();
    expect(await screen.findByRole('alert')).toHaveTextContent('could not get you back');
    await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
    expect(posts).toHaveBeenCalledTimes(1);
  });

  it('does not rejoin rooms that are not parties', async () => {
    await openRoom();
    localStorage.clear();
    // Reloading the room page without a party seat.
    live.clear();
    storeOnlineSession(oldSeat);
    render(
      <MemoryRouter initialEntries={['/rooms/ABC234']}>
        <Routes><Route path="rooms/:roomCode" element={<PlayOnlineRoute />} /></Routes>
      </MemoryRouter>,
    );
    expect(await screen.findByText('Your seat is gone')).toBeInTheDocument();
    expect(posts).not.toHaveBeenCalled();
  });
});
