import { useEffect, useState } from 'react';
import { useSharedAccount } from '@/lib/shared-accounts';
import type { InteractiveGameState } from '@/types';

type Reviews = NonNullable<InteractiveGameState['review']>;

export function GameReview({ reports, names, initial, ownSeat, historyId }: {
  reports: Reviews; names: string[]; initial: number; ownSeat?: number | null; historyId?: string | null;
}) {
  const [seat, setSeat] = useState(initial);
  const [all, setAll] = useState(false);
  const { account, client } = useSharedAccount();
  // Only the verified seat may contribute to the caller's private history.
  // Changing the seat selector never changes the payload.
  const own = ownSeat == null ? undefined : reports[ownSeat];
  useEffect(() => {
    if (!client || account?.kind !== 'full' || !own?.estimate || !own.choices.length ||
        !historyId || !/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(historyId)) return;
    const [rating, lower, upper] = own.estimate;
    void client.api(`/v1/me/reviews/skyjo/${historyId}`, {
      method: 'PUT', body: JSON.stringify({ seat: ownSeat, version: 'skyjo-1', decisions: own.choices.length, rating, lower, upper }),
    }).catch(() => {});
  }, [account?.kind, client, historyId, own, ownSeat]);

  const report = reports[seat];
  if (!report) return null;
  const { choices, draws, luck, estimate } = report;
  const eligible = choices.filter(c => c.grandmaster);
  const matched = eligible.filter(c => c.grandmaster?.matched).length;
  const sorted = [...choices].sort((a, b) => a.advantage - b.advantage);
  const highlights = [...new Set([sorted.at(-1), sorted[0]])].filter(c => c !== undefined);
  return (
    <section aria-label="Game review" className="grid min-w-0 grid-cols-1 gap-3 rounded-lg border bg-card p-3 wrap-anywhere sm:p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-2xl">Game review</h2>
        <select className="min-h-11 min-w-0 max-w-full rounded border bg-background px-2" aria-label="Review player" value={seat}
          onChange={e => { setSeat(Number(e.target.value)); setAll(false); }}>
          {names.map((name, i) => <option key={i} value={i}>{name} · Seat {i + 1}</option>)}
        </select>
      </div>
      <div>
        <p className="font-semibold">{estimate ? `About ${estimate[0]} Elo this game (${estimate[1]}–${estimate[2]})` : 'Too little comparable play to estimate Elo'}</p>
        <p>{choices.length} decisions · {choices.filter(c => c.agrees).length} matched the Statistician’s immediate value. Official ratings stay unchanged.</p>
      </div>
      {eligible.length > 0 && <div>
        <p><strong>Grandmaster agreement: {Math.round(100 * matched / eligible.length)}%</strong> ({matched} of {eligible.length} eligible decisions matched)</p>
        <p>Matches require the same move and position. A different choice alone doesn’t mean you made a mistake.</p>
      </div>}
      <p><strong>Draw luck:</strong> {draws ? `${Math.abs(luck).toFixed(1)} points ${luck >= 0 ? 'better' : 'worse'} than expected across ${draws} blind draws, assuming the best immediate play each time.` : 'No blind draws to compare.'}</p>
      <ol tabIndex={all ? 0 : undefined} className={all ? 'grid max-h-96 gap-3 overflow-y-auto' : 'grid gap-3'}>
        {(all ? choices : highlights).map((c, i) => (
          <li className="border-t pt-2" key={i}>
            <p className="text-sm text-muted-foreground">Round {c.round} · Turn {c.turn}</p>
            <p className="font-semibold">{c.played}</p>
            {c.grandmaster && <p>Grandmaster would play: {c.grandmaster.play} · {c.grandmaster.matched ? 'Match' : 'Different'}</p>}
            <p>{Math.abs(c.advantage) < 0.05 ? 'About equal to' : `${Math.abs(c.advantage).toFixed(1)} expected points ${c.advantage > 0 ? 'better' : 'worse'} than`}: {c.alternative}.</p>
          </li>
        ))}
      </ol>
      {choices.length > highlights.length && <button type="button" className="min-h-11 min-w-0 max-w-full text-left whitespace-normal underline underline-offset-4" onClick={() => setAll(!all)}>{all ? 'Show highlights' : `See all ${choices.length} decisions`}</button>}
      <details className="text-sm">
        <summary className="min-h-11 cursor-pointer py-3">How to read the review</summary>
        <p>Lower scores win. Each choice faces its best other legal option using visible cards and the odds of unseen values. Draws assume the best placement. Column clears count; future turns, doubling risk and denying cards to rivals can change the best play. Opening flips, undone draws and forced or equivalent choices are skipped.</p>
        <p className="mt-2">Luck covers the opportunity from blind draws only. Elo compares immediate points missed and agreement with Statistician against 1,050 bot games. At least 24 decisions and a common bot pattern are required. The range reflects bot variation; accuracy for humans is unknown. Automatic moves count for the seat.</p>
      </details>
    </section>
  );
}
