import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { MemoryRouter, Routes, Route } from 'react-router-dom';

const mockShared = {
  enabled: true,
  account: null as { id: string; name: string; kind: 'full' } | null,
  getGameToken: vi.fn(() => Promise.resolve('game-token')),
};
const mockAuth = { accessToken: null as string | null };
vi.mock('@/lib/shared-accounts', () => ({ useSharedAccount: () => mockShared }));
vi.mock('@/contexts/auth-context', () => ({ useAuth: () => mockAuth }));
vi.mock('@/components/replay-section', () => ({ default: () => <div>Replay viewer</div> }));

import GameDetailRoute from '@/routes/game-detail';

const player = (name: string, final_score: number, is_winner: boolean) => ({
  name,
  final_score,
  is_winner,
  is_bot: false,
});

const score = (player_index: number, value: number) => ({
  player_index,
  raw_score: value,
  adjusted_score: value,
  cumulative_score: value,
  went_out: false,
  was_penalized: false,
});

const detail = (can_replay?: boolean) => ({
  id: 'public-id',
  room_code: 'ABC234',
  rules: 'Standard',
  num_players: 2,
  num_rounds: 1,
  created_at: '2026-01-01T00:00:00Z',
  players: [player('Ada', 12, true), player('Bob', 101, false)],
  rounds: [{ round_number: 1, scores: [score(0, 12), score(1, 101)] }],
  can_replay,
});

const history = {
  seed: 1,
  num_players: 2,
  strategy_names: ['Ada', 'Bob'],
  rules_name: 'Standard',
  rounds: [],
  final_scores: [12, 101],
  winners: [0],
};

const SENTENCE = 'Only the people who played can watch this game again.';

describe('/leaderboard/:gameId', () => {
  const fetchMock = vi.fn();
  const respond = (canReplay?: boolean) =>
    fetchMock.mockImplementation((url: string) =>
      Promise.resolve(
        new Response(JSON.stringify(url.endsWith('/replay') ? history : detail(canReplay))),
      ),
    );
  const renderPage = () =>
    render(
      <MemoryRouter initialEntries={['/leaderboard/public-id']}>
        <Routes>
          <Route path="leaderboard/:gameId" element={<GameDetailRoute />} />
        </Routes>
      </MemoryRouter>,
    );

  beforeEach(() => {
    vi.stubGlobal('fetch', fetchMock);
    mockShared.enabled = true;
    mockShared.account = null;
    mockAuth.accessToken = null;
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    fetchMock.mockReset();
  });

  it.each([false, undefined])('shows only the score sheet when can_replay is %s', async (canReplay) => {
    respond(canReplay);
    renderPage();
    expect(await screen.findByRole('heading', { name: 'Score sheet' })).toBeInTheDocument();
    expect(screen.getByText(SENTENCE)).toBeInTheDocument();
    expect(screen.queryByText('Watch the game again')).not.toBeInTheDocument();
    expect(fetchMock.mock.calls[0][1]).toEqual({ headers: {} });
  });

  it('gives only the day of other people’s games', async () => {
    fetchMock.mockImplementation(() =>
      Promise.resolve(
        new Response(
          JSON.stringify({ ...detail(false), room_code: null, yours: false, created_at: '2026-03-05T00:00:00Z' }),
        ),
      ),
    );
    renderPage();
    expect(await screen.findByText(/Mar.* 5.*2026$/)).toBeInTheDocument();
    expect(screen.queryByText(/^Room /)).not.toBeInTheDocument();
  });

  it('loads the replay with the game token', async () => {
    mockShared.account = { id: 'a', name: 'Ada', kind: 'full' };
    respond(true);
    renderPage();
    fireEvent.click(await screen.findByText('Watch the game again'));
    expect(await screen.findByText('Replay viewer')).toBeInTheDocument();
    expect(screen.queryByText(SENTENCE)).not.toBeInTheDocument();
    const auth = { headers: { Authorization: 'Bearer game-token' } };
    expect(fetchMock.mock.calls).toEqual([
      ['/skyjo/api/games/public-id', auth],
      ['/skyjo/api/games/public-id/replay', auth],
    ]);
  });

  it('sends the legacy token without shared accounts', async () => {
    mockShared.enabled = false;
    mockAuth.accessToken = 'legacy-token';
    respond(true);
    renderPage();
    await screen.findByText('Watch the game again');
    await waitFor(() =>
      expect(fetchMock).toHaveBeenCalledWith('/skyjo/api/games/public-id', {
        headers: { Authorization: 'Bearer legacy-token' },
      }),
    );
  });
});
