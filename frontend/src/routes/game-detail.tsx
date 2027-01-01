import type { ReactNode } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { ArrowLeft, Trophy } from 'lucide-react';
import { RoundScorecard } from '@/components/round-scorecard';
import ReplaySection from '@/components/replay-section';
import { Button } from '@/components/ui/button';
import { Notice } from '@/components/ui/notice';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { useGameDetail } from '@/hooks/use-game-detail';
import { formatGameDate } from '@/lib/game-date';

const list = new Intl.ListFormat('en');

function Page({ children }: { children: ReactNode }) {
  return (
    <div className="mx-auto max-w-4xl space-y-4">
      <Link to="/leaderboard" className="link inline-flex min-h-11 items-center gap-1">
        <ArrowLeft className="size-5" aria-hidden /> Leaderboard
      </Link>
      {children}
    </div>
  );
}

/** `/leaderboard/:gameId`: the score sheet of a finished game. */
export default function GameDetailRoute() {
  const { gameId } = useParams<{ gameId: string }>();
  const navigate = useNavigate();
  const { game, replay, loadReplay, loading, replayLoading, error } = useGameDetail(gameId!);
  useDocumentTitle('Score sheet');

  if (loading) return <Page><p role="status">Opening the game…</p></Page>;
  if (error || !game) {
    return (
      <Page>
        <h1 className="text-4xl sm:text-5xl">This game cannot be opened</h1>
        <Notice kind="problem">{error ?? 'Game not found'}</Notice>
      </Page>
    );
  }

  const { players } = game;
  const bots = players.map((p) => (p.is_bot ? { strategy: p.bot_strategy } : null));
  const winners = players.filter((p) => p.is_winner);
  const rounds = game.rounds.map(({ round_number, scores }) => {
    const seats = [...scores].sort((a, b) => a.player_index - b.player_index);
    return {
      roundNumber: round_number - 1,
      roundScores: seats.map((s) => s.adjusted_score),
      rawRoundScores: seats.map((s) => s.raw_score),
      cumulativeScores: seats.map((s) => s.cumulative_score),
      goingOutPlayer: seats.find((s) => s.went_out)?.player_index ?? null,
    };
  });

  return (
    <Page>
      <div className="space-y-2">
        <h1 className="text-4xl sm:text-5xl">Score sheet</h1>
        {winners.length > 0 && (
          <p className="flex items-center gap-2 text-xl font-semibold">
            <Trophy className="size-6 shrink-0" aria-hidden />
            <span>{list.format(winners.map((p) => p.name))} {winners.length > 1 ? 'win' : 'wins'} with {winners[0].final_score} points.</span>
          </p>
        )}
        <p className="flex flex-wrap gap-x-4 text-muted-foreground">
          <span>{formatGameDate(game, { weekday: 'short' })}</span>
          {game.room_code && <span>Room {game.room_code}</span>}
          {game.rules !== 'Standard' && <span>Rules: {game.rules}</span>}
        </p>
      </div>

      <RoundScorecard
        roundHistory={rounds}
        playerNames={players.map((p) => p.name)}
        seatBots={bots}
        currentCumulativeScores={players.map((p) => p.final_score)}
      />

      {!replay && (game.can_replay ? (
        <div className="flex justify-end">
          <Button size="lg" onClick={loadReplay} disabled={replayLoading}>
            {replayLoading ? 'Opening…' : 'Watch the game again'}
          </Button>
        </div>
      ) : (
        <p className="text-muted-foreground">Only the people who played can watch this game again.</p>
      ))}
      {replay && (
        <ReplaySection
          history={replay}
          seats={players.map((p, i) => ({ name: p.name, bot: bots[i] }))}
          onClose={() => navigate('/leaderboard')}
        />
      )}
    </Page>
  );
}
