import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, useLocation } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AccountsError } from '@danteb/accounts-client';

const accounts = vi.hoisted(() => ({
  client: { api: vi.fn(), resync: vi.fn() },
  matchmaking: { state: 'none' } as Record<string, unknown>,
}));
vi.mock('@danteb/accounts-react', () => ({ useAccount: () => accounts }));
vi.mock('@/components/ui/select', () => ({
  Select: ({ value, onValueChange, children }: { value: string; onValueChange: (value: string) => void; children: React.ReactNode }) => (
    <select value={value} onChange={e => onValueChange(e.target.value)}>{children}</select>
  ),
  SelectTrigger: () => null,
  SelectValue: () => null,
  SelectContent: ({ children }: { children: React.ReactNode }) => children,
  SelectItem: ({ value, children }: { value: string; children: React.ReactNode }) => <option value={value}>{children}</option>,
}));

import { FindMatch, matchRoomPath } from '../find-match';

describe('matchRoomPath', () => {
  it('maps room links of this game to the room page', () => {
    expect(matchRoomPath(`${window.location.origin}/skyjo/rooms/ABC123`)).toBe('/rooms/ABC123');
    expect(matchRoomPath('/skyjo/rooms/ABC_1-3')).toBe('/rooms/ABC_1-3');
  });

  it('maps party links, where casual matches meet', () => {
    const party = '/party/3f2b8c1e-7a4d-4e0b-9c55-0d1f6a2b7e90';
    expect(matchRoomPath(`${window.location.origin}/skyjo${party}`)).toBe(party);
    expect(matchRoomPath(`/flip7${party}`)).toBeNull();
  });

  it('leaves other origins and paths alone', () => {
    expect(matchRoomPath('https://other.example/skyjo/rooms/ABC123')).toBeNull();
    expect(matchRoomPath(`${window.location.origin}/skyjo/play/online`)).toBeNull();
    expect(matchRoomPath(`${window.location.origin}/skyjo/rooms/ABC/extra`)).toBeNull();
    expect(matchRoomPath(`${window.location.origin}/rooms/ABC123`)).toBeNull();
    expect(matchRoomPath('/sorry/rooms/ABC123')).toBeNull();
  });
});

describe('FindMatch', () => {
  const config = {
    enabled: true, game: 'skyjo', rules_version: '2', variant: '',
    pools: [{ pool: 'skyjo:ffa', rated: true }, { pool: 'skyjo:casual', rated: false }],
  };
  const Where = () => <p data-testid="path">{useLocation().pathname}</p>;
  const lobby = () => <MemoryRouter initialEntries={['/play/online']}><Where /><FindMatch /></MemoryRouter>;
  const find = async () => userEvent.click(await screen.findByRole('button', { name: 'Find a match' }));

  beforeEach(() => {
    accounts.matchmaking = { state: 'none' };
    accounts.client.api.mockReset().mockResolvedValue({ state: 'queued' });
    accounts.client.resync.mockReset().mockResolvedValue(undefined);
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify(config))));
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("looks for casual players in the portal's queue", async () => {
    render(lobby());
    await find();
    const [path, init] = accounts.client.api.mock.calls[0];
    expect(path).toBe('/v1/matchmaking/casual');
    expect(JSON.parse(init.body)).toEqual({ game: 'skyjo' });
  });

  it('looks for rated players with exactly the fields accounts reads', async () => {
    render(lobby());
    await userEvent.selectOptions(await screen.findByRole('combobox'), 'Rated');
    await find();
    const [path, init] = accounts.client.api.mock.calls[0];
    expect(path).toBe('/v1/matchmaking/queue');
    expect(JSON.parse(init.body)).toEqual({ game: 'skyjo', variant: '', pool: 'skyjo:ffa', rated: true, rules_version: '2' });
  });

  it('does not call a refusal an outage', async () => {
    accounts.client.api.mockRejectedValueOnce(new AccountsError('unavailable', undefined, 422));
    render(lobby());
    await find();
    expect(await screen.findByText(/turned down this request \(error 422\)/)).toBeInTheDocument();
    expect(screen.queryByText(/temporarily unavailable/)).toBeNull();

    accounts.client.api.mockRejectedValueOnce(new AccountsError('unavailable', undefined, 503));
    await find();
    expect(await screen.findByText(/temporarily unavailable/)).toBeInTheDocument();
  });

  it('asks what became of a match, goes there once, and offers the way back', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    accounts.matchmaking = { state: 'reserved', request_id: 'r' };
    const { rerender, unmount } = render(lobby());
    await screen.findByText('Match found!');
    await act(() => vi.advanceTimersByTimeAsync(2100));
    expect(accounts.client.resync).toHaveBeenCalled();

    const party = '/party/3f2b8c1e-7a4d-4e0b-9c55-0d1f6a2b7e90';
    accounts.matchmaking = { state: 'assigned', request_id: 'r', url: `${window.location.origin}/skyjo${party}` };
    rerender(lobby());
    expect(screen.getByTestId('path')).toHaveTextContent(party);
    unmount();

    render(lobby());
    const back = await screen.findByRole('button', { name: 'Back to the game' });
    expect(screen.getByTestId('path')).toHaveTextContent('/play/online');
    await userEvent.click(back);
    expect(screen.getByTestId('path')).toHaveTextContent(party);
  });
});
