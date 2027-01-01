import { useState, useCallback, useMemo, useRef, useEffect } from 'react';
import { Link, useLocation, useNavigate } from 'react-router-dom';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { Notice } from '@/components/ui/notice';
import { useDocumentTitle } from '@/hooks/use-document-title';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { GameBar, LeaveGame } from '@/components/table/game-bar';
import { GameTable } from '@/components/table/game-table';
import { Results } from '@/components/table/results';
import { viewOfGame } from '@/components/table/view';
import { RoundScorecard } from '@/components/round-scorecard';
import { GameSetup } from '@/components/game-setup';
import { useWasmContext } from '@/contexts/wasm-context';
import { useInteractiveGame } from '@/hooks/use-interactive-game';
import { useBotTurns } from '@/hooks/use-bot-turns';
import { useLocalHistory } from '@/hooks/use-local-history';
import { seatBot } from '@/lib/bot-names';
import type { BotSpeed } from '@/types';
import { BOT_SPEED_LABELS } from '@/types';
import { useGameScreen } from '@/lib/game-screen';

/** A file is opened from further down the page than its answer is shown. */
const showProblem = (el: HTMLDivElement | null) => el?.scrollIntoView?.({ block: 'center' });

/** How long a bot that starts a round waits, to let people read who starts. */
const STARTER_MS = 1600;

const BOT_SPEED_STORAGE_KEY = 'skyjo-bot-speed';

function loadBotSpeed(): BotSpeed {
  try {
    const v = localStorage.getItem(BOT_SPEED_STORAGE_KEY);
    if (v === 'slow' || v === 'normal' || v === 'fast' || v === 'instant') return v;
  } catch { /* ignore */ }
  return 'normal';
}

