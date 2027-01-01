import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { ChevronRight, Eye, Flag, Play } from 'lucide-react';
import { SeatName } from '@/components/seat-name';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { botDescription, botTypeLabel } from '@/lib/bot-names';
import { cn } from '@/lib/utils';
import type { PlayerAction, VisibleSlot } from '@/types';
import { TableCard } from './card';
import { layoutTable, miniGap, PILES, type TableLayout } from './layout';
import { useMotion } from './motion';
import { readMove, showing, type Move, type TableView } from './view';
import { possessive, tellBoard, tellGoingOut, tellMove, tellNews, tellStarter, tellTurn } from './words';

interface GameTableProps {
  view: TableView;
  /** Whose cards lie in front, large. */
  near: number;
  /** The seat of the one person at this device. Null if several share it, or if they only watch. */
  you: number | null;
  /** What led to this view, where it is known. */
  action?: PlayerAction | null;
  /** Given when the near player may act now. */
  onAction?: (action: PlayerAction) => void;
  /** An online room, where someone who left can still come back. */
  live?: boolean;
  /** Beside whose turn it is: the clock. */
  aside?: ReactNode;
  /** In place of the messages: something that has to be dealt with first. */
  instead?: ReactNode;
  /** More important than the last move. */
  notice?: string | null;
  /** For a replay: what its step is called. */
  caption?: string;
  /** Under the cards, such as the controls of a replay. */
  children?: ReactNode;
}

/** The size of the window that is left for the table, and the page's text size. */
function useSpace(
  table: RefObject<HTMLDivElement | null>,
  below: RefObject<HTMLDivElement | null>,
  /** As high as the window. `innerHeight` also counts what a phone zoomed out to show. */
  ruler: RefObject<HTMLDivElement | null>,
  messages: RefObject<HTMLDivElement | null>,
  whole: boolean,
) {
  const [space, setSpace] = useState({ width: 390, height: 700, rem: 16, said: 0 });
  useLayoutEffect(() => {
    const el = table.current;
    if (!el) return;
    // A page with more on it scrolls, and then the table has the whole window.
    const bar = whole ? (el.previousElementSibling as HTMLElement | null) : null;
    const measure = () => {
      const top = bar?.offsetHeight ?? 0;
      const safe = parseFloat(getComputedStyle(el).paddingBottom) || 0;
      const next = {
        width: el.clientWidth,
        height: Math.floor((ruler.current?.offsetHeight || window.innerHeight) - top - safe - (below.current?.offsetHeight ?? 0)),
        rem: parseFloat(getComputedStyle(document.documentElement).fontSize) || 16,
        said: messages.current?.offsetHeight ?? 0,
      };
      setSpace((now) => (now.width === next.width && now.height === next.height && now.rem === next.rem && now.said === next.said ? now : next));
    };
    measure();
    const observer = new ResizeObserver(measure);
    for (const part of [el, bar, below.current, ruler.current, messages.current]) if (part) observer.observe(part);
    return () => observer.disconnect();
  }, [table, below, ruler, messages, whole]);
  return space;
}

/** The last move, and everything to read out. Changes together with the view. */
function useNews(view: TableView, action: PlayerAction | null | undefined, you: number | null) {
  const [seen, setSeen] = useState<{ view: TableView; move: Move | null; told: string[]; log: { id: number; text: string }[] }>(
    { view, move: null, told: [], log: [] },
  );
  if (seen.view === view) return seen;
  const move = readMove(seen.view, view, action);
  const news = tellNews(seen.view, view, you);
  const told = [...(move ? [tellMove(view, move, you)] : []), ...news];
  const first = seen.view.step === 'first-cards' && view.step === 'draw' ? tellStarter(view, you) : null;
  // What others draw is told once they have done something with it.
  const quiet = move && move.player !== you && (move.kind === 'draw' || move.kind === 'take');
  const text = [...(quiet ? news : told), ...(first ? [first] : [])].join(' ');
  const next = {
    view,
    move,
    told: told.length || seen.view.round !== view.round ? told : seen.told,
    log: text ? [...seen.log, { id: (seen.log.at(-1)?.id ?? 0) + 1, text }].slice(-6) : seen.log,
  };
  setSeen(next);
  return next;
}

