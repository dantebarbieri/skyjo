import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { act, render, screen, fireEvent, waitFor } from '@testing-library/react';
import { MemoryRouter, Routes, Route } from 'react-router-dom';
import { AccountsError } from '@danteb/accounts-client';

const client = {
  saveManualGame: vi.fn(),
  getManualGame: vi.fn(),
  createClaimLinks: vi.fn(),
  revokeClaimLinks: vi.fn(),
  deleteManualGame: vi.fn(),
};
const shared = {
  enabled: true,
  settled: true,
  signedOut: false,
  account: null as { id: string; name: string; kind: 'full' | 'guest' } | null,
  getGameToken: vi.fn(),
  loginUrl: vi.fn((mode?: string) => `/accounts/${mode ?? 'login'}`),
  client: client as unknown,
};
vi.mock('@/lib/shared-accounts', () => ({ useSharedAccount: () => shared }));
const { copyLink } = vi.hoisted(() => ({ copyLink: vi.fn(() => Promise.resolve(true)) }));
vi.mock('@danteb/accounts-client/replay-share', () => ({
  copyLink,
  openShareSheet: vi.fn(() => Promise.resolve(true)),
  hasShareSheet: () => false,
}));

const { openScorecardShareDialog } = vi.hoisted(() => ({ openScorecardShareDialog: vi.fn(() => Promise.resolve()) }));
vi.mock('@danteb/accounts-client/scorecard-share', () => ({ openScorecardShareDialog }));

import ScorecardRoute from '@/routes/scorecard';
import { SAVE_RETRY_DELAYS_MS } from '@/components/scorecard-account';
import { createGame, loadGames, saveGame, setScore, STORAGE_KEY, type ManualGame } from '@/lib/manual-scorecard';

function finished(): ManualGame {
  let g = createGame(['Ana', 'Dante']);
  g = setScore(g, 0, 's1', -3);
  return setScore(g, 0, 's2', 104);
}

function remoteGame(g: ManualGame, statuses: Record<string, string> = {}) {
  return {
    id: 'h1', client_id: g.id, game: 'skyjo', players: g.players.map((p) => ({
      seat_id: p.seatId, name: p.name, total: 0, place: 1, status: statuses[p.seatId] ?? 'open', account: null, link_expires_at: null,
    })),
  };
}

function renderAt(url: string) {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <Routes><Route path="/scorecard" element={<ScorecardRoute />} /></Routes>
    </MemoryRouter>,
  );
}

