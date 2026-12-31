import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Routes, Route, useLocation } from 'react-router-dom';

vi.hoisted(() => {
  window.matchMedia = (() => ({ matches: false, addEventListener: () => {} })) as unknown as typeof window.matchMedia;
});

const mockShared = {
  enabled: true,
  settled: true,
  signedOut: false,
  account: null as { id: string; name: string } | null,
  getGameToken: vi.fn(() => Promise.resolve('game-token')),
  loginUrl: () => '/accounts/login',
};
vi.mock('@/lib/shared-accounts', () => ({
  ACCOUNT_SESSION: 'account',
  accountsClient: null,
  useSharedAccount: () => mockShared,
}));
vi.mock('@/contexts/auth-context', () => ({
  useAuth: () => ({ user: null, isAuthenticated: false, isLoading: false, backendAvailable: true, accessToken: null }),
}));

import PlayOnlineRoute, { OldRoomRoute } from '@/routes/play-online';
import { loadOnlineSession, storeOnlineSession } from '@/lib/online-session';

const sockets: string[] = [];
class FakeSocket {
  static OPEN = 1;
  readyState = 1;
  send = vi.fn();
  close = vi.fn();
  constructor(url: string) {
    sockets.push(url);
  }
}

const ADA = { id: 'a', name: 'Ada' };
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
const fetchMock = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>();
let answers: Record<string, () => Response>;

function Where() {
  return <p data-testid="path">{useLocation().pathname}</p>;
}

const page = (path: string) => (
  <MemoryRouter initialEntries={[path]}>
    <Where />
    <Routes>
      <Route path="rooms/:roomCode" element={<PlayOnlineRoute />} />
      <Route path="play/online" element={<PlayOnlineRoute />} />
      <Route path="play/online/:roomCode" element={<OldRoomRoute />} />
    </Routes>
  </MemoryRouter>
);
const path = () => screen.getByTestId('path').textContent;

describe('/rooms/:roomCode', () => {
  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
    sockets.length = 0;
    Object.assign(mockShared, { enabled: true, settled: true, signedOut: false, account: ADA });
    answers = {
      '/skyjo/api/rooms/ABC234': () => json({ room_code: 'ABC234', matchmade: false }),
      '/skyjo/api/me/rooms': () => json([{ room_code: 'ABC234', player_index: 1, phase: 'in_game' }]),
    };
    fetchMock.mockReset().mockImplementation(async url => answers[url]?.() ?? json({ valid: true }));
    vi.stubGlobal('fetch', fetchMock);
    vi.stubGlobal('WebSocket', FakeSocket);
  });
  afterEach(() => vi.unstubAllGlobals());

  it("goes back to the account's seat on a new device", async () => {
    render(page('/rooms/ABC234'));
    await waitFor(() => expect(sockets).toHaveLength(1));
    expect(sockets[0]).toMatch(/\/skyjo\/api\/rooms\/ABC234\/ws$/);
    expect(loadOnlineSession()).toEqual({ room_code: 'ABC234', session_token: 'account', player_index: 1 });
    expect(path()).toBe('/rooms/ABC234');
    expect(fetchMock.mock.calls.filter(([, init]) => init?.method === 'POST')).toEqual([]);
  });

  it('asks again while the game server cannot reach accounts', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const seats = answers['/skyjo/api/me/rooms'];
    answers['/skyjo/api/me/rooms'] = () => json({ error: { code: 'AccountsUnreachable', message: 'Wait' } }, 503);
    render(page('/rooms/ABC234'));
    await vi.advanceTimersByTimeAsync(3000);
    expect(screen.getByRole('status')).toHaveTextContent('Opening the game');
    answers['/skyjo/api/me/rooms'] = seats;
    await vi.advanceTimersByTimeAsync(2000);
    await waitFor(() => expect(sockets).toHaveLength(1));
    vi.useRealTimers();
  });

  it('keeps a seat without an account in another room', async () => {
    const other = { room_code: 'XYZ789', session_token: 'tok', player_index: 0 };
    storeOnlineSession(other);
    render(page('/rooms/ABC234'));
    await waitFor(() => expect(sockets).toHaveLength(1));
    expect(loadOnlineSession('XYZ789')).toEqual(other);
  });

  it('keeps a seat without an account in the same room', async () => {
    storeOnlineSession({ room_code: 'ABC234', session_token: 'tok', player_index: 0 });
    render(page('/rooms/ABC234'));
    await waitFor(() => expect(sockets).toHaveLength(1));
    expect(sockets[0]).toContain('token=tok');
  });

  it('offers a sign-in when signed out, then goes back to the seat', async () => {
    Object.assign(mockShared, { signedOut: true, account: null });
    const { rerender } = render(page('/rooms/ABC234'));
    expect(await screen.findByRole('link', { name: 'sign in' })).toHaveAttribute('href', '/accounts/login');
    expect(screen.getByText('Join Room', { selector: 'h2' })).toBeInTheDocument();
    expect(sockets).toHaveLength(0);

    Object.assign(mockShared, { signedOut: false, account: ADA });
    rerender(page('/rooms/ABC234'));
    await waitFor(() => expect(sockets).toHaveLength(1));
  });

  it("asks for a sign-in for an account's stored seat, and keeps it", async () => {
    Object.assign(mockShared, { signedOut: true, account: null });
    const seat = { room_code: 'ABC234', session_token: 'account', player_index: 1 };
    storeOnlineSession(seat);
    render(page('/rooms/ABC234'));
    expect(await screen.findByRole('link', { name: 'Sign in' })).toHaveAttribute('href', '/accounts/login');
    await userEvent.click(screen.getByRole('button', { name: 'Back to Online Play' }));
    expect(await screen.findByRole('button', { name: 'Create Room' })).toBeInTheDocument();
    expect(path()).toBe('/play/online');
    expect(loadOnlineSession('ABC234')).toEqual(seat);
    expect(sockets).toHaveLength(0);
  });

  it('says when a matched room needs its account', async () => {
    Object.assign(mockShared, { signedOut: true, account: null });
    answers['/skyjo/api/rooms/ABC234'] = () => json({ matchmade: true });
    render(page('/rooms/ABC234'));
    expect(await screen.findByText(/This is a matched game/)).toBeInTheDocument();
  });

  it('says when the room is gone', async () => {
    answers['/skyjo/api/rooms/ABC234'] = () => json({}, 404);
    render(page('/rooms/ABC234'));
    expect(await screen.findByText(/does not exist/)).toBeInTheDocument();
  });

  it('takes over the old address', async () => {
    render(page('/play/online/ABC234'));
    await waitFor(() => expect(path()).toBe('/rooms/ABC234'));
    await waitFor(() => expect(sockets).toHaveLength(1));
  });

  it('leaves the room for good', async () => {
    storeOnlineSession({ room_code: 'ABC234', session_token: 'tok', player_index: 0 });
    Object.assign(mockShared, { enabled: false, account: null });
    fetchMock.mockImplementation(async () => json({}, 401));
    render(page('/play/online'));
    await waitFor(() => expect(path()).toBe('/rooms/ABC234'));
    await userEvent.click(await screen.findByRole('button', { name: 'Back to Online Play' }));
    await waitFor(() => expect(path()).toBe('/play/online'));
    expect(loadOnlineSession('ABC234')).toBeNull();
  });
});
