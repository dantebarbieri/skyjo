import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import { MemoryRouter, Routes, Route } from 'react-router-dom';
import { isSupportedBundle, loadReplay, type ReplayBundle } from '@/lib/replay-bundle';

const mockShared = {
  enabled: true,
  settled: true,
  signedOut: false,
  loginUrl: () => '/accounts/login',
  account: null as { id: string; name: string; kind: 'full' } | null,
  getGameToken: vi.fn(() => Promise.resolve('game-token')),
};
vi.mock('@/lib/shared-accounts', () => ({ useSharedAccount: () => mockShared }));

import ReplayRoute from '@/routes/replay';

const view = (round: number, scores: number[]) => ({
  num_players: 2,
  player_names: ['Ada', 'Bot'],
  num_rows: 3,
  num_cols: 4,
  round_number: round,
  phase: 'Playing',
  current_player: 0,
  boards: [Array(12).fill({ Hidden: 5 }), Array(12).fill({ Revealed: 3 })],
  deck: [1, 2, 3],
  discard_piles: [[7]],
  cumulative_scores: scores,
});

const bundle: ReplayBundle = {
  replay_format: 1,
  game: 'skyjo',
  rules_rev: 2,
  engine_build: 'skyjo-server/test',
  header: {
    seats: [
      { seat: 0, display_name: 'Ada' },
      { seat: 1, display_name: 'Bot', bot_strategy: 'Greedy' },
    ],
    config: { rules_name: 'Standard', num_players: 2 },
    outcome: { final_scores: [40, 101], winners: [0], rounds: 3 },
  },
  steps: [
    { idx: 0, label: 'Deal', view_after: view(0, [0, 0]) },
    { idx: 1, actor_seat: 0, label: 'Ada flips card 3', view_after: view(0, [40, 101]) },
  ],
};

function jsonResponse(body: unknown, status = 200) {
  return Promise.resolve(new Response(JSON.stringify(body), { status }));
}

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="replay/:id" element={<ReplayRoute />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe('replay bundle helpers', () => {
  it('accepts only known formats and rules revisions', () => {
    expect(isSupportedBundle(bundle)).toBe(true);
    expect(isSupportedBundle({ ...bundle, replay_format: 99 })).toBe(false);
    expect(isSupportedBundle({ ...bundle, rules_rev: 1 })).toBe(false);
    expect(isSupportedBundle(null)).toBe(false);
  });

  it('sends the game token and maps 404 to unavailable', async () => {
    const fetchImpl = vi.fn(() => jsonResponse({}, 404));
    expect(await loadReplay('abc', 'tok', fetchImpl as unknown as typeof fetch)).toEqual({ status: 'unavailable' });
    expect(fetchImpl).toHaveBeenCalledWith('/skyjo/api/replays/abc', { headers: { Authorization: 'Bearer tok' } });
  });
});

describe('/replay/:id', () => {
  const fetchMock = vi.fn();
  beforeEach(() => {
    vi.stubGlobal('fetch', fetchMock);
    mockShared.account = { id: 'a', name: 'Ada', kind: 'full' };
    mockShared.settled = true;
    mockShared.signedOut = false;
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    fetchMock.mockReset();
  });

  it('steps through stored views', async () => {
    fetchMock.mockImplementation(() => jsonResponse(bundle));
    renderAt('/replay/abc');
    expect(await screen.findByTestId('step-label')).toHaveTextContent('Ada flips card 3');
    fireEvent.click(screen.getByText('First'));
    expect(screen.getByTestId('step-label')).toHaveTextContent('Deal');
    expect(fetchMock.mock.calls[0][1]).toEqual({ headers: { Authorization: 'Bearer game-token' } });
  });

  it('offers a download for unsupported replays', async () => {
    fetchMock.mockImplementation(() => jsonResponse({ ...bundle, replay_format: 99 }));
    renderAt('/replay/abc');
    expect(
      await screen.findByText("This replay was recorded by an older version and can't be played here"),
    ).toBeInTheDocument();
    expect(screen.getByText('Download replay JSON')).toBeInTheDocument();
  });

  it('asks to sign in when signed out', async () => {
    mockShared.account = null;
    mockShared.signedOut = true;
    fetchMock.mockImplementation(() => jsonResponse({}, 404));
    renderAt('/replay/abc');
    expect(await screen.findByRole('link', { name: 'Sign in' })).toHaveAttribute('href', '/accounts/login');
  });

  it('does not ask to sign in when accounts cannot be reached', async () => {
    mockShared.account = null;
    fetchMock.mockImplementation(() => jsonResponse({}, 404));
    renderAt('/replay/abc');
    expect(await screen.findByText('Replay unavailable')).toBeInTheDocument();
  });

  it('shows unavailable for a missing bundle', async () => {
    fetchMock.mockImplementation(() => jsonResponse({}, 404));
    renderAt('/replay/abc');
    expect(await screen.findByText('Replay unavailable')).toBeInTheDocument();
  });
});