describe('ScorecardRoute with accounts', () => {
  const retryDelays = [...SAVE_RETRY_DELAYS_MS];
  beforeEach(() => {
    localStorage.removeItem(STORAGE_KEY);
    shared.account = { id: 'a', name: 'Dante', kind: 'full' };
    shared.signedOut = false;
    SAVE_RETRY_DELAYS_MS.splice(0, SAVE_RETRY_DELAYS_MS.length, 1, 1, 1);
  });
  afterEach(() => {
    vi.clearAllMocks();
    for (const fn of Object.values(client)) fn.mockReset();
    SAVE_RETRY_DELAYS_MS.splice(0, SAVE_RETRY_DELAYS_MS.length, ...retryDelays);
  });

  it('saves a finished sheet with the recorder seat and remembers it', async () => {
    const g = finished();
    saveGame(g);
    client.saveManualGame.mockImplementation(async () => ({ status: 'stored', game: remoteGame(g, { s2: 'recorder' }) }));
    client.getManualGame.mockResolvedValue(remoteGame(g, { s2: 'recorder' }));
    renderAt(`/scorecard?id=${g.id}`);

    fireEvent.change(screen.getByLabelText('I was'), { target: { value: 's2' } });
    fireEvent.click(screen.getByText('Save to my account'));
    expect(await screen.findByText('Saved to your account.')).toBeTruthy();

    const [sheet, options] = client.saveManualGame.mock.calls[0];
    expect(options).toEqual({ recorderSeat: 's2' });
    expect(sheet.id).toBe(g.id);
    expect(sheet).not.toHaveProperty('account');
    expect(loadGames()[0].account).toMatchObject({ historyId: 'h1', recorderSeat: 's2', dirty: false });
  });

  it('saves again after an edit of a saved sheet', async () => {
    const g = { ...finished(), account: { historyId: 'h1', recorderSeat: 's1', dirty: false, savedAt: 'x' } };
    saveGame(g);
    client.saveManualGame.mockImplementation(async () => ({ status: 'updated', game: remoteGame(g) }));
    client.getManualGame.mockResolvedValue(remoteGame(g));
    renderAt(`/scorecard?id=${g.id}`);
    expect(screen.getByText('Saved to your account.')).toBeTruthy();
    expect(client.saveManualGame).not.toHaveBeenCalled();

    const cell = screen.getByLabelText('Round 1, Dante');
    fireEvent.change(cell, { target: { value: '110' } });
    fireEvent.blur(cell);
    await waitFor(() => expect(client.saveManualGame).toHaveBeenCalledTimes(1));
    expect(client.saveManualGame.mock.calls[0][0].rounds[0].raw.s2).toBe(110);
    expect(client.saveManualGame.mock.calls[0][1]).toEqual({ recorderSeat: 's1' });
    await waitFor(() => expect(loadGames()[0].account?.dirty).toBe(false));
  });

  it('retries network failures and keeps the sheet when a save is refused', async () => {
    const g = finished();
    saveGame(g);
    client.saveManualGame
      .mockRejectedValueOnce(new AccountsError('network'))
      .mockRejectedValueOnce(new AccountsError('internal', undefined, 503))
      .mockResolvedValueOnce({ status: 'stored', game: remoteGame(g) });
    client.getManualGame.mockResolvedValue(remoteGame(g));
    renderAt(`/scorecard?id=${g.id}`);
    fireEvent.click(screen.getByText('Save to my account'));
    expect(await screen.findByText('Saved to your account.')).toBeTruthy();
    expect(client.saveManualGame).toHaveBeenCalledTimes(3);

    localStorage.removeItem(STORAGE_KEY);
    const h = finished();
    saveGame(h);
    client.saveManualGame.mockReset();
    client.saveManualGame.mockRejectedValue(new AccountsError('invalid_manual_score', undefined, 422));
    renderAt(`/scorecard?id=${h.id}`);
    fireEvent.click(screen.getAllByText('Save to my account').at(-1)!);
    expect(await screen.findByRole('alert')).toBeTruthy();
    expect(client.saveManualGame).toHaveBeenCalledTimes(1);
    expect(loadGames()[0].id).toBe(h.id);
    expect(loadGames()[0].account).toBeUndefined();
  });

  it('sends claim links, copies one and revokes it', async () => {
    const g = { ...finished(), account: { historyId: 'h1', recorderSeat: 's1', dirty: false, savedAt: 'x' } };
    saveGame(g);
    client.getManualGame.mockResolvedValue(remoteGame(g, { s1: 'recorder' }));
    client.createClaimLinks.mockResolvedValue({
      links: [{ seat_id: 's2', name: 'Dante', url: 'https://games.danteb.com/accounts/manual/claim#t', expires_at: 'x' }],
    });
    client.revokeClaimLinks.mockResolvedValue({ revoked: 1 });
    renderAt(`/scorecard?id=${g.id}`);

    expect(await screen.findByText('You')).toBeTruthy();
    fireEvent.click(screen.getByText('Send links to the other players'));
    const field = await screen.findByLabelText('Link for Dante');
    expect((field as HTMLInputElement).value).toBe('https://games.danteb.com/accounts/manual/claim#t');
    expect(client.createClaimLinks).toHaveBeenCalledWith(g.id);

    fireEvent.click(screen.getByLabelText('Copy link for Dante'));
    expect(copyLink).toHaveBeenCalledWith('https://games.danteb.com/accounts/manual/claim#t', field);

    fireEvent.click(screen.getByLabelText('Revoke link for Dante'));
    await waitFor(() => expect(screen.queryByLabelText('Link for Dante')).toBeNull());
    expect(client.revokeClaimLinks).toHaveBeenCalledWith(g.id, ['s2']);
    expect(JSON.stringify(localStorage.getItem(STORAGE_KEY))).not.toContain('claim#');
  });

  it('opens the sharing dialog for a saved sheet', async () => {
    const g = { ...finished(), account: { historyId: 'h1', recorderSeat: 's1', dirty: false, savedAt: 'x' } };
    saveGame(g);
    client.getManualGame.mockResolvedValue(remoteGame(g));
    renderAt(`/scorecard?id=${g.id}`);
    fireEvent.click(screen.getByRole('button', { name: 'Share' }));
    await waitFor(() => expect(openScorecardShareDialog).toHaveBeenCalledWith(expect.objectContaining({ historyId: 'h1' })));
  });

  it('asks guests to save their account first and signed-out visitors to sign in', () => {
    const g = finished();
    saveGame(g);
    shared.account = { id: 'a', name: 'Guest', kind: 'guest' };
    const { unmount } = renderAt(`/scorecard?id=${g.id}`);
    expect(screen.getByText('Save your account first').getAttribute('href')).toBe('/accounts/upgrade');
    expect(screen.queryByText('Save to my account')).toBeNull();
    unmount();

    shared.account = null;
    shared.signedOut = true;
    renderAt(`/scorecard?id=${g.id}`);
    expect(screen.getByText('Sign in').getAttribute('href')).toBe('/accounts/login');
    expect(client.saveManualGame).not.toHaveBeenCalled();
  });

  it('shows nothing for accounts when they cannot be reached', () => {
    const g = createGame(['Ana', 'Dante']);
    saveGame(g);
    shared.account = null;
    renderAt(`/scorecard?id=${g.id}`);
    expect(screen.queryByText(/sign in|account/i)).toBeNull();
  });

  it('deletes a saved sheet from the account too when asked', async () => {
    const g = { ...finished(), account: { historyId: 'h1', recorderSeat: null, dirty: false, savedAt: 'x' } };
    saveGame(g);
    client.deleteManualGame.mockRejectedValueOnce(new AccountsError('network')).mockResolvedValueOnce({ deleted: true });
    renderAt('/scorecard');
    fireEvent.click(screen.getByTitle('Delete game'));
    fireEvent.click(screen.getByText('Delete here and from my account'));
    expect(await screen.findByRole('alert')).toBeTruthy();
    expect(loadGames()).toHaveLength(1);

    fireEvent.click(screen.getByText('Delete here and from my account'));
    await waitFor(() => expect(loadGames()).toHaveLength(0));
    expect(client.deleteManualGame).toHaveBeenLastCalledWith(g.id);
  });

  it('can delete a saved sheet only on this device', async () => {
    const g = { ...finished(), account: { historyId: 'h1', recorderSeat: null, dirty: false, savedAt: 'x' } };
    saveGame(g);
    renderAt('/scorecard');
    fireEvent.click(screen.getByTitle('Delete game'));
    await act(async () => { fireEvent.click(screen.getByText('Only on this device')); });
    expect(loadGames()).toHaveLength(0);
    expect(client.deleteManualGame).not.toHaveBeenCalled();
  });
});
