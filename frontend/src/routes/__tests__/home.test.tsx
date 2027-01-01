import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import HomeRoute from '../home';
import { storeOnlineSession } from '@/lib/online-session';

const saved = vi.hoisted(() => ({ game: null as { round: number; others: string } | null }));
vi.mock('@/hooks/use-interactive-game', () => ({ savedGameSummary: () => saved.game }));

const open = () => render(<MemoryRouter><HomeRoute /></MemoryRouter>);

describe('home page', () => {
  beforeEach(() => {
    sessionStorage.clear();
    saved.game = null;
  });

  it('leads to playing, friends, the rules and the scorecard', () => {
    open();
    for (const [name, to] of [[/^Play now/, '/play/local'], [/^Play with friends/, '/play/online'], [/^How to play/, '/rules'], [/^Keep score/, '/scorecard']] as const) {
      expect(screen.getByRole('link', { name })).toHaveAttribute('href', to);
    }
    expect(screen.queryByRole('link', { name: /^Continue/ })).not.toBeInTheDocument();
  });

  it('offers the game that was left open first', () => {
    saved.game = { round: 3, others: 'Mia and Leo' };
    open();
    expect(screen.getAllByRole('link')[0]).toHaveAccessibleName(/Continue your game\s*Round 3 with Mia and Leo/);
    expect(screen.getByRole('link', { name: /^New game/ })).toBeInTheDocument();
  });

  it('leads back to the room this tab is in', () => {
    storeOnlineSession({ room_code: 'ABC234', session_token: 'seat', player_index: 1 });
    open();
    expect(screen.getByRole('link', { name: /^Back to room ABC234/ })).toHaveAttribute('href', '/play/online');
  });
});
