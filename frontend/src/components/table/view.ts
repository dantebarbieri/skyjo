import type { SeatBot } from '@/lib/bot-names';
import { splitStandIn } from '@/lib/bot-names';
import type { ReplayView } from '@/lib/replay-bundle';
import type { CardValue, InteractiveGameState, PlayerAction, VisibleSlot } from '@/types';
import type { PendingColumnClear } from '@/hooks/use-interactive-game';

/** What the active player has to do. */
export type Step = 'first-cards' | 'draw' | 'place-drawn' | 'place-taken';

/** Everything the board shows, whether the game is local, online or a replay. */
export interface TableView {
  names: string[];
  bots: (SeatBot | null)[];
  boards: VisibleSlot[][];
  rows: number;
  cols: number;
  /** Counted from 1. */
  round: number;
  active: number;
  step: Step | null;
  /** First cards still to turn over. */
  left: number;
  /** The card in the active player's hand. Null for a hidden draw of someone else, too. */
  held: CardValue | null;
  deck: number;
  discard: { top: CardValue | null; size: number };
  totals: number[];
  out: number | null;
  lastTurns: boolean;
  starter: number | null;
  /** Columns about to leave the board. */
  clearing: PendingColumnClear[] | null;
}

const STEPS: Record<string, Step> = {
  ChooseInitialFlips: 'first-cards',
  ChooseDraw: 'draw',
  ChooseDeckDrawAction: 'place-drawn',
  ChooseDiscardDrawPlacement: 'place-taken',
};

export function viewOfGame(
  state: InteractiveGameState,
  more: Pick<TableView, 'bots' | 'starter' | 'clearing'>,
): TableView {
  const need = state.action_needed;
  return {
    ...more,
    names: state.player_names.map((name, i) => splitStandIn(name).name || `Player ${i + 1}`),
    boards: state.boards,
    rows: state.num_rows,
    cols: state.num_cols,
    round: state.round_number + 1,
    active: 'player' in need ? need.player : state.current_player,
    step: STEPS[need.type] ?? null,
    left: need.type === 'ChooseInitialFlips' ? need.count : 0,
    held: 'drawn_card' in need ? need.drawn_card : null,
    deck: state.deck_remaining,
    discard: { top: state.discard_tops[0] ?? null, size: state.discard_sizes[0] ?? 0 },
    totals: state.cumulative_scores,
    out: state.going_out_player,
    lastTurns: state.is_final_turn,
  };
}

/** The phase of a replay, as in "WaitingForDeckDrawAction { drawn_card: 5 }". */
const PHASES: [RegExp, Step][] = [
  [/^SetupFlips/, 'first-cards'],
  [/^WaitingForDraw/, 'draw'],
  [/^WaitingForDeckDrawAction/, 'place-drawn'],
  [/^WaitingForDiscardPlacement/, 'place-taken'],
];

export function viewOfReplay(view: ReplayView, bots: (SeatBot | null)[]): TableView {
  const pile = view.discard_piles[0] ?? [];
  const number = (name: string) => {
    const found = new RegExp(`${name}: (-?\\d+)`).exec(view.phase);
    return found ? Number(found[1]) : null;
  };
  return {
    bots,
    names: view.player_names.map((name, i) => splitStandIn(name).name || `Player ${i + 1}`),
    boards: view.boards.map((board) => board.map((slot) => (typeof slot === 'object' && 'Hidden' in slot ? 'Hidden' : slot))),
    rows: view.num_rows,
    cols: view.num_cols,
    round: view.round_number + 1,
    active: number('next_player') ?? view.current_player,
    step: PHASES.find(([phase]) => phase.test(view.phase))?.[1] ?? null,
    left: number('flips_remaining') ?? 0,
    held: number('drawn_card') as CardValue | null,
    deck: view.deck.length,
    discard: { top: (pile.at(-1) ?? null) as CardValue | null, size: pile.length },
    totals: view.cumulative_scores,
    out: view.going_out_player ?? null,
    lastTurns: view.going_out_player != null,
    starter: /^SetupFlips/.test(view.phase) ? null : view.starter ?? null,
    clearing: null,
  };
}

export const faceUp = (slot: VisibleSlot): CardValue | null => (typeof slot === 'object' ? slot.Revealed : null);
/** The sum of a player's face-up cards. */
export const showing = (board: VisibleSlot[]) => board.reduce<number>((sum, slot) => sum + (faceUp(slot) ?? 0), 0);

/** Nobody has had a turn in this round yet. */
export const isFirstTurn = (view: TableView) =>
  view.step === 'draw' && view.discard.size === 1 && view.boards.every((board) => board.filter((slot) => faceUp(slot) !== null).length === 2);

/** One step of the game, read from what changed on the board. */
export type Move =
  | { kind: 'first-card' | 'flip'; player: number; at: number; card: CardValue; discarded?: CardValue | null }
  | { kind: 'draw' | 'take' | 'put-back'; player: number; card: CardValue | null }
  | { kind: 'keep' | 'place'; player: number; at: number; card: CardValue; old: CardValue | null; wasHidden: boolean };

/**
 * `action` is what the player did, where it is known. Without it a hidden draw that someone else
 * kept looks the same as one they discarded.
 */
export function readMove(a: TableView, b: TableView, action?: PlayerAction | null): Move | null {
  const player = a.active;
  if (a.round !== b.round || a.step === null || !a.boards[player] || !b.boards[player]) return null;
  const at = a.boards[player].findIndex((slot, i) => faceUp(slot) !== faceUp(b.boards[player][i]) && slot !== 'Cleared');
  if (at < 0) {
    if (a.step === 'draw' && b.step === 'place-drawn') return { kind: 'draw', player, card: b.held };
    if (a.step === 'draw' && b.step === 'place-taken') return { kind: 'take', player, card: b.held };
    if (a.step === 'place-taken' && b.step === 'draw' && b.active === player) return { kind: 'put-back', player, card: a.held };
    return null;
  }
  const before = a.boards[player][at];
  // A step back, or several at once, as in a replay.
  const others = a.boards.some((board, i) => i !== player && board.some((slot, j) => JSON.stringify(slot) !== JSON.stringify(b.boards[i][j])));
  if (others || b.boards[player][at] === 'Hidden') return null;
  // A column that left at once: all of it had the same card.
  const column = Math.floor(at / a.rows) * a.rows;
  const gone = b.boards[player][at] === 'Cleared';
  const mates = a.boards[player].slice(column, column + a.rows).map(faceUp);
  const card = faceUp(b.boards[player][at]) ?? a.held ?? mates.find((value, i) => value !== null && column + i !== at) ?? null;
  if (card === null) return null;
  if (a.step === 'first-cards') return { kind: 'first-card', player, at, card };
  if (a.step !== 'place-drawn' && a.step !== 'place-taken') return null;
  // With a column gone, its cards lie on top of the one that was swapped out.
  const top = gone || b.clearing ? null : b.discard.top;
  const old = faceUp(before) ?? top;
  if (a.step === 'place-taken') return { kind: 'place', player, at, card, old, wasHidden: before === 'Hidden' };
  const flipped = action
    ? action.type === 'DiscardAndFlip'
    : before === 'Hidden' && a.held !== null && a.held !== card;
  if (flipped) return { kind: 'flip', player, at, card, discarded: a.held ?? top };
  return { kind: 'keep', player, at, card, old, wasHidden: before === 'Hidden' };
}
