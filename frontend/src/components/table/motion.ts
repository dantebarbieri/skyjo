import { useLayoutEffect, useRef, type RefObject } from 'react';
import type { Move, TableView } from './view';

const MOVE_MS = 260;
const TURN_MS = 200;

type Spot = { x: number; y: number; width: number };

/** Where every card lies, by its `data-at`, measured from the corner of the table. */
function spots(table: HTMLElement) {
  const corner = table.getBoundingClientRect();
  const found = new Map<string, Spot>();
  for (const el of table.querySelectorAll<HTMLElement>('[data-at]')) {
    const box = el.getBoundingClientRect();
    found.set(el.dataset.at!, { x: box.x - corner.x, y: box.y - corner.y, width: box.width });
  }
  return found;
}

/**
 * Lets a card travel from where it lay to where it went. The page already shows the result, so a
 * player can go on at once; the next move ends whatever is still under way.
 */
export function useMotion(table: RefObject<HTMLElement | null>, view: TableView, move: Move | null, shownDiscarded: boolean) {
  const last = useRef<Map<string, Spot>>(new Map());
  const running = useRef<Animation[]>([]);
  useLayoutEffect(() => {
    const root = table.current;
    if (!root) return;
    for (const animation of running.current) animation.cancel();
    running.current = [];
    const before = last.current;
    const now = spots(root);
    last.current = now;
    if (!move || !root.animate || window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    const at = (spot: string) => root.querySelector<HTMLElement>(`[data-at="${spot}"]`);
    const travel = (from: string, to: string) => {
      const a = before.get(from);
      const b = now.get(to);
      const el = at(to);
      if (!a || !b || !el) return;
      running.current.push(el.animate(
        [
          { transformOrigin: '0 0', zIndex: 20, transform: `translate(${a.x - b.x}px, ${a.y - b.y}px) scale(${a.width / b.width})` },
          { transformOrigin: '0 0', zIndex: 20, transform: 'none' },
        ],
        { duration: MOVE_MS, easing: 'cubic-bezier(0.2, 0.7, 0.3, 1)' },
      ));
    };
    const turn = (spot: string) => {
      const el = at(spot);
      if (el) running.current.push(el.animate([{ transform: 'rotateY(90deg)' }, { transform: 'none' }], { duration: TURN_MS, easing: 'ease-out' }));
    };
    if (move.kind === 'draw') turn('deck');
    else if (move.kind === 'first-card') turn(`${move.player}:${move.at}`);
    else if (move.kind === 'flip') {
      turn(`${move.player}:${move.at}`);
      if (!shownDiscarded) travel('deck', 'discard');
    } else if (move.kind === 'keep' || move.kind === 'place') {
      const spot = `${move.player}:${move.at}`;
      travel(move.kind === 'keep' ? 'deck' : 'discard', spot);
      travel(spot, 'discard');
    }
    // Only a change of the board moves cards, not a new window size.
  }, [view]);
}