export function GameTable({ view, near, you, action, onAction, live, aside, instead, notice, caption, children }: GameTableProps) {
  const table = useRef<HTMLDivElement>(null);
  const below = useRef<HTMLDivElement>(null);
  const ruler = useRef<HTMLDivElement>(null);
  const said = useRef<HTMLDivElement>(null);
  const space = useSpace(table, below, ruler, said, caption === undefined);
  const layout = layoutTable({ ...space, players: view.names.length, rows: view.rows, cols: view.cols });
  const { told, move, log } = useNews(view, action, you);
  // A drawn card the player chose to discard. The game only hears about it with the card they turn over.
  const [flipping, setFlipping] = useState(false);
  const [round, setRound] = useState(view);
  if (round !== view) {
    setRound(view);
    if (flipping) setFlipping(false);
  }
  useMotion(table, view, move, you !== null && move?.player === near);

  const mayAct = !!onAction && view.active === near && !view.clearing && !instead;
  const { title, whose, turn: turnWord, text } = tellTurn(view, you, mayAct, flipping);
  const turn = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    if (caption === undefined && (!document.activeElement || document.activeElement === document.body)) turn.current?.focus({ preventScroll: true });
  }, []);
  const [closer, setCloser] = useState<number | null>(null);
  const others = view.names.map((_, i) => (near + i) % view.names.length).slice(1);
  const warning = tellGoingOut(view, near, you);
  const line = notice ?? tellStarter(view, you) ?? warning ?? caption ?? told.join(' ');

  const messages = instead ?? (
    <div className={cn('grid content-center justify-items-center px-2 text-center', layout.side ? 'min-h-28' : layout.tight ? 'min-h-20' : 'min-h-22')}>
      <h2
        ref={turn}
        tabIndex={-1}
        className={cn('flex max-w-full items-center justify-center gap-x-2 outline-none', layout.tight ? 'text-[1.35rem]' : 'text-[1.6rem]', view.lastTurns && 'text-last')}
      >
        {view.lastTurns && <Flag className="size-5 shrink-0" aria-hidden />}
        {caption === undefined || view.step
          ? <span className="flex min-w-0 gap-[0.25em] whitespace-nowrap"><span className="truncate" title={whose}>{whose}</span> {turnWord}</span>
          : 'The round is over'}
        {aside}
      </h2>
      {caption === undefined && <p className="leading-tight font-semibold">{text}</p>}
      <p
        data-testid={caption === undefined ? 'last-move' : 'step-label'}
        role={notice ? 'alert' : undefined}
        className={cn('text-sm leading-tight', notice ? 'font-semibold text-destructive' : 'text-muted-foreground', line === warning && 'font-semibold text-last')}
      >
        {line}
      </p>
    </div>
  );

  const seats = (
    <ol
      aria-label={you === null ? 'Other players, in playing order' : 'Other players, in the order they play after you'}
      className="grid w-full justify-center gap-y-2"
      style={{ gridTemplateColumns: `repeat(${layout.seats}, minmax(0, ${layout.seat}px))`, columnGap: 10 }}
    >
      {others.map((player) => (
        <Seat key={player} view={view} player={player} layout={layout} live={live} onLook={() => setCloser(player)} />
      ))}
    </ol>
  );

  return (
    <div
      ref={table}
      className="relative flex flex-1 flex-col bg-table pr-(--inset-right) pb-(--inset-bottom) pl-(--inset-left)"
    >
      <div className={cn('flex flex-1 gap-x-2', layout.side ? 'items-center justify-evenly py-1' : 'flex-col items-center justify-evenly pt-2 pb-1')}>
        <div className={cn('grid min-w-0 grid-cols-[minmax(0,1fr)]', layout.side ? 'flex-1 gap-1 pl-2.5' : 'w-full max-w-[90rem] gap-1 px-2.5')}>
          {seats}
          <div ref={said}>{messages}</div>
        </div>
        <NearSide
          view={view}
          near={near}
          you={you}
          live={live}
          own={layout.own}
          pile={layout.pile}
          tight={layout.tight}
          narrow={layout.narrow}
          flipping={flipping}
          onFlipping={setFlipping}
          onAction={mayAct ? onAction : undefined}
        />
      </div>
      <div ref={below} className="sticky bottom-0 z-10">{children}</div>
      <div ref={ruler} aria-hidden className="invisible fixed top-0 left-0 h-dvh w-0" />
      <div role="log" aria-label="What happened" className="sr-only">
        {log.map((entry) => <p key={entry.id}>{entry.text}</p>)}
      </div>
      <p role="status" className="sr-only">{mayAct ? `${title}. ${text}${warning ? ` ${warning}` : ''}` : ''}</p>
      <Closer view={view} player={closer} live={live} onClose={() => setCloser(null)} />
    </div>
  );
}

