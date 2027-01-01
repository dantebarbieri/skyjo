import { beforeEach, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { AccountsError } from '@danteb/accounts-client';

const mocks = vi.hoisted(() => ({
  client: { getHistoryEntry: vi.fn(), api: vi.fn(), start: vi.fn() },
  sharedScorecard: vi.fn(),
  openScorecardShareDialog: vi.fn(() => Promise.resolve()),
}));
const shared = { enabled: true, settled: true, signedOut: false, account: null as { id: string } | null, client: mocks.client, loginUrl: () => '/accounts/login' };
vi.mock('@/lib/shared-accounts', () => ({ useSharedAccount: () => shared }));
vi.mock('@danteb/accounts-client/scorecard-share', () => ({
  sharedScorecard: mocks.sharedScorecard,
  openScorecardShareDialog: mocks.openScorecardShareDialog,
}));

import { createGame, roundRecords, saveGame, STORAGE_KEY } from '@/lib/manual-scorecard';
import { SavedScorecardRoute, SharedScorecardRoute } from '@/routes/saved-scorecard';

const manual = {
  players: [{ seatId: 's1', name: 'Ann' }, { seatId: 's2', name: 'Bo' }],
  rounds: [
    { scores: { s1: 40, s2: 9 }, raw: { s1: 20, s2: 9 }, wentOut: 's1', doubled: true },
    { scores: { s1: 70, s2: -2 }, raw: { s1: 70, s2: -2 }, wentOut: null, doubled: false },
  ],
};
const entry = { manual, ended_at: '2026-12-01T19:00:00Z', recorded_by: { id: 'bo', name: 'bo' } };

const open = (path: string) => render(
  <MemoryRouter initialEntries={[path]}>
    <Routes>
      <Route path="/scorecard/history/:id" element={<SavedScorecardRoute />} />
      <Route path="/scorecard/shared" element={<SharedScorecardRoute />} />
    </Routes>
  </MemoryRouter>,
);

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.removeItem(STORAGE_KEY);
  Object.assign(shared, { settled: true, signedOut: false, account: { id: 'ann' } });
});

it('turns a sheet into rounds without making up who went out or what was doubled', () => {
  expect(roundRecords(manual.players, manual.rounds)).toEqual([
    { roundNumber: 0, roundScores: [40, 9], rawRoundScores: [20, 9], cumulativeScores: [40, 9], goingOutPlayer: 0 },
    { roundNumber: 1, roundScores: [70, -2], rawRoundScores: [70, -2], cumulativeScores: [110, 7], goingOutPlayer: null },
  ]);
  expect(roundRecords(manual.players, [{ scores: { s1: 4, s2: 9 } }])[0]).toMatchObject({ rawRoundScores: [4, 9], goingOutPlayer: null });
});

it('shows a game from the history and shares it', async () => {
  mocks.client.getHistoryEntry.mockResolvedValue(entry);
  open('/scorecard/history/h1');
  expect(await screen.findByText(/scored by bo/)).toBeTruthy();
  expect(screen.getByText('Bo wins!')).toBeTruthy();
  const rows = screen.getAllByRole('row');
  expect(within(rows[1]).getByText(/20→40/)).toBeTruthy();
  expect(rows[3].textContent).toBe('Total1107');

  fireEvent.click(screen.getByRole('button', { name: 'Share' }));
  await waitFor(() => expect(mocks.openScorecardShareDialog).toHaveBeenCalled());
  const [{ historyId, request }] = mocks.openScorecardShareDialog.mock.calls[0] as unknown as [{ historyId: string; request: (path: string, body?: object, method?: string) => Promise<unknown> }];
  expect(historyId).toBe('h1');
  await request('/x', { kind: 'view' }, 'POST');
  expect(mocks.client.api).toHaveBeenCalledWith('/x', { method: 'POST', body: '{"kind":"view"}' });
});

it('offers to change the scores only to who kept them, on the device with the sheet', async () => {
  const game = { ...createGame(['Ann', 'Bo']), account: { historyId: 'h1', recorderSeat: null, dirty: false, savedAt: 'x' } };
  saveGame(game);
  mocks.client.getHistoryEntry.mockResolvedValue(entry);
  const { unmount } = open('/scorecard/history/h1');
  await screen.findByText('Bo wins!');
  expect(screen.queryByText('Change the scores')).toBeNull();
  unmount();
  shared.account = { id: 'bo' };
  open('/scorecard/history/h1');
  expect((await screen.findByText('Change the scores')).getAttribute('href')).toBe(`/scorecard?id=${game.id}`);
});

it('explains a game it cannot show', async () => {
  Object.assign(shared, { account: null, signedOut: true });
  let page = open('/scorecard/history/h1');
  expect(screen.getByRole('link', { name: 'Sign in' })).toBeTruthy();
  expect(mocks.client.getHistoryEntry).not.toHaveBeenCalled();
  page.unmount();

  shared.signedOut = false;
  page = open('/scorecard/history/h1');
  fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
  expect(mocks.client.start).toHaveBeenCalled();
  page.unmount();

  shared.account = { id: 'ann' };
  mocks.client.getHistoryEntry.mockRejectedValueOnce(new AccountsError('not_found'));
  page = open('/scorecard/history/h1');
  expect((await screen.findByRole('alert')).textContent).toContain('not in your history');
  page.unmount();

  mocks.client.getHistoryEntry.mockRejectedValueOnce(new AccountsError('network')).mockResolvedValueOnce(entry);
  open('/scorecard/history/h1');
  fireEvent.click(await screen.findByRole('button', { name: 'Try again' }));
  expect(await screen.findByText('Bo wins!')).toBeTruthy();
});

it('shows a shared sheet, and says when the link has stopped', async () => {
  mocks.sharedScorecard.mockResolvedValue({ game: 'skyjo', ended_at: entry.ended_at, shared_by: { name: 'ann', seat_id: 's1' }, manual });
  const { unmount } = open('/scorecard/shared#secret');
  expect(await screen.findByRole('heading', { name: 'A game shared by ann' })).toBeTruthy();
  expect(mocks.sharedScorecard).toHaveBeenCalledWith('secret');
  expect(screen.queryByRole('button', { name: 'Share' })).toBeNull();
  unmount();
  mocks.sharedScorecard.mockRejectedValue(new AccountsError('share_link_invalid'));
  open('/scorecard/shared#old');
  expect(await screen.findByRole('heading', { name: /does not work any more/ })).toBeTruthy();
});
