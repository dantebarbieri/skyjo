import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import SharedReplayRoute from '@/routes/shared-replay';

const TOKEN = '0123456789abcdef0123456789abcdef01234567';
const names = ['Player 1', 'Ada', 'Player 3'];
const view = {
  num_players: 3, player_names: names, num_rows: 3, num_cols: 4, round_number: 0, phase: 'Playing',
  current_player: 0, boards: names.map(() => Array(12).fill({ Revealed: 3 })), deck: [1], discard_piles: [[7]],
  cumulative_scores: [40, 50, 101],
};
const shared = {
  replay_format: 1, game: 'skyjo', rules_rev: 2, engine_build: 'skyjo-server/test', shared_by: 1,
  header: {
    seats: [
      { seat: 0, display_name: 'Player 1' },
      { seat: 1, display_name: 'Ada' },
      { seat: 2, display_name: 'Player 3', bot_strategy: 'Random', stand_in: true },
    ],
    config: { rules_name: 'Standard', num_players: 3 },
    outcome: { final_scores: [40, 50, 101], winners: [0], rounds: 1 },
  },
  steps: [{ idx: 0, label: 'Deal', view_after: view }, { idx: 1, actor_seat: 1, label: 'Ada flips card 3', view_after: view }],
};

const fetchMock = vi.fn();
const answer = (body: unknown, status = 200) =>
  fetchMock.mockImplementation(() => Promise.resolve(new Response(JSON.stringify(body), { status })));
const open = () =>
  render(
    <MemoryRouter initialEntries={[`/shared/${TOKEN}`]}>
      <Routes>
        <Route path="shared/:token" element={<SharedReplayRoute />} />
      </Routes>
    </MemoryRouter>,
  );

describe('/shared/:token', () => {
  beforeEach(() => vi.stubGlobal('fetch', fetchMock));
  afterEach(() => {
    vi.unstubAllGlobals();
    fetchMock.mockReset();
  });

  it('plays the public copy from its start, without an account', async () => {
    answer(shared);
    const { unmount } = open();
    expect(await screen.findByRole('heading', { name: 'A game shared by Ada' })).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(`/skyjo/api/shared/${TOKEN}`, { cache: 'no-store', credentials: 'omit' });
    expect(screen.getByTestId('step-label')).toHaveTextContent('Deal');
    fireEvent.click(screen.getByText('Next'));
    expect(screen.getByTestId('step-label')).toHaveTextContent('Ada flips card 3');
    expect(screen.getByRole('link', { name: /as data/ })).toHaveAttribute('href', `/skyjo/api/shared/${TOKEN}`);
    expect(document.title).toBe('Shared replay | Skyjo');
    const robots = () => document.querySelector('meta[name=robots]');
    expect(robots()).toHaveAttribute('content', expect.stringContaining('noindex'));
    unmount();
    expect(robots()).toBeNull();
  });

  it.each([
    [404, 'This link does not work any more'],
    [422, 'This replay cannot be played here'],
  ])('explains a %i', async (status, title) => {
    answer({}, status);
    open();
    expect(await screen.findByRole('heading', { name: title })).toBeInTheDocument();
    expect(screen.queryByRole('link', { name: /as data/ })).toBeNull();
  });

  it('offers the data of a replay that only this page cannot play', async () => {
    answer({ ...shared, replay_format: 99 });
    open();
    expect(await screen.findByRole('heading', { name: 'This replay cannot be played here' })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /as data/ })).toBeInTheDocument();
  });

  it('tries again after a failure', async () => {
    fetchMock.mockRejectedValueOnce(new TypeError('offline'));
    open();
    const again = await screen.findByRole('button', { name: 'Try again' });
    answer(shared);
    fireEvent.click(again);
    await waitFor(() => expect(screen.getByRole('heading', { name: 'A game shared by Ada' })).toBeInTheDocument());
  });
});