/** The cards of whoever plays at this side of the table, with the piles on the right, under the thumb. */
export function NearSide({ view, near, you, live, label, own, pile, tight, narrow, flipping, onFlipping, onAction }: {
  view: TableView;
  near: number;
  you: number | null;
  live?: boolean;
  /** What this is called, where a page has several. */
  label?: string;
  /** Widths of a card. */
  own: number;
  pile: number;
  tight?: boolean;
  /** Text so large that the line above the cards needs to wrap. */
  narrow?: boolean;
  flipping: boolean;
  onFlipping: (flipping: boolean) => void;
  /** Given when they may act now. */
  onAction?: (action: PlayerAction) => void;
}) {
  const root = useRef<HTMLElement>(null);
  /** The focus is here, or was until its button left. */
  const here = useRef(false);
  const board = view.boards[near];
  const usable = (at: number) => {
    if (!onAction || board[at] === 'Cleared') return false;
    if (view.step === 'first-cards' || flipping) return board[at] === 'Hidden';
    return view.step === 'place-drawn' || view.step === 'place-taken';
  };
  const use = (position: number) => {
    if (!usable(position)) return;
    if (view.step === 'first-cards') onAction!({ type: 'InitialFlip', position });
    else if (flipping) onAction!({ type: 'DiscardAndFlip', position });
    else onAction!({ type: view.step === 'place-drawn' ? 'KeepDeckDraw' : 'PlaceDiscardDraw', position });
  };

  // Keys go on where the next thing happens: from the piles to the cards, and back for the next turn.
  const [cursor, setCursor] = useState(0);
  const stop = board[cursor] === 'Cleared' ? Math.max(0, board.findIndex((slot) => slot !== 'Cleared')) : cursor;
  const focusCard = (at: number) => root.current?.querySelector<HTMLElement>(`[data-card="${at}"]`)?.focus({ preventScroll: true });
  const step = onAction ? view.step : null;
  useEffect(() => {
    if (!here.current) return;
    if (step === 'draw') root.current?.querySelector<HTMLElement>('[data-deck]')?.focus({ preventScroll: true });
    else if (flipping || step === 'first-cards') focusCard(usable(stop) ? stop : board.findIndex((_, at) => usable(at)));
    else if (step) focusCard(stop);
  }, [step, flipping, near, view.left]);
  const onArrow = (event: KeyboardEvent) => {
    const at = Number((event.target as HTMLElement).dataset.card);
    if (Number.isNaN(at)) return;
    const [col, row] = [Math.floor(at / view.rows), at % view.rows];
    const by = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
    if (!by) return;
    event.preventDefault();
    for (let c = col + by[0], r = row + by[1]; c >= 0 && c < view.cols && r >= 0 && r < view.rows; c += by[0], r += by[1]) {
      const to = c * view.rows + r;
      if (board[to] === 'Cleared') continue;
      focusCard(to);
      return;
    }
  };

  return (
    <section
      ref={root}
      data-near
      aria-label={label ?? (you === near ? 'Your cards and the piles' : `${possessive(view.names[near])} cards and the piles`)}
      className="grid px-2.5"
      onKeyDown={onArrow}
      onFocus={() => { here.current = true; }}
      onBlur={(event) => { if (event.relatedTarget) here.current = false; }}
    >
      <div className={cn('flex items-center gap-x-2', narrow && 'flex-wrap', tight ? 'min-h-6' : 'min-h-8')} style={{ maxWidth: own * (view.cols + 0.95) + 40 }}>
        <ChevronRight className="-mr-1 size-4 shrink-0" strokeWidth={3} aria-hidden />
        <h3 className="min-w-12 font-semibold">
          {you === near ? 'You' : <SeatName name={view.names[near]} bot={view.bots[near]} live={live} oneLine />}
        </h3>
        <Score view={view} player={near} />
        <Tags view={view} player={near} />
      </div>
      <div className="flex flex-wrap items-center justify-center gap-4">
        <div
          role="group"
          aria-label={`${view.cols} columns of ${view.rows} cards. Arrow keys move between them.`}
          className="grid gap-1.5"
          style={{ gridTemplateColumns: `repeat(${view.cols}, auto)` }}
        >
          {inRows(view).map((at) => (
            <OwnCard
              key={at}
              slot={board[at]}
              at={`${near}:${at}`}
              name={`row ${(at % view.rows) + 1}, column ${Math.floor(at / view.rows) + 1}`}
              width={own}
              position={at}
              usable={usable(at)}
              clearing={isClearing(view, near, at)}
              tabIndex={at === stop ? 0 : -1}
              onFocus={() => setCursor(at)}
              onClick={() => use(at)}
            />
          ))}
        </div>
        <Piles view={view} width={pile} mayAct={!!onAction} flipping={flipping} onFlipping={onFlipping} onAction={onAction} canFlip={board.includes('Hidden')} />
      </div>
    </section>
  );
}

