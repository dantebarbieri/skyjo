import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import ConfigPanel from '../config-panel';

const onStart = vi.fn();
const panel = (running = false) => render(
  <ConfigPanel strategies={['Random', 'Greedy', 'Statistician']} rules={['Standard']} onStart={onStart} running={running} />,
);
const run = () => userEvent.click(screen.getByRole('button', { name: 'Let them play' }));

describe('ConfigPanel', () => {
  beforeEach(() => onStart.mockReset());

  it('can start as it opens', async () => {
    panel();
    await run();
    expect(onStart).toHaveBeenCalledWith({
      num_games: 100, seed: 42, strategies: ['Greedy', 'Statistician'], rules: 'Standard',
      maxTurnsPerRound: 10000,
    });
  });

  it('adds and removes bots, but keeps two', async () => {
    panel();
    expect(screen.queryByRole('button', { name: /^Remove/ })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Add a bot' }));
    await userEvent.click(screen.getByRole('button', { name: 'Remove bot 1' }));
    await run();
    expect(onStart.mock.calls[0][0].strategies).toEqual(['Statistician', 'Greedy']);
  });

  it('waits for the games that are running', () => {
    panel(true);
    expect(screen.getByRole('button', { name: 'Let them play' })).toBeDisabled();
  });

  it('blocks a four-seat simulation until Grandmaster has a supported table again', async () => {
    render(<ConfigPanel strategies={['Greedy', 'Grandmaster']} rules={['Standard']} onStart={onStart} running={false} />);
    const add = screen.getByRole('button', { name: 'Add a bot' });
    await userEvent.click(add);
    await userEvent.click(add);
    await run();
    expect(onStart).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole('button', { name: 'Remove bot 4' }));
    await run();
    expect(onStart.mock.calls[0][0].strategies).toEqual(['Greedy', 'Grandmaster', 'Greedy']);
  });
});
