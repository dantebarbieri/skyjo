import { useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import { NearSide } from '@/components/table/game-table';
import { faceUp, type TableView } from '@/components/table/view';
import type { CardValue, PlayerAction, VisibleSlot } from '@/types';

/** How long a complete column stays to be seen. */
const CLEAR_MS = 1600;

/** What happened when the hand was over. */
export interface Outcome {
  kind: 'flips' | 'kept' | 'flipped';
  view: TableView;
  /** The card that came into play last, and the one that left. */
  card: CardValue;
  old: CardValue | null;
  cleared: CardValue | null;
}

/** A table with only your own cards, for one short hand. Cards are listed column by column. */
export function tableOf(cards: (CardValue | 'Hidden')[], more: Partial<TableView> = {}): TableView {
  return {
    names: ['You'],
    bots: [null],
    boards: [cards.map((card): VisibleSlot => (card === 'Hidden' ? card : { Revealed: card }))],
    rows: 3,
    cols: 4,
    round: 1,
    active: 0,
    step: 'draw',
    left: 0,
    held: null,
    deck: 87,
    discard: { top: 9, size: 12 },
    totals: [0],
    out: null,
    lastTurns: false,
    starter: null,
    clearing: null,
    ...more,
  };
}

/** A short hand to play, with the same cards, piles and steps as in a game. */
export function Demo({ label, start, drawn, under, ask, tell }: {
  label: string;
  start: TableView;
  /** The next card of the deck. */
  drawn: CardValue;
  /** What lies face down, for each of the twelve places. */
  under: CardValue[];
  ask: (view: TableView, flipping: boolean) => string;
  tell: (outcome: Outcome) => string;
}) {
  const [view, setView] = useState(start);
  const [flipping, setFlipping] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | null>(null);

  useEffect(() => {
    const columns = view.clearing?.map(({ column }) => column);
    if (!columns) return;
    const timer = setTimeout(() => setView((now) => ({
      ...now,
      clearing: null,
      boards: [now.boards[0].map((slot, at) => (columns.includes(Math.floor(at / now.rows)) ? 'Cleared' : slot))],
    })), CLEAR_MS);
    return () => clearTimeout(timer);
  }, [view.clearing]);

  const again = () => {
    setView(start);
    setFlipping(false);
    setOutcome(null);
  };

  const act = (action: PlayerAction) => {
    setFlipping(false);
    if (action.type === 'DrawFromDeck') setView({ ...view, step: 'place-drawn', held: drawn, deck: view.deck - 1 });
    else if (action.type === 'DrawFromDiscard') setView({ ...view, step: 'place-taken', held: view.discard.top });
    else if (action.type === 'UndoDrawFromDiscard') setView(start);
    else if ('position' in action) {
      const at = action.position;
      const turned = action.type !== 'KeepDeckDraw' && action.type !== 'PlaceDiscardDraw';
      const old = faceUp(view.boards[0][at]) ?? under[at];
      const card = turned ? under[at] : view.held!;
      const board = view.boards[0].map((slot, i) => (i === at ? { Revealed: card } : slot));
      if (action.type === 'InitialFlip' && view.left > 1) {
        setView({ ...view, boards: [board], left: view.left - 1 });
        return;
      }
      const column = Math.floor(at / view.rows);
      const complete = board.slice(column * view.rows, (column + 1) * view.rows).every((slot) => faceUp(slot) === card);
      const next: TableView = {
        ...view,
        step: null,
        left: 0,
        held: null,
        boards: [board],
        clearing: complete ? [{ playerIndex: 0, column }] : null,
        discard: action.type === 'InitialFlip' ? view.discard : { top: turned ? view.held : old, size: view.discard.size + 1 },
      };
      setView(next);
      setOutcome({
        kind: action.type === 'InitialFlip' ? 'flips' : turned ? 'flipped' : 'kept',
        view: next,
        card,
        old: turned ? view.held : old,
        cleared: complete ? card : null,
      });
    }
  };

  return (
    <div className="space-y-3 rounded-lg border bg-table px-1 py-3 max-[22.5rem]:-mx-4 max-[22.5rem]:rounded-none max-[22.5rem]:border-x-0 sm:p-4">
      <p role="status" className="px-2 text-center font-semibold text-balance">{outcome ? tell(outcome) : ask(view, flipping)}</p>
      <div className="flex justify-center">
        <NearSide label={label} view={view} near={0} you={0} own={44} pile={44} flipping={flipping} onFlipping={setFlipping} onAction={outcome ? undefined : act} />
      </div>
      {outcome && (
        <div className="flex justify-center">
          <Button variant="outline" onClick={again}>Try again</Button>
        </div>
      )}
    </div>
  );
}
