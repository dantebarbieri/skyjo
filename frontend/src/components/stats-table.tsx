import { botTypeLabel } from '@/lib/bot-names';
import { cn } from '@/lib/utils';
import type { ProgressStats } from '../types';

/** How the bots did, the best first. */
export default function StatsTable({ stats, strategyNames }: { stats: ProgressStats; strategyNames: string[] }) {
  const { win_rate_per_player: won, avg_score_per_player: score } = stats;
  const order = Array.from({ length: stats.num_players }, (_, i) => i).sort((a, b) => won[b] - won[a] || score[a] - score[b]);
  const nameOf = (i: number) => {
    const name = botTypeLabel(strategyNames[i] ?? '');
    const same = strategyNames.filter((other) => other === strategyNames[i]).length > 1;
    return same ? `${name}, bot ${i + 1}` : name;
  };
  return (
    <div className="space-y-2">
      <table className="w-full rounded-lg bg-card tabular-nums">
        <caption className="sr-only">Results</caption>
        <thead>
          <tr className="border-b text-sm">
            <th scope="col" className="p-2 text-left">Bot</th>
            <th scope="col" className="p-2 text-right">Games won</th>
            <th scope="col" className="p-2 text-right">Usual score</th>
          </tr>
        </thead>
        <tbody>
          {order.map((i, place) => (
            <tr key={i} className={cn('border-b last:border-0', place === 0 && 'bg-win-soft font-semibold')}>
              <th scope="row" className="p-2 text-left font-[inherit]">{nameOf(i)}</th>
              <td className="p-2 text-right">{Math.round(won[i] * 100)}%</td>
              <td className="p-2 text-right">{Math.round(score[i])}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="text-muted-foreground">
        A game took {stats.avg_rounds_per_game.toFixed(1)} rounds on average. Several bots can win the same game.
      </p>
    </div>
  );
}
