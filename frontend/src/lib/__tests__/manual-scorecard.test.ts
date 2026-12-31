import { describe, it, expect, beforeEach } from 'vitest';
import {
  addRound, createGame, deleteRound, isGameOver, loadGames, parseScore, rematch,
  removeGame, saveGame, STORAGE_KEY, setScore, setWentOut, standings, totals, type ManualGame,
} from '../manual-scorecard';

function fill(game: ManualGame, round: number, values: number[], wentOut?: number): ManualGame {
  let g = game;
  game.players.forEach((p, i) => { g = setScore(g, round, p.seatId, values[i]); });
  if (wentOut !== undefined) g = setWentOut(g, round, game.players[wentOut].seatId);
  return g;
}

describe('createGame', () => {
  it('builds a versioned manual record with one empty round', () => {
    const g = createGame(['Ana', ' ', 'Dante']);
    expect(g).toMatchObject({ version: 1, kind: 'manual', game: 'skyjo', finishedAt: null, result: null });
    expect(g.players.map((p) => p.name)).toEqual(['Ana', 'Player 2', 'Dante']);
    expect(g.rounds).toHaveLength(1);
  });
});

describe('going-out penalty', () => {
  const base = createGame(['A', 'B', 'C']);

  it('doubles a positive score that is not the lowest', () => {
    const g = fill(base, 0, [10, 5, 20], 0);
    expect(g.rounds[0].scores.s1).toBe(20);
    expect(g.rounds[0].raw.s1).toBe(10);
    expect(g.rounds[0].doubled).toBe(true);
  });

  it('doubles on a tie for lowest', () => {
    const g = fill(base, 0, [5, 5, 20], 0);
    expect(g.rounds[0].scores.s1).toBe(10);
  });

  it('keeps a solo lowest score', () => {
    const g = fill(base, 0, [4, 5, 20], 0);
    expect(g.rounds[0].scores.s1).toBe(4);
    expect(g.rounds[0].doubled).toBe(false);
  });

  it('never doubles zero or negative scores', () => {
    expect(fill(base, 0, [0, -3, 20], 0).rounds[0].scores.s1).toBe(0);
    expect(fill(base, 0, [-1, -3, 20], 0).rounds[0].scores.s1).toBe(-1);
  });

  it('waits for the round to be complete', () => {
    let g = setScore(base, 0, 's1', 10);
    g = setWentOut(g, 0, 's1');
    expect(g.rounds[0].scores.s1).toBe(10);
    g = setScore(setScore(g, 0, 's2', 3), 0, 's3', 4);
    expect(g.rounds[0].scores.s1).toBe(20);
  });
});

describe('game end', () => {
  it('ends after the round in which someone reaches 100', () => {
    let g = fill(createGame(['A', 'B']), 0, [60, 10]);
    expect(isGameOver(g)).toBe(false);
    g = addRound(g);
    g = setScore(g, 1, 's1', 40);
    expect(g.finishedAt).toBeNull();
    g = setScore(g, 1, 's2', 5);
    expect(g.finishedAt).not.toBeNull();
    expect(g.result?.winners).toEqual(['s2']);
    expect(totals(g)).toEqual({ s1: 100, s2: 15 });
  });

  it('shares wins and ranks on ties', () => {
    const g = fill(createGame(['A', 'B', 'C']), 0, [10, 10, 100]);
    expect(g.result?.winners).toEqual(['s1', 's2']);
    expect(standings(g).map((s) => s.rank)).toEqual([1, 1, 3]);
  });

  it('reopens when a correction drops everyone below 100', () => {
    let g = fill(createGame(['A', 'B']), 0, [100, 1]);
    expect(g.result).not.toBeNull();
    g = setScore(g, 0, 's1', 99);
    expect(g.result).toBeNull();
    expect(g.finishedAt).toBeNull();
  });

  it('can continue past the end and delete rounds', () => {
    let g = fill(createGame(['A', 'B']), 0, [100, 1]);
    g = addRound(g);
    expect(isGameOver(g)).toBe(false);
    g = deleteRound(g, 1);
    expect(isGameOver(g)).toBe(true);
  });
});

describe('parseScore', () => {
  it.each([
    ['12', 12], ['-2', -2], ['\u22125', -5], [' 0 ', 0], ['', null], ['-', null], ['1.5', undefined], ['x', undefined],
  ])('%j -> %j', (input, out) => expect(parseScore(input)).toBe(out));
});

describe('storage', () => {
  beforeEach(() => localStorage.removeItem(STORAGE_KEY));

  it('saves, lists and removes games', () => {
    const a = createGame(['A', 'B']);
    const b = rematch(a);
    saveGame(a);
    saveGame(b);
    expect(loadGames().map((g) => g.id)).toEqual([b.id, a.id]);
    expect(b.players).toEqual(a.players);
    removeGame(a.id);
    expect(loadGames().map((g) => g.id)).toEqual([b.id]);
  });

  it('ignores corrupt data', () => {
    localStorage.setItem(STORAGE_KEY, '{oops');
    expect(loadGames()).toEqual([]);
  });
});