export default function PlayRoute() {
  useDocumentTitle('Play');
  const wasm = useWasmContext();
  const game = useInteractiveGame();
  const [botSpeed, setBotSpeed] = useState<BotSpeed>(loadBotSpeed);
  const history = useLocalHistory();
  const submittedRef = useRef<string | null>(null);
  const { phase, clientGameId, localSubmission } = game;
  const submitHistory = history.submit;

  // Queue a finished game for history once, in the background.
  useEffect(() => {
    if (phase !== 'game_over' || !clientGameId || submittedRef.current === clientGameId) return;
    if (submitHistory(localSubmission())) submittedRef.current = clientGameId;
  }, [phase, clientGameId, localSubmission, submitHistory]);

  // "Continue your game" on the home page goes straight to the table.
  const navigate = useNavigate();
  const resume = (useLocation().state as { resume?: boolean } | null)?.resume ?? false;
  const resumeGame = game.resumeGame;
  useEffect(() => {
    if (!resume) return;
    resumeGame();
    navigate('.', { replace: true, state: null });
  }, [resume, resumeGame, navigate]);

  const { gameState, playerTypes, startingPlayerIndex: starter, pendingClearColumns, showStartingPlayer, dismissStartingPlayer } = game;
  const hasBots = playerTypes.some((t) => t !== 'Human');

  const handleBotSpeedChange = useCallback((value: string) => {
    const speed = value as BotSpeed;
    setBotSpeed(speed);
    try { localStorage.setItem(BOT_SPEED_STORAGE_KEY, speed); } catch { /* ignore */ }
  }, []);

  // A bot that starts waits until the player could read that it does.
  const waitForStarter = starter !== null && playerTypes[starter] !== 'Human' && botSpeed !== 'instant';
  useEffect(() => {
    if (!showStartingPlayer) return;
    if (!waitForStarter) {
      dismissStartingPlayer();
      return;
    }
    const timer = setTimeout(dismissStartingPlayer, STARTER_MS);
    return () => clearTimeout(timer);
  }, [showStartingPlayer, waitForStarter, dismissStartingPlayer]);

  // Auto-play bot turns
  useBotTurns({
    gameState,
    phase: game.phase,
    playerTypes,
    botSpeed,
    applyBotTurn: game.applyBotTurn,
    continueToNextRound: game.continueToNextRound,
    showStartingPlayer,
    pendingColumnClear: pendingClearColumns !== null,
  });

  const view = useMemo(
    () => gameState && viewOfGame(gameState, { bots: playerTypes.map(seatBot), starter, clearing: pendingClearColumns }),
    [gameState, playerTypes, starter, pendingClearColumns],
  );
  const people = playerTypes.flatMap((type, seat) => (type === 'Human' ? [seat] : []));
  const you = people.length === 1 ? people[0] : null;
  // Several people pass the device around: whoever plays next has their cards in front.
  const [near, setNear] = useState(0);
  const front = you ?? (view && people.includes(view.active) ? view.active : people.includes(near) ? near : people[0] ?? 0);
  if (front !== near) setNear(front);

  useGameScreen(game.phase !== 'setup' && view !== null);

  if (game.phase === 'setup' || !view || !gameState) {
    return (
      <div className="mx-auto max-w-xl space-y-5">
        <h1 className="text-4xl sm:text-5xl">Play on this device</h1>
        {game.error && <Notice kind="problem" ref={showProblem}>{game.error}</Notice>}
        {!game.error && game.savedGameTooOld && (
          <Notice>The game kept in this browser is from an older version of Skyjo and cannot be opened. You can start a new one.</Notice>
        )}
        <GameSetup
          rules={wasm.rules}
          strategies={wasm.strategies}
          onStart={game.createGame}
          hasSavedGame={game.hasSavedGame}
          onResume={game.resumeGame}
          onImport={game.importGame}
          lastConfig={game.lastConfig}
        />
      </div>
    );
  }

  const saveFile = () => {
    const json = game.exportGame();
    if (!json) return;
    const url = URL.createObjectURL(new Blob([json], { type: 'application/json' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = `skyjo-save-${Date.now()}.json`;
    a.click();
    URL.revokeObjectURL(url);
  };
  const over = game.phase === 'game_over';
  const replayUrl = game.clientGameId ? history.saved[game.clientGameId] : undefined;

  return (
    <>
      <GameBar
        title={over ? 'Skyjo' : `Round ${view.round}`}
        scores={
          <RoundScorecard
            roundHistory={game.roundHistory}
            playerNames={view.names}
            seatBots={view.bots}
            currentCumulativeScores={gameState.cumulative_scores}
          />
        }
      >
        {hasBots && (
          <Field label="Bot speed">{(control) => (
            <Select value={botSpeed} onValueChange={handleBotSpeedChange}>
              <SelectTrigger {...control} className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(Object.entries(BOT_SPEED_LABELS) as [BotSpeed, string][]).map(([key, label]) => (
                  <SelectItem key={key} value={key}>{label}</SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}</Field>
        )}
        <Button variant="outline" className="w-full" onClick={saveFile}>Save to a file</Button>
        {!over && (
          <LeaveGame label="End this game" title="End this game?" confirm="End the game" onLeave={game.resetGame}>
            It is not finished and will be gone. To go on with it later, just go to another page: it is saved in this
            browser.
          </LeaveGame>
        )}
      </GameBar>

      {game.phase === 'round_over' || over ? (
        <Results key={game.phase + view.round} state={gameState} view={view} you={you} history={game.roundHistory} historyId={replayUrl?.match(/replay\/([\da-f-]+)$/i)?.[1]}>
          {over ? (
            <>
              {replayUrl && <Link to={replayUrl} className="mr-auto inline-flex min-h-11 items-center link">Saved to your history</Link>}
              <Button size="lg" onClick={game.resetGame}>Play again</Button>
            </>
          ) : (
            <Button size="lg" onClick={game.continueToNextRound}>Next round</Button>
          )}
        </Results>
      ) : (
        <GameTable
          view={view}
          near={front}
          you={you}
          action={game.lastAction}
          onAction={playerTypes[view.active] === 'Human' ? game.applyAction : undefined}
          notice={game.error}
        />
      )}
    </>
  );
}
