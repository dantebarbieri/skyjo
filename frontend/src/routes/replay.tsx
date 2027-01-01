import { useEffect, useMemo, useState } from 'react';
import { useParams } from 'react-router-dom';
import { Button } from '@/components/ui/button';
import { ShareReplay } from '@/components/share-replay';
import { GameTable } from '@/components/table/game-table';
import { GameReview } from '@/components/game-review';
import { replayReviews } from '@/lib/review';
import { readMove, viewOfReplay } from '@/components/table/view';
import { tellMove, tellNews } from '@/components/table/words';
import { useSharedAccount } from '@/lib/shared-accounts';
import { loadReplay, type ReplayBundle, type ReplayLoad } from '@/lib/replay-bundle';

type State =
  | { status: 'loading' }
  | { status: 'sign-in' }
  | ReplayLoad;

/** `/replay/:id`: a finished online game, stepped through its stored views. */
export default function ReplayRoute() {
  const { id = '' } = useParams();
  const shared = useSharedAccount();
  const [state, setState] = useState<State>({ status: 'loading' });
  const accountId = shared.account?.id ?? null;

  useEffect(() => {
    let canceled = false;
    (async () => {
      setState({ status: 'loading' });
      let token: string | null = null;
      if (shared.enabled && accountId) {
        token = await shared.getGameToken().catch(() => null);
      }
      let result: ReplayLoad;
      try {
        result = await loadReplay(id, token);
      } catch {
        result = { status: 'unavailable' };
      }
      if (canceled) return;
      // Without a token a 404 may just mean "sign in"; signing in retries.
      if (result.status === 'unavailable' && !shared.settled) return;
      if (result.status === 'unavailable' && shared.signedOut) {
        setState({ status: 'sign-in' });
      } else {
        setState(result);
      }
    })();
    return () => {
      canceled = true;
    };
  }, [id, accountId, shared.enabled, shared.settled, shared.signedOut]);

  switch (state.status) {
    case 'loading':
      return <Message>Loading replay…</Message>;
    case 'sign-in':
      return (
        <Message>
          <p>We can’t show this replay. If you played in this game with an account, sign in to watch it.</p>
          <Button className="mt-4" asChild>
            <a href={shared.loginUrl()}>Sign in</a>
          </Button>
        </Message>
      );
    case 'unavailable':
      return <Message>Replay unavailable</Message>;
    case 'unsupported':
      return (
        <Message>
          <p>This replay was recorded by an older version and can't be played here</p>
          <Button className="mt-4" onClick={() => download(id, state.raw)}>
            Download replay JSON
          </Button>
        </Message>
      );
    case 'ok':
      return (
        <>
          <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
            <h1 className="text-4xl">Replay</h1>
            <ShareReplay localRef={id} />
          </div>
          <ReplayViewer bundle={state.bundle} near={state.ownSeat ?? seatIn(state.bundle, shared.account?.name)} ownSeat={state.ownSeat} historyId={id} />
        </>
      );
  }
}

/** The seat of the account, or else the first person's. */
function seatIn(bundle: ReplayBundle, name?: string): number {
  const people = bundle.header.seats.filter((seat) => !seat.bot_strategy || seat.stand_in);
  return (people.find((seat) => seat.display_name === name) ?? people[0])?.seat ?? 0;
}

function Message({ children }: { children: React.ReactNode }) {
  return <div className="mx-auto max-w-xl p-8 text-center text-lg">{children}</div>;
}

function download(id: string, raw: unknown) {
  const blob = new Blob([JSON.stringify(raw, null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = `skyjo-replay-${id}.json`;
  a.click();
  URL.revokeObjectURL(url);
}

/** Opens at the end, or at `first`, with the cards of `near` in front. */
export function ReplayViewer({ bundle, first, near = 0, ownSeat, historyId }: { bundle: ReplayBundle; first?: number; near?: number; ownSeat?: number; historyId?: string }) {
  const reports = useMemo(() => replayReviews(bundle), [bundle]);
  const last = bundle.steps.length - 1;
  const [index, setIndex] = useState(first ?? last);
  const at = Math.min(index, last);
  const step = bundle.steps[at];
  const outcome = bundle.header.outcome;
  const bots = useMemo(
    () => step.view_after.player_names.map((_, p) => {
      const seat = bundle.header.seats.find((s) => s.seat === p);
      return seat?.bot_strategy ? { strategy: seat.bot_strategy, standIn: seat.stand_in } : null;
    }),
    [bundle],
  );
  const view = useMemo(() => viewOfReplay(step.view_after, bots), [step, bots]);
  const caption = useMemo(() => {
    const before = bundle.steps[at - 1];
    const from = before && viewOfReplay(before.view_after, bots);
    const move = from && readMove(from, view, step.action);
    if (!move) return step.label;
    return [tellMove(view, move, null), ...tellNews(from, view, null)].join(' ');
  }, [bundle, at, view, bots]);
  const winners = at === last && outcome ? outcome.winners.map((p) => view.names[p]) : [];
  const button = 'min-w-0 grow basis-0 px-1';

  return (
    <>
    <div className="-mx-4 flex flex-col overflow-clip border-y sm:mx-0 sm:rounded-lg sm:border">
      <GameTable
        view={view}
        near={near}
        you={null}
        action={step.action}
        caption={winners.length ? `${new Intl.ListFormat('en').format(winners)} ${winners.length > 1 ? 'win' : 'wins'} the game. ${caption}` : caption}
      >
        <div className="border-t bg-card px-3 pt-1 pb-[max(0.75rem,var(--inset-bottom))]">
          <label className="flex items-center gap-3 text-sm whitespace-nowrap tabular-nums">
            <span>Round {view.round} · Step {at} of {last}</span>
            <input
              type="range"
              aria-label="Step"
              min={0}
              max={last}
              value={at}
              onChange={(e) => setIndex(Number(e.target.value))}
              className="h-11 min-w-0 flex-1"
            />
          </label>
          <div className="flex flex-wrap gap-1.5">
            <Button variant="outline" className={button} onClick={() => setIndex(0)} disabled={at === 0}>First</Button>
            <Button variant="outline" className={button} onClick={() => setIndex(Math.max(0, at - 1))} disabled={at === 0}>Previous</Button>
            <Button variant="outline" className={button} onClick={() => setIndex(last)} disabled={at === last}>Last</Button>
            <Button className={`${button} basis-16`} onClick={() => setIndex(Math.min(last, at + 1))} disabled={at === last}>Next</Button>
          </div>
        </div>
      </GameTable>
    </div>
    {reports && <div className="mt-4"><GameReview reports={reports} names={view.names} initial={near} ownSeat={ownSeat} historyId={historyId} /></div>}
    </>
  );
}
