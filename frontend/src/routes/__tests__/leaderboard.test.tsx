import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';

const mockShared = {
  enabled: true,
  account: null as { id: string; name: string; kind: 'full' } | null,
  getGameToken: vi.fn(() => Promise.resolve('game-token')),
};
const mockAuth = { accessToken: null as string | null };
vi.mock('@/lib/shared-accounts', () => ({ useSharedAccount: () => mockShared }));
vi.mock('@/contexts/auth-context', () => ({ useAuth: () => mockAuth }));

import LeaderboardRoute from '@/routes/leaderboard';

const game = (name: string, yours: boolean) => ({
  id: name,
  room_code: null,
  rules: 'Standard',
  num_players: 1,
  num_rounds: 1,
  created_at: '2026-03-05T00:00:00Z',
  yours,
  your_score: yours ? 12 : undefined,
  players: [{ name, final_score: 12, is_winner: true, is_bot: false }],
});
const answer = (...games: unknown[]) =>
  new Response(JSON.stringify({ games, total: games.length, page: 1, per_page: 25 }));

describe('/leaderboard', () => {
  const fetchMock = vi.fn();
  const page = () => (
    <MemoryRouter>
      <LeaderboardRoute />
    </MemoryRouter>
  );

  beforeEach(() => {
    vi.stubGlobal('fetch', fetchMock);
    mockShared.account = null;
    mockAuth.accessToken = null;
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    fetchMock.mockReset();
  });

  it('asks without a token when signed out', async () => {
    fetchMock.mockImplementation(() => Promise.resolve(answer(game('Player 1', false))));
    render(page());
    expect(await screen.findByText('Player 1')).toBeInTheDocument();
    expect(screen.getByText(/Mar.* 5.*2026$/)).toBeInTheDocument();
    expect(screen.getByPlaceholderText('Search bots')).toBeInTheDocument();
    expect(screen.queryByText('Only my games')).not.toBeInTheDocument();
    expect(fetchMock.mock.calls[0][1]).toEqual({ headers: {} });
  });

  it('lets a shared account ask for its own games', async () => {
    mockShared.account = { id: 'a', name: 'Ada', kind: 'full' };
    fetchMock.mockImplementation(() => Promise.resolve(answer(game('Ada', true))));
    render(page());
    fireEvent.click(await screen.findByLabelText('Only my games'));
    await waitFor(() =>
      expect(fetchMock).toHaveBeenLastCalledWith(expect.stringContaining('mine=true'), {
        headers: { Authorization: 'Bearer game-token' },
      }),
    );
  });

  it('keeps the answer with names when the one without them comes later', async () => {
    let late = (_: Response) => {};
    fetchMock.mockImplementation((_: string, init: { headers: Record<string, string> }) =>
      init.headers.Authorization
        ? Promise.resolve(answer(game('Ada', true)))
        : new Promise<Response>((resolve) => {
            late = resolve;
          }),
    );
    const { rerender } = render(page());
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    mockShared.account = { id: 'a', name: 'Ada', kind: 'full' };
    rerender(page());
    expect(await screen.findByText('Ada')).toBeInTheDocument();
    late(answer(game('Player 1', false)));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(screen.getByText('Ada')).toBeInTheDocument();
  });
});
