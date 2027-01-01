// Scorecard for Skyjo games played in person with physical cards.
// Manual games have no action log, so they can never be replayed.

import type { RoundRecord } from '@/hooks/use-interactive-game';

export const MANUAL_GAME_VERSION = 1;
export const END_THRESHOLD = 100;
export const STORAGE_KEY = 'skyjo-manual-games-v1';

export interface ManualPlayer {
  seatId: string;
  name: string;
}

// A type, not an interface, so a sheet is a plain record for the accounts client.
export type ManualRound = {
  grids?: Record<string, number[]>;
  /** Applied score per seat (after the going-out penalty); null while not entered. */
  scores: Record<string, number | null>;
  /** Score as counted from the cards. */
  raw: Record<string, number | null>;
  /** Seat that revealed all cards first, if recorded. */
  wentOut: string | null;
  /** True when the going-out player's score was doubled. */
  doubled: boolean;
};

export interface ManualStanding {
  seatId: string;
  total: number;
  rank: number;
}

export interface ManualResult {
  standings: ManualStanding[];
  winners: string[];
}

/**
 * Where this sheet stands in the visitor's account. Optional, so sheets kept
 * before accounts could save them still load as version 1.
 */
export interface ManualAccountSync {
  /** History id Accounts gave the saved game. */
  historyId: string | null;
  /** The recorder's own seat, or null if they only kept score. */
  recorderSeat: string | null;
  /** The sheet changed since it was last saved, so it is saved again. */
  dirty: boolean;
  savedAt: string | null;
}

export interface ManualGame {
  version: 1;
  kind: 'manual';
  game: 'skyjo';
  id: string;
  startedAt: string;
  finishedAt: string | null;
  players: ManualPlayer[];
  rounds: ManualRound[];
  result: ManualResult | null;
  account?: ManualAccountSync;
}

export function newId(): string {
  if (typeof crypto !== 'undefined' && 'randomUUID' in crypto) return crypto.randomUUID();
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => {
    const r = (Math.random() * 16) | 0;
    return (c === 'x' ? r : (r & 0x3) | 0x8).toString(16);
  });
}

export function emptyRound(players: ManualPlayer[]): ManualRound {
  const raw: Record<string, number | null> = {};
  for (const p of players) raw[p.seatId] = null;
  return { raw, scores: { ...raw }, wentOut: null, doubled: false };
}

export function createGame(names: string[], now = new Date()): ManualGame {
  const players = names.map((name, i) => ({ seatId: `s${i + 1}`, name: name.trim() || `Player ${i + 1}` }));
  return {
    version: MANUAL_GAME_VERSION,
    kind: 'manual',
    game: 'skyjo',
    id: newId(),
    startedAt: now.toISOString(),
    finishedAt: null,
    players,
    rounds: [emptyRound(players)],
    result: null,
  };
}

export function isRoundComplete(round: ManualRound, players: ManualPlayer[]): boolean {
  return players.every((p) => typeof round.raw[p.seatId] === 'number');
}

/**
 * Applies the going-out penalty: a positive score from the player who went out
 * is doubled unless it is strictly the lowest raw score of the round.
 */
export function applyRound(round: ManualRound, players: ManualPlayer[]): ManualRound {
  const scores: Record<string, number | null> = {};
  for (const p of players) scores[p.seatId] = round.raw[p.seatId] ?? null;
  let doubled = false;
  const out = round.wentOut;
  if (out && isRoundComplete(round, players)) {
    const mine = round.raw[out] as number;
    const soloLowest = players.every((p) => p.seatId === out || (round.raw[p.seatId] as number) > mine);
    if (mine > 0 && !soloLowest) {
      scores[out] = mine * 2;
      doubled = true;
    }
  }
  return { ...round, scores, doubled };
}

/** Running totals after each round (incomplete rounds count entered cells only). */
export function runningTotals(game: ManualGame): Record<string, number>[] {
  const acc: Record<string, number> = {};
  for (const p of game.players) acc[p.seatId] = 0;
  return game.rounds.map((r) => {
    for (const p of game.players) acc[p.seatId] += r.scores[p.seatId] ?? 0;
    return { ...acc };
  });
}

export function totals(game: ManualGame): Record<string, number> {
  const all = runningTotals(game);
  if (all.length) return all[all.length - 1];
  return Object.fromEntries(game.players.map((p) => [p.seatId, 0]));
}

/** Standings with shared ranks for ties (1, 1, 3). */
export function standings(game: ManualGame): ManualStanding[] {
  const t = totals(game);
  const sorted = game.players
    .map((p) => ({ seatId: p.seatId, total: t[p.seatId] }))
    .sort((a, b) => a.total - b.total);
  return sorted.map((s) => ({ ...s, rank: sorted.findIndex((o) => o.total === s.total) + 1 }));
}

