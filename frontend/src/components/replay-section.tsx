import { useRef, useEffect, useMemo } from 'react';
import { GameReview } from './game-review';
import { historyReviews } from '@/lib/review';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
import { useReplay } from '@/hooks/use-replay';
import ReplayControls from './replay-controls';
import PlayerBoard from './player-board';
import PileDisplay from './pile-display';
import type { SeatBot } from '@/lib/bot-names';
import type { GameHistory } from '../types';

interface ReplaySectionProps {
  history: GameHistory;
  gameNumber?: number;
  /** Who played, when known; simulated games only have strategies. */
  seats?: { name: string; bot: SeatBot | null }[];
  onClose: () => void;
}

export default function ReplaySection({ history, gameNumber, seats, onClose }: ReplaySectionProps) {
  const replay = useReplay(history);
  const reports = useMemo(() => historyReviews(history, replay.steps, replay.roundStarts), [history, replay.steps, replay.roundStarts]);
  const sectionRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    sectionRef.current?.scrollIntoView();
  }, [history]);

  const { step } = replay;
  const { state } = step;

  const isRoundEnd = state.roundScores !== null;
  let lowestRoundScore = Infinity;
  if (isRoundEnd && state.roundScores) {
    lowestRoundScore = Math.min(...state.roundScores);
  }

  return (
    <Card ref={sectionRef}>
      <CardHeader>
        <div className="flex items-center justify-between">
          <CardTitle>Game Replay{gameNumber != null ? ` — #${gameNumber + 1} (Seed ${history.seed})` : ` — Seed ${history.seed}`}</CardTitle>
          <Button variant="ghost" size="sm" onClick={onClose}>Close</Button>
        </div>
      </CardHeader>
      <CardContent className="space-y-4">
        <ReplayControls
          currentStep={replay.currentStep}
          totalSteps={replay.totalSteps}
          playing={replay.playing}
          speed={replay.speed}
          pauseBetweenRounds={replay.pauseBetweenRounds}
          roundStarts={replay.roundStarts}
          history={history}
          activeRound={step.roundIndex}
          onPrev={replay.prev}
          onNext={replay.next}
          onToggleAutoplay={replay.toggleAutoplay}
          onSetSpeed={replay.setSpeed}
          onSetPauseBetweenRounds={replay.setPauseBetweenRounds}
          onJumpToRound={replay.jumpToRound}
          onSkipToRoundStart={replay.skipToRoundStart}
          onSkipToRoundEnd={replay.skipToRoundEnd}
        />

        <Collapsible>
          <CollapsibleTrigger className="text-sm text-muted-foreground hover:text-foreground transition-colors">
            Legend...
          </CollapsibleTrigger>
          <CollapsibleContent className="mt-2">
            <div className="flex gap-4 flex-wrap text-xs text-muted-foreground">
              <span><span className="inline-block w-3 h-3 rounded border-2 border-turn mr-1 align-middle" /> Active player</span>
              <span><span className="inline-block w-3 h-3 rounded border-2 border-good bg-good-soft mr-1 align-middle" /> Went out — solo lowest</span>
              <span><span className="inline-block w-3 h-3 rounded border-2 border-destructive bg-destructive/10 mr-1 align-middle" /> Went out — penalized</span>
              <span><span className="inline-block w-3 h-3 rounded border-2 border-good mr-1 align-middle" /> Went out — safe</span>
              <span><strong>Bold</strong> = lowest round score</span>
            </div>
          </CollapsibleContent>
        </Collapsible>

        {/* Step header */}
        <div>
          <h3 className="text-base font-semibold">
            Round {step.roundIndex + 1} — {step.stepLabel}
          </h3>
          <p className="text-sm text-muted-foreground">{state.description}</p>
        </div>

        {/* Piles */}
        <PileDisplay state={state} />

        {/* Player boards */}
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 gap-3">
          {state.boards.map((board, p) => (
            <PlayerBoard
              key={p}
              board={board}
              numRows={state.numRows}
              numCols={state.numCols}
              playerIndex={p}
              strategyName={history.strategy_names[p]}
              seat={seats?.[p]}
              state={state}
              isRoundEnd={isRoundEnd}
              lowestRoundScore={lowestRoundScore}
            />
          ))}
        </div>
        {reports && <GameReview reports={reports} names={seats?.map(s => s.name) ?? history.strategy_names} initial={0} />}
      </CardContent>
    </Card>
  );
}
