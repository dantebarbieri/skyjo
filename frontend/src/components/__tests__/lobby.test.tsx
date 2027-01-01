import { describe, it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Lobby } from '../online/lobby';
import type { RoomLobbyState } from '@/hooks/use-online-game';

type Player = RoomLobbyState['players'][number];
const person = (slot: number, name: string, more: Partial<Player> = {}): Player =>
  ({ slot, name, player_type: { kind: 'Human' }, connected: true, ready: false, ...more });
const free = (slot: number): Player => ({ slot, name: '', player_type: { kind: 'Empty' }, connected: false, ready: false });

function lobby(players: Player[], you = 0, more: Partial<RoomLobbyState> = {}) {
  const on = {
    onConfigureSlot: vi.fn(), onSetNumPlayers: vi.fn(), onSetRules: vi.fn(), onSetTurnTimer: vi.fn(), onKickPlayer: vi.fn(),
    onBanPlayer: vi.fn(), onPromoteHost: vi.fn(), onStartGame: vi.fn(), onSetReady: vi.fn(), onLeave: vi.fn(),
  };
  const state: RoomLobbyState = {
    room_code: 'ABC234', players, num_players: players.length, rules: 'Standard', creator: 0,
    available_strategies: ['Random', 'Greedy'], available_rules: ['Standard'], idle_timeout_secs: 1800, turn_timer_secs: 60,
    last_winners: [], genetic_games_trained: 0, genetic_generation: 0, ...more,
  };
  render(<Lobby state={state} you={you} {...on} />);
  return on;
}
const click = (name: string) => userEvent.click(screen.getByRole('button', { name }));

describe('Lobby', () => {
  it('says what is missing, and fills a seat with one tap', async () => {
    const on = lobby([person(0, 'Ann'), free(1)]);
    expect(screen.getByText(/^One seat is still free/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Start game' })).toBeDisabled();
    await click('Add a bot to seat 2');
    expect(on.onConfigureSlot).toHaveBeenCalledWith(1, 'Bot:Greedy');
  });

  it('names who is not ready', () => {
    lobby([person(0, 'Ann'), person(1, 'Ben'), person(2, 'Cleo', { ready: true })]);
    expect(screen.getByText('Waiting for Ben to be ready.')).toBeInTheDocument();
  });

  it('removes only the last seat', async () => {
    const on = lobby([person(0, 'Ann'), free(1), free(2)]);
    await click('Remove this seat');
    expect(on.onSetNumPlayers).toHaveBeenCalledWith(2);
  });

  it('asks before a ban, and not at all on the same network', async () => {
    const on = lobby([person(0, 'Ann'), person(1, 'Ben', { ready: true, shares_ip_with_host: true })]);
    await click('Options for Ben');
    await userEvent.click(screen.getByRole('button', { name: /^Ban…/ }));
    expect(screen.getByRole('button', { name: 'Ban' })).toBeDisabled();
    expect(on.onBanPlayer).not.toHaveBeenCalled();
  });

  it('lets a guest get ready, and leaves the rest to the host', async () => {
    const on = lobby([person(0, 'Ann'), person(1, 'Ben')], 1);
    expect(screen.queryByRole('button', { name: 'Start game' })).not.toBeInTheDocument();
    expect(screen.queryByText('More options')).not.toBeInTheDocument();
    await click('I am ready');
    expect(on.onSetReady).toHaveBeenCalledWith(true);
  });
});
