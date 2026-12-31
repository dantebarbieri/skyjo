import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mockShared = {
  account: null as { id: string; name: string; kind: 'full' | 'guest' } | null,
  getGameToken: vi.fn(() => Promise.resolve('game-token')),
};
vi.mock('@/lib/shared-accounts', () => ({ useSharedAccount: () => mockShared }));
const openShareDialog = vi.fn(() => Promise.resolve());
vi.mock('@danteb/accounts-client/share-dialog', () => ({ openShareDialog }));

import { ShareReplay } from '@/components/share-replay';

const fetchMock = vi.fn();
const answer = (body: unknown, status = 200) =>
  fetchMock.mockImplementation(() => Promise.resolve(new Response(JSON.stringify(body), { status })));
const button = () => screen.queryByRole('button', { name: 'Share replay' });

describe('ShareReplay', () => {
  beforeEach(() => {
    vi.stubGlobal('fetch', fetchMock);
    mockShared.account = { id: 'a', name: 'Ada', kind: 'guest' };
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.clearAllMocks();
    fetchMock.mockReset();
  });

  it('opens the shared dialog for a player who may share', async () => {
    answer({ url: '/shared/abc' });
    render(<ShareReplay localRef="game" />);
    await waitFor(() => expect(button()).toBeInTheDocument());
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith('/skyjo/api/replays/game/share', expect.objectContaining({
      method: 'GET', headers: { Authorization: 'Bearer game-token' },
    }));
    fireEvent.click(button()!);
    await waitFor(() => expect(openShareDialog).toHaveBeenCalledWith(expect.objectContaining({
      game: 'skyjo', localRef: 'game', link: `${location.origin}/skyjo/shared/abc`, guest: true, opener: button(),
    })));
  });

  it('is absent for everyone else', async () => {
    answer({}, 404);
    render(<ShareReplay localRef="game" />);
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    await act(async () => {});
    expect(button()).toBeNull();
  });

  it('asks nothing for someone signed out', async () => {
    mockShared.account = null;
    render(<ShareReplay localRef="game" />);
    await act(async () => {});
    expect(fetchMock).not.toHaveBeenCalled();
    expect(button()).toBeNull();
  });

  it('asks again while the server cannot tell', async () => {
    vi.useFakeTimers();
    answer({}, 503);
    render(<ShareReplay localRef="game" />);
    await act(() => vi.advanceTimersByTimeAsync(100));
    expect(button()).toBeNull();
    answer({ url: null });
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    expect(button()).toBeInTheDocument();
  });
});
