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
  /** Width of a seat. */
  seat: number;
  /** Less air around the messages, for the smallest phones. */
  tight: boolean;
  /** Text so large that one line is not enough for a name and its numbers. */
  narrow: boolean;
}

const EDGE = 10;
const GAP = 10;
/** The smallest card that still has a readable number, and the smallest a finger can hit. */
const MINI = 14;
const OWN = 44;
/** The piles are as wide as the words under them. */
export const PILES = 64;

export const miniHeight = (width: number) => Math.round(width < 26 ? width * 1.05 : width * 1.4);
export const miniGap = (width: number) => (width < 24 ? 1 : width < 44 ? 3 : 5);
const isCompact = (mini: number) => mini < 24;
/** What a seat needs around its cards: a frame, and lines for the name and the numbers. */
const seatWidth = (mini: number, cols: number, rem: number) =>
  Math.max(cols * mini + (cols - 1) * miniGap(mini), (isCompact(mini) ? 3.6 : 8) * rem) + (isCompact(mini) ? 8 : 20);
const seatHeight = (mini: number, rows: number, rem: number) =>
  rows * miniHeight(mini) + (rows - 1) * miniGap(mini) + (isCompact(mini) ? 2 * rem + 12 : 2.75 * rem + 32);

/**
 * The largest cards that fit a window without scrolling. The near player's cards come first, since
 * they are what gets tapped; the others share what is left.
 */
export function layoutTable({ width, height, players, rem, said = 0, rows = 3, cols = 4 }: {
  width: number;
  height: number;
  players: number;
  /** Size of the page's text, which grows for people who need it larger. */
  rem: number;
  /** How high the messages are, when they need more than usual. */
  said?: number;
  rows?: number;
  cols?: number;
}): TableLayout {
  const others = players - 1;
  const side = height < 30 * rem && width > height * 1.3;
  const tight = !side && height < 34 * rem;
  const narrow = width < 18 * rem;
  const head = (tight ? 1.5 : 2) * rem + (tight ? 12 : 16);
  const status = Math.max((side ? 7 : tight ? 5 : 5.5) * rem, said) + 18;
  let best: (TableLayout & { worth: number }) | null = null;
  const most = height > 52 * rem && width > 48 * rem ? 112 : 84;
  for (let own = most; own >= OWN; own -= 1) {
    const ownWidth = own * cols + (cols - 1) * 6 + 16 + Math.max(PILES * rem / 16, own * 0.95) + 4;
    const ownHeight = rows * own * 1.4 + (rows - 1) * 6 + head;
    const wide = side ? width - ownWidth - 3 * EDGE : width - 2 * EDGE;
    const high = side ? height - status : height - status - ownHeight;
    if (own > OWN && (ownHeight > height || ownWidth > width - 2 * EDGE)) continue;
    for (let seats = 1; seats <= Math.min(others, 7); seats++) {
      const lines = Math.ceil(others / seats);
      const slot = (wide - (seats - 1) * GAP) / seats;
      const fits = (mini: number) =>
        seatWidth(mini, cols, rem) <= slot && lines * seatHeight(mini, rows, rem) + (lines - 1) * 8 <= high;
      let mini = Math.floor(Math.min(own * 0.85, 64));
      while (mini > MINI && !fits(mini)) mini -= 1;
      if (seatWidth(mini, cols, rem) > slot) continue;
      // A large window has room for names and numbers in full.
      const roomy = !isCompact(mini) && width > 48 * rem ? 20 : 0;
      const worth = (fits(mini) ? 1000 : 0) + roomy + Math.min(own, 68) * 4 + own * 0.5 + Math.min(mini, 26) * 2 + mini - lines;
      if (!best || worth > best.worth) best = { side, tight, narrow, seats, own, pile: Math.round(own * 0.95), mini, compact: isCompact(mini), seat: Math.min(slot, seatWidth(mini, cols, rem) + 24), worth };
    }
  }
  if (!best) return { side: false, tight, narrow, seats: 1, own: OWN, pile: OWN, mini: MINI, compact: true, seat: width - 2 * EDGE };
  const { worth: _, ...layout } = best;
  return layout;
}
