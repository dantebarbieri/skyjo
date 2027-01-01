import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { GameReview } from '../game-review';
import { observedTurns, replayReviews } from '@/lib/review';
import type { ReplayBundle } from '@/lib/replay-bundle';

const api = vi.fn().mockResolvedValue({});
const client = { api };
vi.mock('@/lib/shared-accounts', () => ({ useSharedAccount: () => ({ account: { kind: 'full' }, client }) }));
afterEach(() => api.mockClear());

const id = '12345678-1234-1234-1234-123456789abc';
const choices = Array.from({ length: 25 }, (_, i) => ({ round: 1, turn: i + 1, played: 'Draw blind', alternative: 'Take the 0', advantage: -2, agrees: false }));
const props = {
  initial: 0, names: ['A', 'B'], reports: [
    { choices: choices.map((c, i) => i < 3 ? { ...c, grandmaster: { play: i ? 'Draw blind' : 'Take the 0', matched: i > 0 } } : c), draws: 4, luck: 2, estimate: [1400, 1200, 1600] as [number, number, number] },
    { choices, draws: 0, luck: 0, estimate: null },
  ],
};

it('sends only the signed-in seat summary, independently of the selector', () => {
  render(<GameReview {...props} ownSeat={0} historyId={id} />);
  expect(screen.getByText(/About 1400/)).toBeVisible();
  expect(screen.getByText(/Grandmaster agreement: 67%/).parentElement).toHaveTextContent('2 of 3 eligible decisions matched');
  expect(screen.getByText(/Grandmaster would play: Take the 0 · Different/)).toBeVisible();
  fireEvent.click(screen.getByText(/See all/));
  expect(screen.getAllByText(/Grandmaster would play: Draw blind · Match/)).toHaveLength(2);
  fireEvent.change(screen.getByLabelText('Review player'), { target: { value: '1' } });
  expect(screen.getByText(/Too little/)).toBeVisible();
  expect(screen.queryByText(/Grandmaster/)).toBeNull();
  expect(api).toHaveBeenCalledTimes(1);
  expect(api).toHaveBeenCalledWith(`/v1/me/reviews/skyjo/${id}`, { method: 'PUT', body: JSON.stringify({ seat: 0, version: 'skyjo-1', decisions: 25, rating: 1400, lower: 1200, upper: 1600 }) });
});

it('skips shared, unidentified, unsaved and uncalibrated games', () => {
  const { rerender } = render(<GameReview {...props} />);
  rerender(<GameReview {...props} historyId={id} />);
  rerender(<GameReview {...props} ownSeat={0} />);
  rerender(<GameReview {...props} ownSeat={1} historyId={id} />);
  expect(api).not.toHaveBeenCalled();
});

it('strips deck order, hidden values and undone picks from replay input', () => {
  const before = { current_player: 0, round_number: 0, phase: 'WaitingForDraw', deck: [11, 4], boards: [[{ Hidden: 10 }], [{ Hidden: 8 }, { Revealed: 1 }]] };
  const bundle = { steps: [
    { view_after: before }, { action: { type: 'DrawFromDiscard' } },
    { action: { type: 'UndoDrawFromDiscard' }, view_after: before },
    { action: { type: 'DrawFromDeck' }, view_after: { phase: 'WaitingForDeckDrawAction { drawn_card: 4 }' } },
    { action: { type: 'KeepDeckDraw', position: 0 } },
  ] } as unknown as ReplayBundle;
  const turns = observedTurns(bundle);
  expect(turns).toHaveLength(1);
  expect(turns[0]).toMatchObject({ drawn_card: 4, turn: 1, view: { my_board: ['Hidden'], opponent_boards: [['Hidden', { Revealed: 1 }]], deck_remaining: 2 } });
  expect(turns[0].view).not.toHaveProperty('deck');
  before.boards[0][0].Hidden = -2;
  before.boards[1][0].Hidden = 12;
  before.deck.reverse();
  expect(observedTurns(bundle)).toEqual(turns);
});

it('skips other rules and unfinished replays before reading any moves', () => {
  for (const [rules_name, outcome] of [['Unknown', {}], ['Standard', null]]) {
    expect(replayReviews({ header: { config: { rules_name }, outcome } } as unknown as ReplayBundle)).toBeUndefined();
  }
});