const inRows = (view: TableView) =>
  Array.from({ length: view.rows * view.cols }, (_, i) => (i % view.cols) * view.rows + Math.floor(i / view.cols));
const isClearing = (view: TableView, player: number, at: number) =>
  !!view.clearing?.some(({ playerIndex, column }) => playerIndex === player && column === Math.floor(at / view.rows));

function Score({ view, player }: { view: TableView; player: number }) {
  return (
    <span className="shrink-0 text-sm whitespace-nowrap tabular-nums">
      Shows <b>{showing(view.boards[player])}</b>{view.totals.some(Boolean) && <> · Total <b>{view.totals[player]}</b></>}
    </span>
  );
}

/** "Starts" stays for the whole round, as the one who went out does. */
function Tags({ view, player, plain }: { view: TableView; player: number; plain?: boolean }) {
  return (
    <>
      {view.out === player && <span className="shrink-0 rounded-sm bg-last px-1.5 text-xs leading-4 font-bold whitespace-nowrap text-card">Out</span>}
      {view.starter === player && view.out !== player && (
        <span className={cn('shrink-0 text-xs font-bold whitespace-nowrap', plain ? 'leading-4' : 'rounded-sm border border-current px-1 leading-3.5')}>{plain && '· '}Starts</span>
      )}
    </>
  );
}

/** The cards of someone else, all at once. */
export function MiniBoard({ view, player, width }: { view: TableView; player: number; width: number }) {
  return (
    <span className="grid" style={{ gridTemplateColumns: `repeat(${view.cols}, auto)`, gap: miniGap(width) }}>
      {inRows(view).map((at) => (
        <TableCard
          key={at}
          slot={view.boards[player][at]}
          width={width}
          at={`${player}:${at}`}
          className={isClearing(view, player, at) ? 'ring-3 ring-good' : undefined}
        />
      ))}
    </span>
  );
}

