import { useEffect, useState, type ReactNode } from 'react';
import { Link, useLocation, useParams } from 'react-router-dom';
import { Share2 } from 'lucide-react';
import { accountErrorMessage, type HistoryDetail } from '@danteb/accounts-client';
import { hideFromSearch } from '@danteb/accounts-client/replay-share';
import { sharedScorecard } from '@danteb/accounts-client/scorecard-share';
import { RoundScorecard } from '@/components/round-scorecard';
import { GridPreview } from '@/components/grid-entry';
import { Button } from '@/components/ui/button';
import { Notice } from '@/components/ui/notice';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { loadGames, roundRecords } from '@/lib/manual-scorecard';
import { HISTORY_URL } from '@/lib/paths';
import { shareScorecard } from '@/lib/share-scorecard';
import { useSharedAccount } from '@/lib/shared-accounts';

interface SavedCard {
  sheet: NonNullable<HistoryDetail['manual']>;
  endedAt: string;
  /** Who kept score, where that is known. */
  by: { id: string; name: string | null } | null;
}
type State =
  | { status: 'loading' }
  | { status: 'ready'; card: SavedCard }
  | { status: 'gone' }
  | { status: 'failed'; text: string };

/** Loads a scorecard, again when `key` changes. Without a key it waits. */
function useCard(key: string | null, load: () => Promise<SavedCard | null>, goneCode: string): [State, () => void] {
  const [state, setState] = useState<State>({ status: 'loading' });
  const [tries, setTries] = useState(0);
  useEffect(() => {
    setState({ status: 'loading' });
    if (key === null) return;
    let current = true;
    load().then(
      (card) => current && setState(card ? { status: 'ready', card } : { status: 'gone' }),
      (error: unknown) => {
        if (!current) return;
        const gone = (error as { code?: string } | null)?.code === goneCode;
        setState(gone ? { status: 'gone' } : { status: 'failed', text: accountErrorMessage(error) });
      },
    );
    return () => {
      current = false;
    };
  }, [key, tries]);
  return [state, () => setTries((n) => n + 1)];
}

function Sheet({ sheet }: Pick<SavedCard, 'sheet'>) {
  const rounds = roundRecords(sheet.players, sheet.rounds);
  const totals = rounds.at(-1)?.cumulativeScores ?? [];
  const best = Math.min(...totals);
  const winners = sheet.players.filter((_, i) => totals[i] === best).map(({ name }) => name);
  return (
    <div className="space-y-3">
      <p className="text-xl font-semibold wrap-anywhere">
        {winners.length > 1 ? 'Tie: ' : ''}{winners.join(' & ')} {winners.length > 1 ? 'win' : 'wins'}!
      </p>
      <RoundScorecard
        roundHistory={rounds}
        playerNames={sheet.players.map(({ name }) => name)}
        currentCumulativeScores={totals}
      />
      {sheet.rounds.map((round,i)=>{
        const lines=sheet.players.flatMap(p=>{
          const grid=(round.grids as Record<string,unknown>)?.[p.seatId];
          return Array.isArray(grid)&&grid.length===12&&grid.every(Number.isInteger)?[<div key={p.seatId} className="max-w-xs">{p.name}<GridPreview grid={grid}/></div>]:[];
        });
        return lines.length?<details key={i}><summary>Round {i+1} grids</summary>{lines}</details>:null;
      })}
    </div>
  );
}

function SheetPage({ title, state, gone, onRetry, children }: {
  title: string;
  state: State;
  gone: string;
  onRetry: () => void;
  children: ReactNode;
}) {
  const card = state.status === 'ready' ? state.card : null;
  return (
    <div className="mx-auto max-w-3xl space-y-5">
      <div className="space-y-1">
        <h1 className="text-4xl wrap-anywhere">{title}</h1>
        {card && (
          <p className="text-muted-foreground wrap-anywhere">
            Played with real cards on {new Date(card.endedAt).toLocaleDateString('en-US', { dateStyle: 'medium' })}
            {card.by?.name && `, scored by ${card.by.name}`}.
          </p>
        )}
      </div>
      {state.status === 'loading' && <p role="status">Loading…</p>}
      {state.status === 'gone' && <p role="alert">{gone}</p>}
      {state.status === 'failed' && <Notice kind="problem">{state.text}</Notice>}
      {card && <Sheet sheet={card.sheet} />}
      <div className="flex flex-wrap gap-2">
        {state.status === 'failed' && <Button onClick={onRetry}>Try again</Button>}
        {children}
      </div>
    </div>
  );
}

