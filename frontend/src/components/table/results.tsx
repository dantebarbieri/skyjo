import { useEffect, useRef, type ReactNode } from 'react';
import { Check, Trophy } from 'lucide-react';
import { RoundScorecard } from '@/components/round-scorecard';
import { GameReview } from '@/components/game-review';
import { SeatName } from '@/components/seat-name';
import { cn } from '@/lib/utils';
import type { RoundRecord } from '@/hooks/use-interactive-game';
import type { ActionNeeded, InteractiveGameState } from '@/types';
import { MiniBoard } from './game-table';
import { showing, type TableView } from './view';
import { possessive, tellPenalty } from './words';

const list = new Intl.ListFormat('en');

/** The end of a round or of the game: what it means first, then the numbers, then everyone's cards. */
export function Results({ state, view, you, live, history, ready, children, historyId }: {
  historyId?: string | null;
  state: InteractiveGameState;
  view: TableView;
  you: number | null;
  live?: boolean;
  history: RoundRecord[];
  /** Online: who is ready for the next round. */
  ready?: boolean[] | null;
  /** What to do next. */
  children: ReactNode;
}) {
  const need = state.action_needed as Extract<ActionNeeded, { type: 'RoundOver' | 'GameOver' }>;
  const over = need.type === 'GameOver';
  const totals = over ? need.final_scores : need.cumulative_scores;
  const { round_scores: scores, raw_round_scores: raw, going_out_player: out } = need;
  const names = view.names;
  const title = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    window.scrollTo({ top: 0, behavior: 'instant' });
    title.current?.focus({ preventScroll: true });
  }, []);

  const rows = names.map((_, player) => player);
  if (over) rows.sort((a, b) => totals[a] - totals[b]);
  const place = (player: number) => totals.filter((total) => total < totals[player]).length + 1;
  const penalty = tellPenalty(names, out, raw, scores, you);
  const winners = over ? need.winners : [];
  const best = Math.min(...totals);
  const ahead = rows.filter((player) => totals[player] === best).map((player) => (player === you ? 'you' : names[player]));
  const person = (player: number) => (player === you ? 'You' : names[player]);

  return (
    <div className="gutter mx-auto grid w-full min-w-0 grid-cols-[minmax(0,1fr)] max-w-3xl flex-1 content-start gap-4 pt-4">
      <div className="grid gap-2">
        <h2 ref={title} tabIndex={-1} className="text-4xl outline-none">{over ? 'Game over' : `Round ${view.round} is over`}</h2>
        {over && (
          <p className="flex items-center gap-2 text-xl font-semibold">
            <Trophy className="size-6 shrink-0" aria-hidden />
            <span>{list.format(winners.map(person))} {winners.length > 1 || winners[0] === you ? 'win' : 'wins'} with {best} {best === 1 ? 'point' : 'points'}.</span>
          </p>
        )}
        {penalty && <p>{penalty}</p>}
        {need.end_of_round_clears.length > 0 && (
          <p>
            The last cards completed {need.end_of_round_clears.length > 1 ? 'columns' : 'a column'} of three of a kind, which {need.end_of_round_clears.length > 1 ? 'are' : 'is'} cleared:{' '}
            {list.format(need.end_of_round_clears.map(({ player_index, card_value }) => `${card_value}s for ${player_index === you ? 'you' : names[player_index]}`))}.
          </p>
        )}
        {!over && <p className="text-muted-foreground">{list.format(ahead)} {ahead.length > 1 || ahead[0] === 'you' ? 'are' : 'is'} ahead. The game ends when someone has 100 points or more.</p>}
      </div>

      <table className="w-full rounded-lg bg-card tabular-nums">
        <caption className="sr-only">{over ? 'Final scores' : `Scores after round ${view.round}`}</caption>
        <thead>
          <tr className="border-b text-sm">
            {over && <th scope="col" className="p-2 text-left"><span className="max-[24rem]:sr-only">Place</span></th>}
            <th scope="col" className="p-2 text-left">Player</th>
            {!over && <th scope="col" className="p-2 text-right">This round</th>}
            <th scope="col" className="p-2 text-right">Total</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((player) => (
            <tr key={player} className={cn('border-b last:border-0', winners.includes(player) && 'bg-win-soft')}>
              {over && <td className="p-2">{place(player)}</td>}
              <td className="p-2 any-pointer-coarse:py-3">
                <span className="font-semibold [&_span]:wrap-anywhere"><SeatName name={names[player]} bot={view.bots[player]} live={live} /></span>
                {player === you && ' (you)'}
                {winners.includes(player) && <Trophy className="ml-1 inline size-4" role="img" aria-label="Winner" />}
                {ready?.[player] && <span className="ml-1.5 inline-flex items-center gap-0.5 text-sm text-good"><Check className="size-4" aria-hidden /> Ready</span>}
              </td>
              {!over && <td className={cn('p-2 text-right', scores[player] !== raw[player] && 'font-semibold text-destructive')}>
                {scores[player] !== raw[player] && <span className="text-sm">{raw[player]} doubled: </span>}
                {scores[player]}
              </td>}
              <td className="p-2 text-right text-lg font-bold">{totals[player]}</td>
            </tr>
          ))}
        </tbody>
      </table>

      {over && state.review && <GameReview reports={state.review} names={names} initial={you ?? 0} ownSeat={you} historyId={historyId} />}
      <section aria-label="Everyone's cards">
        <h3 className="mb-2 font-semibold">Everyone's cards</h3>
        <ul className="grid grid-cols-[repeat(auto-fit,minmax(8.5rem,1fr))] gap-2">
          {view.boards.map((board, player) => (
            <li key={player} className="grid justify-items-center gap-1 rounded-lg bg-card p-2">
              <span className="max-w-full text-center leading-tight wrap-anywhere">{player === you ? 'You' : names[player]}{player === out && <b className="text-sm text-last"> went out</b>}</span>
              <MiniBoard view={view} player={player} width={28} />
              <span className="sr-only">{possessive(names[player])} cards add up to {showing(board)}.</span>
            </li>
          ))}
        </ul>
      </section>
      {history.length > 1 && (
        <section aria-label="All rounds">
          <h3 className="mb-2 font-semibold">All rounds</h3>
          <RoundScorecard roundHistory={history} playerNames={names} seatBots={view.bots} live={live} currentCumulativeScores={totals} />
        </section>
      )}
      <div className="sticky bottom-0 z-20 -mx-4 mt-auto flex flex-wrap items-center justify-end gap-2 border-t bg-background px-4 pt-3 pb-[max(0.75rem,var(--inset-bottom))]">
        {children}
      </div>
    </div>
  );
}
