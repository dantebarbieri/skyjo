import { loadedWasm } from '@/hooks/use-wasm';
import { ReviewsSchema } from '@/schemas';
import type { ReplayBundle } from './replay-bundle';
import type { ReplayStep } from './replay-engine';
import type { GameHistory, Slot } from '@/types';

function visibleBoards(raw: Slot[][], p: number) {
  const boards = raw.map(board => board.map(slot =>
    typeof slot === 'object' && 'Hidden' in slot ? 'Hidden' : slot));
  return {
    my_index: p, my_board: boards[p],
    opponent_boards: boards.filter((_, i) => i !== p),
    opponent_indices: boards.map((_, i) => i).filter(i => i !== p),
  };
}

/** A completed turn is a draw followed by a placement. A draw followed by
 * undo never enters the sample. Redact the replay before crossing into WASM. */
export function observedTurns({ steps }: ReplayBundle) {
  let turn = 0;
  return steps.flatMap(({ action }, i) => {
    if (action?.type === 'ContinueToNextRound') turn = 0;
    if (!action || !('position' in action) || action.type === 'InitialFlip') return [];
    const before = steps[i - 2].view_after;
    const drawn = steps[i - 1].view_after;
    const card = /drawn_card: (-?\d+)/.exec(drawn.phase);
    if (!card || before.phase !== 'WaitingForDraw') throw Error('Unknown draw');
    return [{ round: before.round_number + 1, turn: ++turn, action, drawn_card: Number(card[1]), view: {
      ...visibleBoards(before.boards, before.current_player), num_rows: before.num_rows, num_cols: before.num_cols,
      discard_piles: before.discard_piles, deck_remaining: before.deck.length,
      cumulative_scores: before.cumulative_scores, is_final_turn: before.going_out_player != null,
    } }];
  });
}

export function replayReviews(bundle: ReplayBundle) {
  if (!bundle.header.outcome || bundle.header.config.rules_name !== 'Standard') return;
  return analyze(bundle.header.config.num_players, () => observedTurns(bundle));
}

/** The older score-sheet viewer reconstructs one step per whole turn. The
 * second step of each round is the starting position after opening flips. */
export function historyReviews(history: GameHistory, steps: ReplayStep[], starts: number[]) {
  if (!history.winners.length || history.rules_name !== 'Standard' || history.rounds.some(r => r.truncated)) return;
  return analyze(history.num_players, () => history.rounds.flatMap((round, i) => {
    let final = false;
    return round.turns.map(({ player_index, action, went_out }, j) => {
      const { state } = steps[starts[i] + 1 + j];
      // This older format doesn't record the new discard when reshuffling.
      if (!state.deckSize && 'DrewFromDeck' in action) throw Error('Missing reshuffle');
      const view = {
        ...visibleBoards(state.boards, player_index), num_rows: state.numRows, num_cols: state.numCols,
        discard_piles: state.discardPiles, deck_remaining: state.deckSize,
        cumulative_scores: state.cumulativeScores, is_final_turn: final,
      };
      final ||= went_out;
      const base = { view, round: i + 1, turn: j + 1 };
      if ('DrewFromDiscard' in action) {
        const { drawn_card, placement } = action.DrewFromDiscard;
        return { ...base, drawn_card, action: { type: 'PlaceDiscardDraw', position: placement } };
      }
      const { drawn_card, action: choice } = action.DrewFromDeck;
      return { ...base, drawn_card, action: 'Keep' in choice
        ? { type: 'KeepDeckDraw', position: choice.Keep }
        : { type: 'DiscardAndFlip', position: choice.DiscardAndFlip } };
    });
  }));
}

function analyze(players: number, turns: () => unknown[]) {
  const wasm = loadedWasm();
  if (!wasm) return;
  try {
    const result = wasm.review_turns(players, JSON.stringify(turns()));
    return ReviewsSchema.parse(JSON.parse(result));
  } catch {
    // Older replay views may still be playable without enough data for review.
    return undefined;
  }
}
