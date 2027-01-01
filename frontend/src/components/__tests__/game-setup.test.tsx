import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import { GameSetup } from '../game-setup';
import type { PlayConfig } from '@/types';

const onStart = vi.fn();
const setup = (lastConfig: PlayConfig | null = null) => render(
  <MemoryRouter>
    <GameSetup
      rules={['Standard']}
      strategies={['Random', 'Greedy', 'Grandmaster']}
      onStart={onStart}
      hasSavedGame={false}
      onResume={vi.fn()}
      onImport={vi.fn()}
      lastConfig={lastConfig}
    />
  </MemoryRouter>,
);
const click = (name: string) => userEvent.click(screen.getByRole('button', { name }));
const started = () => onStart.mock.calls[0][0] as PlayConfig;

describe('GameSetup', () => {
  beforeEach(() => onStart.mockReset());

  it('starts against one bot as it opens', async () => {
    setup();
    await click('Start game');
    expect(started()).toMatchObject({ num_players: 2, player_names: ['Player 1', 'Mia'], player_types: ['Human', 'Bot:Greedy'], rules: 'Standard' });
  });

  it('adds and removes people and bots', async () => {
    setup();
    await userEvent.type(screen.getByLabelText('Your name'), 'Ann');
    await click('Add a person');
    await click('Add a bot');
    await click('Remove Mia');
    await userEvent.type(screen.getByLabelText('Name of player 2'), 'Ben{Enter}');
    expect(started()).toMatchObject({ num_players: 3, player_names: ['Ann', 'Ben', 'Mia'], player_types: ['Human', 'Human', 'Bot:Greedy'] });
  });

  it('offers the same players as last time', async () => {
    const last: PlayConfig = { num_players: 3, player_names: ['Ann', 'Mia', 'Leo'], player_types: ['Human', 'Bot:Random', 'Bot:Genetic:gen-4'], rules: 'Standard', seed: 1 };
    setup(last);
    await click('Start game');
    expect(started()).toMatchObject({ ...last, seed: expect.any(Number) });
  });

  it('stops at eight', async () => {
    setup();
    for (let i = 0; i < 6; i++) await click('Add a bot');
    expect(screen.getByRole('button', { name: 'Add a person' })).toBeDisabled();
  });

  it('keeps Grandmaster selected while resizing but only deals at trained sizes', async () => {
    setup({ num_players: 2, player_names: ['Ann', 'Mia'], player_types: ['Human', 'Bot:Grandmaster'], rules: 'Standard', seed: 1 });
    const start = screen.getByRole('button', { name: 'Start game' });
    expect(start).toBeEnabled();
    await click('Add a bot');
    expect(start).toBeEnabled();
    for (let n = 4; n <= 7; n++) {
      await click('Add a bot');
      expect(start).toBeDisabled();
    }
    await click('Add a bot');
    await click('Start game');
    expect(started().num_players).toBe(8);
    expect(started().player_types[1]).toBe('Bot:Grandmaster');
  });
});