function Seat({ view, player, layout, live, onLook }: {
  view: TableView;
  player: number;
  layout: TableLayout;
  live?: boolean;
  onLook: () => void;
}) {
  const active = view.active === player && view.step !== null;
  const name = view.names[player];
  const frame = cn(
    'relative grid w-full min-w-0 justify-items-center rounded-lg border-2 bg-card',
    active ? (view.lastTurns ? 'border-last' : 'border-turn') : 'border-transparent',
    layout.compact ? 'gap-0.5 p-0.5' : 'gap-1.5 p-2',
  );
  const sign = active && <Play className="size-3 shrink-0 fill-current" aria-hidden />;
  const arrow = <ChevronRight className="absolute top-1/2 -left-3 size-3.5 -translate-y-1/2" strokeWidth={3} aria-hidden />;
  if (!layout.compact) {
    return (
      <li className={frame}>
        {arrow}
        <div className="flex w-full min-w-0 items-center justify-center gap-x-1.5 text-sm">
          {sign}
          <span className="min-w-0 text-base font-semibold"><SeatName name={name} bot={view.bots[player]} live={live} oneLine /></span>
          <Tags view={view} player={player} />
        </div>
        <MiniBoard view={view} player={player} width={layout.mini} />
        <Score view={view} player={player} />
        <span className="sr-only">{tellBoard(view, player)}{active && ' Playing now.'}</span>
      </li>
    );
  }
  return (
    <li className="min-w-0">
      <button
        type="button"
        onClick={onLook}
        className={cn(frame, 'cursor-pointer')}
      >
        {arrow}
        <span className="flex w-full min-w-0 items-center justify-center gap-1 px-0.5 text-[0.8125rem] leading-4">
          {sign}
          <span className="truncate font-semibold" title={name}>{name}</span>
          {view.bots[player] && <span className="shrink-0 text-xs leading-4 text-muted-foreground">Bot</span>}
        </span>
        <MiniBoard view={view} player={player} width={layout.mini} />
        <span className="flex min-h-4 items-center gap-1 text-xs leading-4 whitespace-nowrap">
          <span className="flex items-center gap-0.5 font-bold tabular-nums">
            {view.out !== player && view.starter !== player && <Eye className="size-3" aria-hidden />}
            <span className="sr-only">, shows </span>{showing(view.boards[player])}
          </span>
          <Tags view={view} player={player} plain />
        </span>
        <span className="sr-only">{active && ', playing now'}. Look closer.</span>
      </button>
    </li>
  );
}

function OwnCard({ slot, at, name, width, position, usable, clearing, ...rest }: {
  slot: VisibleSlot;
  at: string;
  name: string;
  width: number;
  position: number;
  usable: boolean;
  clearing: boolean;
  tabIndex: number;
  onFocus: () => void;
  onClick: () => void;
}) {
  if (slot === 'Cleared') return <TableCard slot={slot} width={width} at={at} />;
  return (
    <button
      type="button"
      data-card={position}
      aria-disabled={!usable}
      className={cn(
        'relative rounded-[12%] outline-offset-3 transition-transform',
        usable && 'cursor-pointer ring-3 ring-turn hover:-translate-y-0.5',
        clearing && 'ring-4 ring-good',
      )}
      {...rest}
    >
      <span className="sr-only">{slot === 'Hidden' ? 'Face down' : slot.Revealed}, {name}</span>
      <TableCard slot={slot} width={width} at={at} />
    </button>
  );
}

const PILL = 'max-w-full rounded-full bg-turn px-2 text-sm leading-6 font-bold whitespace-nowrap text-card';

