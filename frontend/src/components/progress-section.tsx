import { Progress } from '@/components/ui/progress';
import { Button } from '@/components/ui/button';

export default function ProgressSection({ running, gamesCompleted, totalGames, onStop }: {
  running: boolean;
  gamesCompleted: number;
  totalGames: number;
  onStop: () => void;
}) {
  const done = `${gamesCompleted.toLocaleString('en')} of ${totalGames.toLocaleString('en')} games played`;
  if (!running) return <p role="status">{done}</p>;
  return (
    <div className="flex flex-wrap items-center gap-3">
      <div className="grow space-y-1">
        <p>{done}</p>
        <Progress aria-label="Games played" value={totalGames > 0 ? (gamesCompleted / totalGames) * 100 : 0} className="h-3" />
      </div>
      <Button variant="outline" onClick={onStop}>Stop</Button>
    </div>
  );
}
