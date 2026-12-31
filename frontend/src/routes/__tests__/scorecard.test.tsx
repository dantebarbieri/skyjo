import { describe, it, expect, beforeEach } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import { MemoryRouter, Routes, Route } from 'react-router-dom';
import ScorecardRoute from '@/routes/scorecard';
import { loadGames, STORAGE_KEY } from '@/lib/manual-scorecard';

function renderRoute() {
  return render(
    <MemoryRouter initialEntries={['/scorecard?new']}>
      <Routes><Route path="/scorecard" element={<ScorecardRoute />} /></Routes>
    </MemoryRouter>,
  );
}

describe('ScorecardRoute', () => {
  beforeEach(() => localStorage.removeItem(STORAGE_KEY));

  it('starts a game, enters scores with Enter and saves it', () => {
    renderRoute();
    fireEvent.change(screen.getByLabelText('Player 1 name'), { target: { value: 'Ana' } });
    fireEvent.change(screen.getByLabelText('Player 2 name'), { target: { value: 'Dante' } });
    fireEvent.click(screen.getByText('Start'));

    const a = screen.getByLabelText('Round 1, Ana');
    a.focus();
    fireEvent.change(a, { target: { value: '-3' } });
    fireEvent.keyDown(a, { key: 'Enter' });
    const d = screen.getByLabelText('Round 1, Dante');
    expect(document.activeElement).toBe(d);
    fireEvent.change(d, { target: { value: '104' } });
    fireEvent.keyDown(d, { key: 'Enter' });

    expect(screen.getByText(/Ana wins!/)).toBeTruthy();
    const [saved] = loadGames();
    expect(saved.rounds[0].raw).toEqual({ s1: -3, s2: 104 });
    expect(saved.result?.winners).toEqual(['s1']);

    fireEvent.click(screen.getByText('Undo'));
    expect(screen.queryByText(/Ana wins!/)).toBeNull();
  });
});