/** `/scorecard/history/:id`: a hand-scored game in the history of who is signed in. */
export function SavedScorecardRoute() {
  const { id = '' } = useParams();
  const { client, account, settled, signedOut, loginUrl } = useSharedAccount();
  useDocumentTitle('Scorecard');
  const load = async () => {
    const entry = await client!.getHistoryEntry(id);
    return entry.manual && { sheet: entry.manual, endedAt: entry.ended_at, by: entry.recorded_by };
  };
  const [loaded, reload] = useCard(client && account ? `${account.id} ${id}` : null, load, 'not_found');
  const gone = 'This game is not in your history. It may have been deleted, or added to another account.';

  if (signedOut) {
    return (
      <div className="mx-auto max-w-lg space-y-4">
        <h1 className="text-4xl">Scorecard</h1>
        <p>Sign in to see this game.</p>
        <div className="flex flex-wrap gap-2">
          <Button asChild><a href={loginUrl('login')}>Sign in</a></Button>
          <Button variant="outline" asChild><Link to="/scorecard">Scorecards on this device</Link></Button>
        </div>
      </div>
    );
  }

  const state: State = account
    ? loaded
    : settled
      ? { status: 'failed', text: "Accounts can't be reached right now." }
      : { status: 'loading' };
  const mine = state.status === 'ready' && state.card.by?.id === account?.id;
  // The sheet it was saved from, if that is on this device.
  const sheet = mine ? loadGames().find((g) => g.account?.historyId === id) : undefined;
  return (
    <SheetPage title="Scorecard" state={state} gone={gone} onRetry={account ? reload : () => void client?.start()}>
      {client && state.status === 'ready' && (
        <Button onClick={(e) => void shareScorecard(client, id, e.currentTarget)}>
          <Share2 className="h-4 w-4" /> Share
        </Button>
      )}
      {sheet && <Button variant="outline" asChild><Link to={`/scorecard?id=${sheet.id}`}>Change the scores</Link></Button>}
      <Button variant="outline" asChild><a href={HISTORY_URL}>Your game history</a></Button>
    </SheetPage>
  );
}

/** `/scorecard/shared#<token>`: a hand-scored game someone made public. Needs no account and asks for none. */
export function SharedScorecardRoute() {
  // After the #, so that it reaches no server on the way here.
  const token = useLocation().hash.slice(1);
  const [by, setBy] = useState('');
  useDocumentTitle('Shared scorecard');
  useEffect(hideFromSearch, []);
  const load = async () => {
    if (!token) return null;
    const shared = await sharedScorecard(token);
    setBy(shared.shared_by.name);
    return shared.game === 'skyjo' ? { sheet: shared.manual, endedAt: shared.ended_at, by: null } : null;
  };
  const [state, retry] = useCard(token, load, 'share_link_invalid');
  const title =
    state.status === 'gone'
      ? 'This link does not work any more'
      : state.status === 'ready'
        ? `A game shared by ${by}`
        : 'Shared scorecard';
  return (
    <SheetPage
      title={title}
      state={state}
      gone="The person who shared this scorecard may have stopped sharing it, or part of the link is missing. Ask them for a new link."
      onRetry={retry}
    >
      {state.status === 'ready' && (
        <p className="w-full text-muted-foreground">Names of other people are hidden.</p>
      )}
      <Button variant="outline" asChild><Link to="/">See the game</Link></Button>
    </SheetPage>
  );
}
