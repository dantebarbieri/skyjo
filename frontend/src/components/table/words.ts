import type { CardValue, VisibleSlot } from '@/types';
import { faceUp, isFirstTurn, showing, type Move, type TableView } from './view';

/** "a 5", "an 8", "a −1". */
export const a = (card: CardValue) => `${card === 8 || card === 11 ? 'an' : 'a'} ${card}`;
export const possessive = (name: string) => (name.endsWith('s') ? `${name}'` : `${name}'s`);

/** Who a sentence is about: "You", or a name. `you` is the seat of the one reading, if there is just one. */
const who = (view: TableView, player: number, you: number | null) => (player === you ? 'You' : view.names[player]);

export function tellMove(view: TableView, move: Move, you: number | null): string {
  const name = who(view, move.player, you);
  switch (move.kind) {
    case 'first-card':
      return `${name} turned over ${a(move.card)}.`;
    case 'draw':
      return `${name} drew ${move.card === null ? 'a card' : a(move.card)}.`;
    case 'take':
      return `${name} took the ${move.card}.`;
    case 'put-back':
      return `${name} put the ${move.card} back.`;
    case 'flip':
      return `${name} ${move.discarded == null ? 'discarded the card' : `discarded ${a(move.discarded)}`} and turned over ${a(move.card)}.`;
    default: {
      const got = move.kind === 'place' ? `took the ${move.card}` : `drew ${a(move.card)}`;
      const old = move.old === null ? (move.wasHidden ? 'a face-down card' : 'a card') : move.wasHidden ? `a face-down ${move.old}` : a(move.old);
      return `${name} ${got} and replaced ${old}.`;
    }
  }
}

/** What a move led to: a column that left, or someone who went out. */
export function tellNews(before: TableView, view: TableView, you: number | null): string[] {
  const news: string[] = [];
  const cleared = (player: number, card: CardValue | null) =>
    news.push(`${player === you ? 'Your' : possessive(view.names[player])} column${card === null ? '' : ` of ${card}s`} is cleared.`);
  for (const { playerIndex, column } of view.clearing ?? []) cleared(playerIndex, faceUp(view.boards[playerIndex][column * view.rows]));
  // Without a pause to show it, as in a replay.
  if (!before.clearing && before.round === view.round) {
    view.boards.forEach((board, player) => {
      for (let at = 0; at < board.length; at += view.rows) {
        if (board[at] !== 'Cleared' || before.boards[player][at] === 'Cleared') continue;
        cleared(player, before.boards[player].slice(at, at + view.rows).map(faceUp).find((card) => card !== null) ?? null);
      }
    });
  }
  if (before.out === null && view.out !== null && before.round === view.round) {
    news.push(`${who(view, view.out, you)} went out. Everyone else has one last turn.`);
  }
  return news;
}

/** Whose turn it is, and what can be done now. `mayAct`: the one at the device plays this turn. */
export function tellTurn(view: TableView, you: number | null, mayAct: boolean, flipping: boolean): { title: string; whose: string; turn: string; text: string } {
  const whose = view.active === you ? 'Your' : possessive(view.names[view.active]);
  const turn = view.lastTurns ? 'last turn' : 'turn';
  const title = { title: `${whose} ${turn}`, whose, turn };
  if (view.clearing) return { ...title, text: 'Three of a kind in a column: the column is cleared.' };
  if (!mayAct) {
    const name = view.names[view.active];
    return { ...title, text: view.bots[view.active] ? `${name} is thinking…` : `Waiting for ${name}…` };
  }
  switch (view.step) {
    case 'first-cards':
      return { ...title, text: view.left > 1 ? `Tap ${view.left} cards to turn them over.` : 'Tap 1 more card to turn it over.' };
    case 'draw':
      return { ...title, text: view.discard.top === null ? 'Draw from the deck.' : `Draw from the deck, or take the ${view.discard.top}.` };
    case 'place-drawn':
      return flipping
        ? { ...title, text: 'Tap a face-down card to turn it over.' }
        : { ...title, text: `Tap a card to replace, or discard the ${view.held}.` };
    case 'place-taken':
      return { ...title, text: `Tap a card to replace with the ${view.held}.` };
    default:
      return { ...title, text: '' };
  }
}

/** Why the first player of a round is first. */
export function tellStarter(view: TableView, you: number | null): string | null {
  if (view.starter === null || !isFirstTurn(view)) return null;
  const starts = view.starter === you ? 'You start' : `${view.names[view.starter]} starts`;
  return view.round === 1
    ? `${starts}: the first two cards add up to the most, ${showing(view.boards[view.starter])}.`
    : `${starts}, after going out last round.`;
}

/** What going out means, told when it is near. */
export function tellGoingOut(view: TableView, near: number, you: number | null): string | null {
  const mine = near === you;
  if (view.out === near) {
    return `${mine ? 'You' : view.names[near]} went out. Without the lowest score, ${mine ? 'your' : 'the'} points double.`;
  }
  const last = view.boards[near].filter((slot) => slot === 'Hidden').length === 1;
  if (!last || view.out !== null || view.active !== near) return null;
  if (view.step !== 'place-drawn' && view.step !== 'place-taken') return null;
  return `${mine ? 'Your' : 'The'} last card ends the round. Without the lowest score, ${mine ? 'your' : 'the'} points double.`;
}

const slotWord = (slot: VisibleSlot) => (slot === 'Hidden' ? 'face down' : slot === 'Cleared' ? 'cleared' : String(slot.Revealed));
/** A board read out row by row. */
export const tellBoard = (view: TableView, player: number) =>
  Array.from({ length: view.rows }, (_, row) =>
    `Row ${row + 1}: ${Array.from({ length: view.cols }, (_, col) => slotWord(view.boards[player][col * view.rows + row])).join(', ')}.`,
  ).join(' ');

/** What a round's end did to the one who went out. */
export function tellPenalty(names: string[], out: number | null, raw: number[], scores: number[], you: number | null): string | null {
  if (out === null) return null;
  const name = out === you ? 'You' : names[out];
  const others = raw.filter((_, i) => i !== out);
  const lowest = Math.min(...others);
  const holders = raw.flatMap((score, i) => (i !== out && score === lowest ? [i === you ? 'you' : names[i]] : []));
  if (scores[out] !== raw[out]) {
    return `${name} went out with ${raw[out]}, but ${new Intl.ListFormat('en').format(holders)} had ${lowest === raw[out] ? 'as few' : `only ${lowest}`}. Going out pays only with the lowest score of all, so the ${raw[out]} counts double: ${scores[out]}.`;
  }
  if (raw[out] < lowest) return `${name} went out with the lowest score, so nothing counts double.`;
  return `${name} went out without the lowest score, but only points above 0 count double.`;
}
