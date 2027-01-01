import { beforeEach, afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import type { ReactNode } from 'react';
import type { Features } from '@/lib/features';

const ada = { id: 'a', name: 'Ada', kind: 'full' as const };
const client = { settingsUrl: () => 'https://host/accounts/settings' };
const mockShared = {
  enabled: true,
  account: null as typeof ada | null,
  client: client as typeof client | null,
  getGameToken: vi.fn(() => Promise.resolve('game-token')),
  loginUrl: () => 'https://host/accounts/login',
};
vi.mock('@/lib/shared-accounts', () => ({ useSharedAccount: () => mockShared }));
vi.mock('@/contexts/auth-context', () => ({ useAuth: () => ({ accessToken: null }) }));
vi.mock('@/routes/leaderboard', () => ({ default: () => <h1>All online games</h1> }));
vi.mock('@/routes/genetic-manage', () => ({ default: () => <h1>Train it</h1> }));

import { NavLinks } from '@/components/nav-bar';
import OldLoginRoute from '@/routes/old-login';
import TrainingOverRoute from '@/routes/training-over';
import YourGamesRoute from '@/routes/your-games';

const game = (id: string, your_score: number) => ({
  id, room_code: 'ABC234', rules: 'Standard', num_players: 2, num_rounds: 1, created_at: '2026-04-16T18:00:00Z', yours: true, your_score,
  players: [
    { name: 'Ada', final_score: your_score, is_winner: true, is_bot: false },
    { name: 'Mia', final_score: 101, is_winner: false, is_bot: true, bot_strategy: 'Greedy' },
  ],
});

describe('removed pages', () => {
  const fetchMock = vi.fn();
  const answer = (features: Partial<Features> | null, games: unknown[] = [], total = games.length) =>
    fetchMock.mockImplementation((url: string) =>
      Promise.resolve(
        url.endsWith('/features')
          ? features ? new Response(JSON.stringify(features)) : new Response('', { status: 404 })
          : new Response(JSON.stringify({ games, total, page: 1, per_page: 25 })),
      ));
  const show = (page: ReactNode) => render(<MemoryRouter>{page}</MemoryRouter>);
  const asked = () => fetchMock.mock.calls.map(([url]) => url as string);

  beforeEach(() => {
    vi.stubGlobal('fetch', fetchMock);
    Object.assign(mockShared, { enabled: true, account: null, client });
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    fetchMock.mockReset();
  });

  it('/leaderboard says where the games went and asks for no list', async () => {
    answer({});
    show(<YourGamesRoute />);
    expect(screen.getByRole('link', { name: 'Open your history' })).toHaveAttribute('href', '/accounts/history?game=skyjo');
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    expect(asked()).toEqual(['/skyjo/api/features']);
  });

  it('/leaderboard leads a player to their own games', async () => {
    mockShared.account = ada;
    answer({}, [game('old', 12)]);
    show(<YourGamesRoute />);
    const link = await screen.findByRole('link', { name: /2026.*Ada and Mia\. You had 12 points\./ });
    expect(link).toHaveAttribute('href', '/leaderboard/old');
    const [url, init] = fetchMock.mock.calls.find(([url]) => url.includes('/games'))!;
    expect(url).toContain('mine=true');
    expect(init.headers).toEqual({ Authorization: 'Bearer game-token' });
    expect(screen.queryByRole('button', { name: 'Show more' })).not.toBeInTheDocument();
  });

  it('/leaderboard shows more of them on request', async () => {
    mockShared.account = ada;
    answer({}, Array.from({ length: 25 }, (_, i) => game(`first-${i}`, i)), 26);
    show(<YourGamesRoute />);
    const more = await screen.findByRole('button', { name: 'Show more' });
    answer({}, [game('last', 77)], 26);
    fireEvent.click(more);
    expect(await screen.findByRole('link', { name: /77 points/ })).toBeInTheDocument();
    expect(screen.getAllByRole('link', { name: /points/ })).toHaveLength(26);
    expect(asked().at(-1)).toContain('page=2');
    expect(screen.queryByRole('button', { name: 'Show more' })).not.toBeInTheDocument();
  });

  it('the pages of the old login lead to the shared account', () => {
    answer({});
    const { unmount } = show(<OldLoginRoute page={<h1>Old page</h1>} />);
    expect(screen.getByRole('heading', { name: 'One account for all games' })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Sign in' })).toHaveAttribute('href', 'https://host/accounts/login');
    unmount();
    mockShared.account = ada;
    show(<OldLoginRoute page={<h1>Old page</h1>} />);
    expect(screen.getByRole('link', { name: 'Account settings' })).toHaveAttribute('href', 'https://host/accounts/settings');
  });

  it('the page to train Genetic says that it is over', () => {
    answer(null);
    show(<TrainingOverRoute />);
    expect(screen.getByRole('heading', { name: 'Genetic has finished learning' })).toBeInTheDocument();
  });

  it.each([
    ['game_list', <YourGamesRoute />, 'All online games'],
    ['legacy_login', <OldLoginRoute page={<h1>Old page</h1>} />, 'Old page'],
    ['genetic_training', <TrainingOverRoute />, 'Train it'],
  ])('come back while the server has %s on', async (feature, page, heading) => {
    answer({ [feature]: true });
    show(page);
    expect(await screen.findByRole('heading', { name: heading })).toBeInTheDocument();
  });

  it('are not in the menu', () => {
    const { container, unmount } = show(<NavLinks variant="desktop" />);
    const links = () => [...container.querySelectorAll('a')].map((a) => a.getAttribute('href'));
    expect(links()).toEqual(['/play', '/rules', '/scorecard', '/simulator', '/accounts/history?game=skyjo', '/']);
    unmount();
    Object.assign(mockShared, { enabled: false, client: null });
    show(<NavLinks variant="desktop" />);
    expect(screen.queryByText('Your games')).not.toBeInTheDocument();
  });
});
