import { loadedWasm } from '@/hooks/use-wasm';
import { ReviewsSchema } from '@/schemas';
import type { ReplayBundle } from './replay-bundle';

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
    const boards = before.boards.map(board => board.map(slot =>
      typeof slot === 'object' && 'Hidden' in slot ? 'Hidden' : slot));
    const p = before.current_player;
    return [{ round: before.round_number + 1, turn: ++turn, action, drawn_card: Number(card[1]), view: {
      my_index: p, my_board: boards[p], num_rows: before.num_rows, num_cols: before.num_cols,
      opponent_boards: boards.filter((_, i) => i !== p),
      opponent_indices: boards.map((_, i) => i).filter(i => i !== p),
      discard_piles: before.discard_piles, deck_remaining: before.deck.length,
      cumulative_scores: before.cumulative_scores, is_final_turn: before.going_out_player != null,
    } }];
  });
}

export function replayReviews(bundle: ReplayBundle) {
  const wasm = loadedWasm();
  if (!wasm || !bundle.header.outcome || bundle.header.config.rules_name !== 'Standard') return;
  try {
    const result = wasm.review_turns(bundle.header.config.num_players, JSON.stringify(observedTurns(bundle)));
    return ReviewsSchema.parse(JSON.parse(result));
  } catch {
    // Older replay views may still be playable without enough data for review.
    return undefined;
  }
}