/** The deck above the discard pile. A card in the hand stays on the pile it came from until it is used. */
function Piles({ view, width, mayAct, flipping, canFlip, onFlipping, onAction }: {
  view: TableView;
  width: number;
  mayAct: boolean;
  flipping: boolean;
  /** Without a face-down card a drawn card has to be kept. */
  canFlip: boolean;
  onFlipping: (flipping: boolean) => void;
  onAction?: (action: PlayerAction) => void;
}) {
  const { step, held, deck, discard } = view;
  const drawing = mayAct && step === 'draw';
  const drawn = step === 'place-drawn';
  const taken = step === 'place-taken';
  const top: VisibleSlot = discard.top === null ? 'Cleared' : { Revealed: discard.top };
  const inHand: VisibleSlot = held === null ? 'Hidden' : { Revealed: held };

  const toDeck = drawing ? { verb: 'Draw', name: `Draw from the deck, ${deck} cards`, run: () => onAction?.({ type: 'DrawFromDeck' }) } : null;
  const toDiscard = drawing && discard.top !== null
    ? { verb: 'Take', name: `Take the ${discard.top} from the discard pile`, run: () => onAction?.({ type: 'DrawFromDiscard', pile_index: 0 }) }
    : mayAct && drawn && flipping
      ? { verb: 'Undo', name: `Undo: keep the ${held} after all`, run: () => onFlipping(false) }
      : mayAct && drawn && canFlip
        ? { verb: 'Discard', name: `Discard the ${held} and turn over a card instead`, run: () => onFlipping(true) }
        : mayAct && taken
          ? { verb: 'Undo', name: `Undo: put back the ${held}`, run: () => onAction?.({ type: 'UndoDrawFromDiscard' }) }
          : null;
  const lifted = 'rounded-[12%] ring-4 ring-good';
  return (
    <div className="grid gap-2" style={{ width: `max(${width}px, ${PILES / 16}rem)` }}>
      <Pile data-deck label={drawn && !flipping ? 'In hand' : 'Deck'} name={drawn && !flipping ? `In hand: ${held ?? 'a card nobody else sees'}` : `Deck, ${deck} cards`} use={toDeck}>
        <span className={cn('relative block', drawn && !flipping && lifted)}>
          <TableCard slot={drawn && !flipping ? inHand : deck ? 'Hidden' : 'Cleared'} width={width} at="deck" />
          {!(drawn && !flipping) && deck > 0 && (
            <span aria-hidden className="absolute inset-x-0 bottom-[6%] text-center text-xs leading-none font-bold text-white">{deck}</span>
          )}
        </span>
      </Pile>
      <Pile
        label={taken ? 'In hand' : 'Discard'}
        name={taken ? `In hand: ${held}` : `Discard pile, ${discard.size} cards${discard.top === null ? '' : `, ${discard.top} on top`}`}
        use={toDiscard}
      >
        <span className={cn('relative block', taken && lifted)}>
          <TableCard slot={taken || (drawn && flipping) ? inHand : top} width={width} at="discard" />
        </span>
      </Pile>
    </div>
  );
}

function Pile({ label, name, use, children, ...rest }: {
  label: string;
  name: string;
  use: { verb: string; name: string; run: () => void } | null;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-disabled={!use}
      onClick={use?.run}
      className={cn('relative grid justify-items-center gap-1 rounded-lg outline-offset-3', use && 'cursor-pointer')}
      {...rest}
    >
      <span className="sr-only">{use?.name ?? name}</span>
      {children}
      <span aria-hidden className={use ? PILL : 'text-sm leading-6'}>{use?.verb ?? label}</span>
    </button>
  );
}

/** One player's cards in full, and who is playing them. */
function Closer({ view, player, live, onClose }: { view: TableView; player: number | null; live?: boolean; onClose: () => void }) {
  const [shown, setShown] = useState(player ?? 0);
  if (player !== null && player !== shown) setShown(player);
  const id = useId();
  const bot = view.bots[shown];
  return (
    <Dialog open={player !== null} onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent aria-describedby={id} className="w-fit max-w-[calc(100%-1rem)] justify-items-center">
        <DialogHeader className="w-full">
          <DialogTitle className="wrap-anywhere">{view.names[shown]}</DialogTitle>
          <DialogDescription id={id} asChild>
            <div className="flex flex-wrap items-center gap-x-2 text-foreground">
              <Score view={view} player={shown} />
              <Tags view={view} player={shown} />
              <span className="sr-only">{tellBoard(view, shown)}</span>
            </div>
          </DialogDescription>
        </DialogHeader>
        <MiniBoard view={{ ...view, clearing: view.clearing }} player={shown} width={56} />
        {bot && (
          <p className="max-w-64 text-sm">
            <b>Bot{bot.strategy ? `: ${botTypeLabel(bot.strategy)}` : ''}.</b>{' '}
            {bot.strategy && botDescription(bot.strategy)}
            {bot.standIn && ` Playing for ${view.names[shown]}${live ? ' while they are away.' : ', who left.'}`}
          </p>
        )}
      </DialogContent>
    </Dialog>
  );
}

