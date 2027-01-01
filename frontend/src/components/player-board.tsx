import SkyjoCard from './skyjo-card';
import { SeatName } from './seat-name';
import type { SeatBot } from '@/lib/bot-names';
import { cn } from '@/lib/utils';
import { computeKnownScore, computeTrueScore, type ReplayState } from '@/lib/replay-engine';
import type { Slot } from '../types';

interface PlayerBoardProps {
  board: Slot[];
  numRows: number;
  numCols: number;
  playerIndex: number;
  strategyName: string;
  /** Who played the seat, when known. */
  seat?: { name: string; bot: SeatBot | null };
  state: ReplayState;
  isRoundEnd: boolean;
  lowestRoundScore: number;
}

export default function PlayerBoard({
  board,
  numRows,
  numCols,
  playerIndex,
  strategyName,
  seat,
  state,
  isRoundEnd,
  lowestRoundScore,
}: PlayerBoardProps) {
  const p = playerIndex;
  const isActive = state.currentPlayer === p;
  const isGoingOut = isRoundEnd && state.goingOutPlayer === p;

  let borderClass = 'border-border';
  if (isActive) {
    borderClass = 'border-turn border-2';
  } else if (isGoingOut && state.roundScores) {
    const roundScore = state.roundScores[p];
    const isSoloLowest =
      roundScore === lowestRoundScore &&
      state.roundScores.filter((s) => s === lowestRoundScore).length === 1;
    const wouldBePenalized = roundScore > 0 && !isSoloLowest;

    if (isSoloLowest) {
      borderClass = 'border-good border-2 bg-good-soft';
    } else if (wouldBePenalized) {
      borderClass = 'border-destructive border-2 bg-destructive/10';
    } else {
      borderClass = 'border-good border-2';
    }
  }

  const known = computeKnownScore(board);
  const true_ = computeTrueScore(board);

  let scoreText: string;
  if (known === true_) {
    scoreText = `Score: ${known}`;
    if (isRoundEnd && state.goingOutPlayer === p && state.roundScores && state.roundScores[p] !== known) {
      scoreText += ` (${state.roundScores[p]})`;
    }
  } else {
    scoreText = `Known: ${known} | True: ${true_}`;
  }

  const isLowestScore = isRoundEnd && state.roundScores && state.roundScores[p] === lowestRoundScore;

  return (
    <div className={cn('rounded-lg border bg-card p-3 transition-colors', borderClass)}>
      <h4 className="text-sm font-medium mb-2">
        {seat ? (
          <SeatName name={seat.name} bot={seat.bot} />
        ) : (
          <>Player {p + 1} <span className="text-muted-foreground">({strategyName})</span></>
        )}
      </h4>

      <div
        className="grid gap-1"
        style={{ gridTemplateColumns: `repeat(${numCols}, 1fr)` }}
      >
        {/* Convert column-major to row-major for display */}
        {Array.from({ length: numRows }, (_, r) =>
          Array.from({ length: numCols }, (_, c) => {
            const idx = c * numRows + r;
            const slot = board[idx];
            return (
              <SkyjoCard
                key={idx}
                slot={slot}
                size="sm"
              />
            );
          })
        ).flat()}
      </div>

      <div className={cn(
        'text-xs mt-2 text-muted-foreground',
        isLowestScore && 'font-bold text-foreground',
      )}>
        {scoreText}
      </div>
    </div>
  );
}