/** The game ends when every round is complete and some total has reached the threshold. */
export function isGameOver(game: ManualGame): boolean {
  if (!game.rounds.length) return false;
  if (!game.rounds.every((r) => isRoundComplete(r, game.players))) return false;
  const t = totals(game);
  return game.players.some((p) => t[p.seatId] >= END_THRESHOLD);
}

/** Recomputes derived fields: applied scores, end state and result. */
export function normalize(game: ManualGame, now = new Date()): ManualGame {
  const rounds = game.rounds.map((r) => applyRound(r, game.players));
  const next: ManualGame = { ...game, rounds };
  if (isGameOver(next)) {
    const st = standings(next);
    const best = st[0].total;
    return {
      ...next,
      finishedAt: game.finishedAt ?? now.toISOString(),
      result: { standings: st, winners: st.filter((s) => s.total === best).map((s) => s.seatId) },
    };
  }
  return { ...next, finishedAt: null, result: null };
}

/** Parses a cell; accepts "-", "−" and blank. Returns undefined for invalid input. */
export function parseScore(text: string): number | null | undefined {
  const s = text.trim().replace(/\u2212/g, '-');
  if (s === '' || s === '-') return null;
  if (!/^-?\d+$/.test(s)) return undefined;
  return Number(s);
}

export function setScore(game: ManualGame, roundIdx: number, seatId: string, value: number | null, grid?: number[]): ManualGame {
  const rounds = game.rounds.map((r, i) => {
    if (i !== roundIdx) return r;
    const grids = { ...r.grids };
    if (grid) grids[seatId] = grid;
    else delete grids[seatId];
    return { ...r, grids: Object.keys(grids).length ? grids : undefined, raw: { ...r.raw, [seatId]: value } };
  });
  return normalize({ ...game, rounds });
}

export function setWentOut(game: ManualGame, roundIdx: number, seatId: string | null): ManualGame {
  const rounds = game.rounds.map((r, i) => (i === roundIdx ? { ...r, wentOut: seatId } : r));
  return normalize({ ...game, rounds });
}

export function addRound(game: ManualGame): ManualGame {
  return normalize({ ...game, rounds: [...game.rounds, emptyRound(game.players)] });
}

export function deleteRound(game: ManualGame, roundIdx: number): ManualGame {
  return normalize({ ...game, rounds: game.rounds.filter((_, i) => i !== roundIdx) });
}

export function rematch(game: ManualGame): ManualGame {
  return createGame(game.players.map((p) => p.name));
}

export function isManualGame(v: unknown): v is ManualGame {
  if (!v || typeof v !== 'object') return false;
  const g = v as Partial<ManualGame>;
  return g.version === 1 && g.kind === 'manual' && g.game === 'skyjo' && typeof g.id === 'string'
    && Array.isArray(g.players) && Array.isArray(g.rounds);
}

export function loadGames(storage: Storage = localStorage): ManualGame[] {
  try {
    const parsed: unknown = JSON.parse(storage.getItem(STORAGE_KEY) ?? '[]');
    return Array.isArray(parsed) ? parsed.filter(isManualGame) : [];
  } catch {
    return [];
  }
}

export function saveGame(game: ManualGame, storage: Storage = localStorage): void {
  const games = loadGames(storage).filter((g) => g.id !== game.id);
  storage.setItem(STORAGE_KEY, JSON.stringify([game, ...games]));
}

export function removeGame(id: string, storage: Storage = localStorage): void {
  storage.setItem(STORAGE_KEY, JSON.stringify(loadGames(storage).filter((g) => g.id !== id)));
}

/** The rounds of a saved sheet as the score sheet of any game shows them. What was not recorded stays out. */
export function roundRecords(players: ManualPlayer[], rounds: Record<string, unknown>[]): RoundRecord[] {
  const totals = players.map(() => 0);
  return rounds.map((round, roundNumber) => {
    const { scores, raw, wentOut } = round as Partial<ManualRound>;
    const roundScores = players.map(({ seatId }) => scores?.[seatId] ?? 0);
    const out = players.findIndex(({ seatId }) => seatId === wentOut);
    roundScores.forEach((score, i) => { totals[i] += score; });
    return {
      roundNumber,
      roundScores,
      rawRoundScores: players.map(({ seatId }, i) => raw?.[seatId] ?? roundScores[i]),
      cumulativeScores: [...totals],
      goingOutPlayer: out < 0 ? null : out,
    };
  });
}

/** The sheet as Accounts receives it: everything but this device's sync state. */
export function accountSheet(game: ManualGame): Omit<ManualGame, 'account'> {
  const { account: _account, ...sheet } = game;
  return sheet;
}

export function sheetKey(game: ManualGame): string {
  return JSON.stringify(accountSheet(game));
}

/** After an edit, a sheet saved to an account is saved again. */
export function markEdited(game: ManualGame, account = game.account): ManualGame {
  return account ? { ...game, account: { ...account, dirty: true } } : game;
}
