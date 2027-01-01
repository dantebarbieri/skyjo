import { useEffect, useState } from 'react';
import { useParams } from 'react-router-dom';
import { Button } from '@/components/ui/button';
import { SeatName } from '@/components/seat-name';
import { ShareReplay } from '@/components/share-replay';
import SkyjoCard, { PileCard } from '@/components/skyjo-card';
import { useSharedAccount } from '@/lib/shared-accounts';
import { loadReplay, slotAt, type ReplayBundle, type ReplayLoad } from '@/lib/replay-bundle';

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
          <div className="mx-auto flex max-w-5xl flex-wrap items-center justify-between gap-2 sm:px-4">
            <h1 className="text-4xl">Replay</h1>
            <ShareReplay localRef={id} />
          </div>
          <ReplayViewer bundle={state.bundle} />
        </>
      );
  }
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

/** Opens at the end, or at `first`. */
export function ReplayViewer({ bundle, first }: { bundle: ReplayBundle; first?: number }) {
  const last = bundle.steps.length - 1;
  const [index, setIndex] = useState(first ?? last);
  const step = bundle.steps[Math.min(index, last)];
  const view = step.view_after;
  const outcome = bundle.header.outcome;
  const botAt = (p: number) => {
    const seat = bundle.header.seats.find((s) => s.seat === p);
    return seat?.bot_strategy ? { strategy: seat.bot_strategy, standIn: seat.stand_in } : null;
  };
  const control = 'grow px-2 sm:grow-0 sm:px-4';

  return (
    <div className="mx-auto flex max-w-5xl flex-col gap-4 py-4 sm:px-4">
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="outline" className={control} onClick={() => setIndex(0)} disabled={index === 0}>
          First
        </Button>
        <Button variant="outline" className={control} onClick={() => setIndex((i) => Math.max(0, i - 1))} disabled={index === 0}>
          Previous
        </Button>
        <input
          type="range"
          aria-label="Step"
          min={0}
          max={last}
          value={index}
          onChange={(e) => setIndex(Number(e.target.value))}
          className="order-first h-11 basis-full sm:order-none sm:flex-1"
        />
        <Button variant="outline" className={control} onClick={() => setIndex((i) => Math.min(last, i + 1))} disabled={index === last}>
          Next
        </Button>
        <Button variant="outline" className={control} onClick={() => setIndex(last)} disabled={index === last}>
          Last
        </Button>
      </div>
      <div className="text-sm text-muted-foreground">
        Step {index} of {last} · Round {view.round_number + 1} · <span data-testid="step-label">{step.label}</span>
      </div>
      <div className="flex items-center gap-4">
        <PileCard value={null} label="Deck" count={view.deck.length} size="sm" />
        {view.discard_piles.map((pile, i) => (
          <PileCard key={i} value={pile.length ? pile[pile.length - 1] : null} label="Discard" count={pile.length} size="sm" />
        ))}
      </div>
      <div className="grid gap-4 sm:grid-cols-2">
        {view.boards.map((_, p) => (
          <div key={p} className="rounded-lg border bg-card p-3">
            <div className="mb-2 flex justify-between gap-2 text-sm font-medium">
              <span>
                <SeatName name={view.player_names[p]} bot={botAt(p)} />
                {outcome && index === last && outcome.winners.includes(p) ? ' (Winner)' : ''}
              </span>
              <span>Total {view.cumulative_scores[p]}</span>
            </div>
            <div className="grid w-fit gap-1" style={{ gridTemplateColumns: `repeat(${view.num_cols}, minmax(0, 2.5rem))` }}>
              {Array.from({ length: view.num_rows }, (_, row) =>
                Array.from({ length: view.num_cols }, (_, col) => (
                  <SkyjoCard key={`${row}-${col}`} slot={slotAt(view, p, row, col)} size="sm" className="aspect-5/7 h-auto w-full" />
                )),
              )}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
