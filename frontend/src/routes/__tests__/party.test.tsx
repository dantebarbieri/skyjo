import { StrictMode } from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Routes, Route, useLocation } from 'react-router-dom';

const mockShared = {
  enabled: false,
  settled: true,
  account: null as { id: string; name: string } | null,
  getGameToken: vi.fn(() => Promise.resolve('game-token')),
};
vi.mock('@/lib/shared-accounts', () => ({
  ACCOUNT_SESSION: 'account',
  accountsClient: null,
  useSharedAccount: () => mockShared,
}));
vi.mock('@/contexts/auth-context', () => ({
  useAuth: () => ({ user: null, isLoading: false }),
}));

import PartyRoute from '@/routes/party';
import { loadOnlineSession, loadPartySeat, savePartySeat } from '@/lib/online-session';

const PARTY = '0b5e7f0e-6a51-4c39-9f0b-6f2f3c1d2e4a';
const joined = { room_code: 'ABC234', session_token: 'tok', player_index: 1, created: false };

const fetchMock = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>();
const json = (body: unknown, status = 200) => Promise.resolve(new Response(JSON.stringify(body), { status }));
const posts = () => fetchMock.mock.calls.filter(([, init]) => init?.method === 'POST');
const postedName = () => JSON.parse(posts()[0][1]!.body as string).player_name;

function Room() {
  const { pathname, hash } = useLocation();
  return <p>Room page {pathname + hash}</p>;
}

function renderParty(hash = '') {
  return render(
    <StrictMode>
      <MemoryRouter initialEntries={[`/party/${PARTY}${hash}`]}>
        <Routes>
          <Route path="party/:partyId" element={<PartyRoute />} />
          <Route path="rooms/:roomCode" element={<Room />} />
        </Routes>
      </MemoryRouter>
    </StrictMode>,
  );
}

describe('PartyRoute', () => {
  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
    Object.assign(mockShared, { enabled: false, settled: true, account: null });
    mockShared.getGameToken.mockReset().mockResolvedValue('game-token');
    fetchMock.mockReset().mockImplementation(() => json(joined));
    vi.stubGlobal('fetch', fetchMock);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('joins once with the name from the link and opens the room page', async () => {
    renderParty('#name=%20Mom%20%26%20Dad%20');
    expect(await screen.findByText('Room page /rooms/ABC234')).toBeInTheDocument();
    expect(posts()).toHaveLength(1);
    expect(posts()[0][0]).toBe(`/skyjo/api/party/${PARTY}`);
    expect(postedName()).toBe('Mom & Dad');
    expect(loadOnlineSession()).toMatchObject({ room_code: 'ABC234', session_token: 'tok', player_index: 1 });
  });

  it('trims a long name from the link to the limit', async () => {
    renderParty(`#name=${'x'.repeat(50)}`);
    await screen.findByText(/Room page/);
    expect(postedName()).toBe('x'.repeat(32));
  });

  it('asks for a name when none is known, and remembers it', async () => {
    const user = userEvent.setup();
    const { unmount } = renderParty();
    await user.type(await screen.findByLabelText('Your name'), 'Mom');
    expect(posts()).toHaveLength(0);
    await user.click(screen.getByRole('button', { name: 'Join' }));
    await screen.findByText(/Room page/);
    expect(postedName()).toBe('Mom');

    unmount();
    sessionStorage.clear();
    localStorage.removeItem(`skyjo-party-${PARTY}`);
    fetchMock.mockClear();
    renderParty();
    await screen.findByText(/Room page/);
    expect(postedName()).toBe('Mom');
  });

  it('prefers the signed-in account and sends its token', async () => {
    Object.assign(mockShared, { enabled: true, account: { id: 'a', name: 'Ada' } });
    fetchMock.mockImplementation(() => json({ room_code: 'ABC234', player_index: 0, created: true }));
    renderParty('#name=Mom');
    await screen.findByText(/Room page/);
    expect(postedName()).toBe('Ada');
    expect(new Headers(posts()[0][1]!.headers).get('Authorization')).toBe('Bearer game-token');
    expect(loadOnlineSession()?.session_token).toBe('account');
  });

  it('stops waiting for the account after two seconds', async () => {
    vi.useFakeTimers();
    Object.assign(mockShared, { enabled: true, settled: false });
    renderParty('#name=Mom');
    await act(() => vi.advanceTimersByTimeAsync(1900));
    expect(fetchMock).not.toHaveBeenCalled();
    await act(() => vi.advanceTimersByTimeAsync(200));
    expect(screen.getByText(/Room page/)).toBeInTheDocument();
    expect(postedName()).toBe('Mom');
  });

  it('returns to the seat this browser already holds', async () => {
    savePartySeat(PARTY, { room_code: 'XYZ789', session_token: 'old', player_index: 0 });
    renderParty('#name=Mom');
    expect(await screen.findByText('Room page /rooms/XYZ789')).toBeInTheDocument();
    expect(posts()).toHaveLength(0);
    expect(loadOnlineSession()?.session_token).toBe('old');
  });

  it('keeps an account seat when the account is slow to connect', async () => {
    Object.assign(mockShared, { enabled: true });
    savePartySeat(PARTY, { room_code: 'XYZ789', session_token: 'account', player_index: 0 });
    renderParty('#name=Mom');
    expect(await screen.findByText('Room page /rooms/XYZ789')).toBeInTheDocument();
    expect(posts()).toHaveLength(0);
  });

  it('joins again when the stored seat is gone', async () => {
    savePartySeat(PARTY, { room_code: 'XYZ789', session_token: 'old', player_index: 0 });
    fetchMock.mockImplementation(url => (url.includes('validate-session') ? json({}, 401) : json(joined)));
    renderParty('#name=Mom');
    expect(await screen.findByText('Room page /rooms/ABC234')).toBeInTheDocument();
    expect(loadPartySeat(PARTY)?.room_code).toBe('ABC234');
  });

  it('does not take a second seat while the server is unreachable', async () => {
    savePartySeat(PARTY, { room_code: 'XYZ789', session_token: 'old', player_index: 0 });
    fetchMock.mockRejectedValue(new TypeError('failed'));
    renderParty('#name=Mom');
    expect(await screen.findByRole('alert')).toHaveTextContent('The server cannot be reached');
    expect(posts()).toHaveLength(0);
    expect(loadPartySeat(PARTY)).not.toBeNull();
  });

  it('explains a full room and can try again', async () => {
    const user = userEvent.setup();
    fetchMock.mockImplementationOnce(() => json({ error: { code: 'RoomFull', message: 'Room is full' } }, 409));
    renderParty('#name=Mom');
    expect(await screen.findByRole('alert')).toHaveTextContent('This game is full');
    expect(screen.getByRole('link', { name: 'All games' })).toHaveAttribute('href', '/');
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    await waitFor(() => expect(screen.getByText(/Room page/)).toBeInTheDocument());
  });
});
