export interface TableLayout {
  /** The other players and the messages beside the near player's cards, for a phone on its side. */
  side: boolean;
  /** Other players in a row. */
  seats: number;
  /** Width of a card: the near player's, those on the piles, and everyone else's. */
  own: number;
  pile: number;
  mini: number;
  /** Seats too small for more than a name and a number. Tapping one looks closer. */
  compact: boolean;
}

const EDGE = 10;
const GAP = 10;
/** The smallest card that still has a readable number, and the smallest a finger can hit. */
const MINI = 14;
const OWN = 44;
/** The near player's cards, the gaps between them, and the piles beside them, in widths of a card. */
const OWN_WIDTH = 4 + 0.95;
const OWN_GAPS = 3 * 6 + 20;

export const miniHeight = (width: number) => Math.round(width < 26 ? width * 1.05 : width * 1.4);

/**
 * The largest cards that fit a window without scrolling. The near player's cards come first, since
 * they are what gets tapped; the others share what is left.
 */
export function layoutTable({ width, height, players, rem, rows = 3, cols = 4 }: {
  width: number;
  height: number;
  players: number;
  /** Size of the page's text, which grows for people who need it larger. */
  rem: number;
  rows?: number;
  cols?: number;
}): TableLayout {
  const others = players - 1;
  const side = height < 30 * rem && width > height * 1.3;
  const head = 2 * rem + 16;
  const status = (side ? 7.25 : 5.75) * rem;
  let best: (TableLayout & { worth: number }) | null = null;
  const most = height > 52 * rem && width > 48 * rem ? 112 : 84;
  for (let own = most; own >= OWN; own -= 1) {
    const ownWidth = own * (OWN_WIDTH + cols - 4) + OWN_GAPS;
    const ownHeight = rows * own * 1.4 + (rows - 1) * 6 + head;
    const wide = side ? width - ownWidth - 3 * EDGE : width - 2 * EDGE;
    const high = side ? height - status : height - status - ownHeight;
    if (own > OWN && (ownHeight > height || ownWidth > width - 2 * EDGE)) continue;
    for (let seats = 1; seats <= Math.min(others, 7); seats++) {
      const lines = Math.ceil(others / seats);
      const byWidth = ((wide - (seats - 1) * GAP) / seats - 8 - (cols - 1)) / cols;
      let mini = Math.floor(Math.min(byWidth, own * 0.85, 64));
      const text = () => (mini < 24 ? 2.4 * rem + 10 : 3.1 * rem + 18);
      while (mini > MINI && lines * (rows * (miniHeight(mini) + 2) + text()) + (lines - 1) * 8 > high) mini -= 1;
      const fits = mini >= MINI && lines * (rows * (miniHeight(mini) + 2) + text()) + (lines - 1) * 8 <= high;
      const worth = (fits ? 1000 : 0) + Math.min(own, 68) * 4 + own * 0.5 + Math.min(mini, 26) * 2 + mini - lines;
      if (byWidth >= MINI && (!best || worth > best.worth)) {
        best = { side, seats, own, pile: Math.round(own * 0.95), mini, compact: mini < 24, worth };
      }
    }
  }
  if (!best) return { side: false, seats: 1, own: OWN, pile: OWN, mini: MINI, compact: true };
  const { worth: _, ...layout } = best;
  return layout;
}
