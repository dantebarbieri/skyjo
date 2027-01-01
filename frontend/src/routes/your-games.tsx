import { Link } from 'react-router-dom';
import { Explanation, Removed } from '@/components/removed';
import { Button } from '@/components/ui/button';
import { Notice } from '@/components/ui/notice';
import { useOwnGames } from '@/hooks/use-own-games';
import { formatGameDate } from '@/lib/game-date';
import { HISTORY_URL } from '@/lib/paths';
import { useSharedAccount } from '@/lib/shared-accounts';
import LeaderboardRoute from '@/routes/leaderboard';
import type { GameSummary } from '@/types';

const list = new Intl.ListFormat('en');

/** `/leaderboard`, which listed the games of everyone. */
export default function YourGamesRoute() {
  return <Removed feature="game_list" page={<LeaderboardRoute />}><YourGames /></Removed>;
}

function YourGames() {
  const { enabled } = useSharedAccount();
  return (
    <div className="space-y-8">
      <Explanation
        title="Your games"
        actions={
          <>
            <Button size="lg" variant={enabled ? 'outline' : 'default'} asChild><Link to="/play">Play</Link></Button>
            {enabled && <Button size="lg" asChild><a href={HISTORY_URL}>Open your history</a></Button>}
          </>
        }
      >
        <p>This page used to list the online games of everyone. Now you have a history of your own, which only you can see.</p>
        <p>Sign in before you play online, and your games are kept there. Links to a score sheet or a replay still work.</p>
      </Explanation>
      <OwnGames />
    </div>
  );
}

/** The history in shared accounts does not have games from before it began, and none of guests. */
function OwnGames() {
  const { games, failed, more } = useOwnGames();
  if (failed) return <div className="mx-auto max-w-lg"><Notice kind="problem">Your older games cannot be loaded now. Try again later.</Notice></div>;
  if (!games.length) return null;
  return (
    <section aria-label="Online games you finished" className="mx-auto max-w-lg space-y-3">
      <div className="space-y-1">
        <h2 className="text-3xl">Online games you finished</h2>
        <p>Also those from before your history began.</p>
      </div>
      <ul className="space-y-2">
        {games.map((game) => (
          <li key={game.id}>
            <Link to={`/leaderboard/${game.id}`} className="group block rounded-lg border bg-card p-4 hover:bg-accent">
              <span className="block font-semibold underline-offset-4 group-hover:underline">{formatGameDate(game)}</span>
              <span className="block break-words">{result(game)}</span>
            </Link>
          </li>
        ))}
      </ul>
      {more && <div className="flex justify-end"><Button variant="outline" onClick={more}>Show more</Button></div>}
    </section>
  );
}

const result = ({ players, your_score }: GameSummary) =>
  `${list.format(players.map(({ name }) => name))}${your_score == null ? '' : `. You had ${your_score} points.`}`;
