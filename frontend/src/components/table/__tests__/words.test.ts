import { describe, expect, it } from 'vitest';
import type { VisibleSlot } from '@/types';
import { readMove, type Move, type TableView } from '../view';
import { tellGoingOut, tellMove, tellNews, tellPenalty, tellStarter, tellTurn } from '../words';

const up = (card: number) => ({ Revealed: card }) as VisibleSlot;
/** A board of two columns with three cards each. */
const board = (...cards: (number | 'Hidden' | 'Cleared')[]) => cards.map((card) => (typeof card === 'number' ? up(card) : card));
const view = (more: Partial<TableView> = {}): TableView => ({
  names: ['Ann', 'Gus'],
  bots: [null, null],
  boards: [board(5, 'Hidden', 'Hidden', 'Hidden', 5, 'Hidden'), board(1, 2, 'Hidden', 'Hidden', 'Hidden', 'Hidden')],
  rows: 3,
  cols: 2,
  round: 1,
  active: 0,
  step: 'draw',
  left: 0,
  held: null,
  deck: 90,
  discard: { top: 4, size: 3 },
  totals: [0, 0],
  out: null,
  lastTurns: false,
  starter: null,
  clearing: null,
  ...more,
});
const told = (before: TableView, after: TableView, action?: Parameters<typeof readMove>[2]) => {
  const move = readMove(before, after, action);
  return move && tellMove(after, move, null);
};
const swap = (at: number, card: number | 'Cleared') => {
  const boards = view().boards.map((slots) => [...slots]);
  boards[0][at] = card === 'Cleared' ? card : up(card);
  return boards;
};

describe('a move read from the board', () => {
  it('draws, takes and puts back', () => {
    const drawn = view({ step: 'place-drawn', held: 8 });
    const taken = view({ step: 'place-taken', held: 4 });
    expect(told(view(), drawn)).toBe('Ann drew an 8.');
    expect(told(view(), view({ step: 'place-drawn' }))).toBe('Ann drew a card.');
    expect(told(view(), taken)).toBe('Ann took the 4.');
    expect(told(taken, view())).toBe('Ann put the 4 back.');
  });

  it('keeps, places and discards', () => {
    const drawn = view({ step: 'place-drawn', held: 3 });
    expect(told(drawn, view({ active: 1, boards: swap(0, 3), discard: { top: 5, size: 4 } }))).toBe('Ann drew a 3 and replaced a 5.');
    expect(told(drawn, view({ active: 1, boards: swap(1, 9), discard: { top: 3, size: 4 } }))).toBe('Ann discarded a 3 and turned over a 9.');
    const taken = view({ step: 'place-taken', held: 4 });
    expect(told(taken, view({ active: 1, boards: swap(1, 4), discard: { top: 11, size: 3 } }))).toBe('Ann took the 4 and replaced a face-down 11.');
  });

  it('tells a hidden draw that was discarded by the action', () => {
    const hidden = view({ step: 'place-drawn' });
    const after = view({ active: 1, boards: swap(1, 9), discard: { top: 3, size: 4 } });
    expect(told(hidden, after, { type: 'DiscardAndFlip', position: 1 })).toBe('Ann discarded a 3 and turned over a 9.');
    expect(told(hidden, after, { type: 'KeepDeckDraw', position: 1 })).toBe('Ann drew a 9 and replaced a face-down 3.');
  });

  it('says nothing for a new round or a step back', () => {
    expect(told(view(), view({ round: 2, boards: swap(1, 2) }))).toBeNull();
    const two = swap(1, 2);
    two[1][4] = up(3);
    expect(told(view({ step: 'place-drawn', held: 2 }), view({ boards: two }))).toBeNull();
  });
});

describe('what a player is told', () => {
  it('names a cleared column and someone who went out', () => {
    const before = view({ boards: [board(5, 5, 'Hidden', 1, 2, 3), view().boards[1]] });
    const after = view({ out: 0, boards: [board('Cleared', 'Cleared', 'Cleared', 1, 2, 3), view().boards[1]] });
    expect(tellNews(before, after, 0)).toEqual(['Your column of 5s is cleared.', 'You went out. Everyone else has one last turn.']);
    expect(tellNews(after, after, 0)).toEqual([]);
  });

  it('says whose turn it is and what to do', () => {
    expect(tellTurn(view(), 0, true, false)).toMatchObject({ title: 'Your turn', text: 'Draw from the deck, or take the 4.' });
    expect(tellTurn(view({ active: 1, lastTurns: true }), 0, false, false)).toMatchObject({ title: "Gus' last turn", text: 'Waiting for Gus…' });
    expect(tellTurn(view({ step: 'place-drawn', held: 7 }), 0, true, true).text).toBe('Tap a face-down card to turn it over.');
  });

  it('says who starts and why, until the first move', () => {
    const first = view({ starter: 1, active: 1, discard: { top: 4, size: 1 }, boards: [board(5, 5, 'Hidden', 'Hidden', 'Hidden', 'Hidden'), board(9, 2, 'Hidden', 'Hidden', 'Hidden', 'Hidden')] });
    expect(tellStarter(first, 0)).toBe('Gus starts: the first two cards add up to the most, 11.');
    expect(tellStarter({ ...first, round: 2 }, 1)).toBe('You start, after going out last round.');
    expect(tellStarter({ ...first, discard: { top: 4, size: 2 } }, 1)).toBeNull();
  });

  it('warns before the last card', () => {
    const boards = [board(5, 5, 1, 2, 3, 'Hidden'), view().boards[1]];
    expect(tellGoingOut(view({ boards, step: 'place-drawn', held: 7 }), 0, 0)).toMatch(/^Your last card ends the round/);
    expect(tellGoingOut(view({ boards }), 0, 0)).toBeNull();
  });

  it.each([
    [[17, 2], [34, 2], /^Ann went out with 17, but Gus had only 2\..* counts double: 34\.$/],
    [[5, 5], [10, 5], /^Ann went out with 5, but Gus had as few\./],
    [[3, 5], [3, 5], /with the lowest score, so nothing counts double/],
    [[-1, -2], [-1, -2], /only points above 0 count double/],
  ])('explains scores of %j', (raw, scores, text) => {
    expect(tellPenalty(['Ann', 'Gus'], 0, raw, scores, null)).toMatch(text);
  });

  it('uses "You" for the one person at a device', () => {
    const move: Move = { kind: 'take', player: 0, card: 4 };
    expect(tellMove(view(), move, 0)).toBe('You took the 4.');
  });
});
