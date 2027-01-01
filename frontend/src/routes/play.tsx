import { useState, useCallback, useMemo, useRef, useEffect } from 'react';
import { Link, useLocation, useNavigate } from 'react-router-dom';
import { Card, CardContent } from '@/components/ui/card';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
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
import { BotBadge } from '@/components/bot-badge';
import { useWasmContext } from '@/contexts/wasm-context';
import { useInteractiveGame } from '@/hooks/use-interactive-game';
import { useBotTurns } from '@/hooks/use-bot-turns';
import { useLocalHistory } from '@/hooks/use-local-history';
import { assignNames, seatBot, typedNames } from '@/lib/bot-names';
import type {
  PlayConfig,
  PlayerType,
  BotSpeed,
} from '@/types';
import { BOT_SPEED_LABELS } from '@/types';
import { useGameScreen } from '@/lib/game-screen';
import { API } from '@/lib/paths';

// --- Game Setup ---

function GameSetup({
  rules,
  strategies,
  onStart,
  hasSavedGame,
  onResume,
  onImport,
  lastConfig,
}: {
  rules: string[];
  strategies: string[];
  onStart: (config: PlayConfig) => void;
  hasSavedGame: boolean;
  onResume: () => void;
  onImport: (json: string) => void;
  lastConfig: PlayConfig | null;
}) {
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [numPlayers, setNumPlayers] = useState(() => lastConfig?.num_players ?? 2);
  const [playerNames, setPlayerNames] = useState<string[]>(() => {
    if (!lastConfig) return ['', ''];
    return typedNames(lastConfig.player_names, lastConfig.player_types);
  });
  const [playerTypes, setPlayerTypes] = useState<PlayerType[]>(
    () => lastConfig?.player_types ?? ['Human', strategies.includes('Greedy') ? 'Bot:Greedy' : 'Human']
  );
  const [selectedRules, setSelectedRules] = useState(
    () => lastConfig?.rules ?? 'Standard'
  );
  const [seed, setSeed] = useState(() => Math.floor(Math.random() * 1000000));
  const [savedGens, setSavedGens] = useState<{ name: string; generation: number; lineage_hash: string; best_fitness: number }[]>([]);

  // Fetch saved genetic generations for the generation picker
  useEffect(() => {
    if (!strategies.includes('Genetic')) return;
    fetch(`${API}/genetic/saved`)
      .then(res => res.ok ? res.json() : [])
      .then(data => setSavedGens(data.map((sg: { name: string; generation: number; lineage_hash: string; best_fitness: number }) => ({
        name: sg.name, generation: sg.generation, lineage_hash: sg.lineage_hash, best_fitness: sg.best_fitness,
      }))))
      .catch(() => {});
  }, [strategies]);

  // Build dropdown options: "Human" + "Bot - <Strategy>" for each strategy
  const typeOptions: { value: PlayerType; label: string }[] = [
    { value: 'Human', label: 'Human' },
    ...strategies.map((s) => ({
      value: `Bot:${s}` as PlayerType,
      label: `Bot - ${s}`,
    })),
  ];

  const handleNumPlayersChange = useCallback((value: string) => {
    const n = parseInt(value);
    setNumPlayers(n);
    setPlayerNames((prev) => {
      const next = [...prev];
      while (next.length < n) next.push('');
      return next.slice(0, n);
    });
    setPlayerTypes((prev) => {
      const next = [...prev];
      while (next.length < n) next.push('Human');
      return next.slice(0, n);
    });
  }, []);

  const handleNameChange = useCallback((index: number, name: string) => {
    setPlayerNames((prev) => {
      const next = [...prev];
      next[index] = name;
      return next;
    });
  }, []);

  const handleTypeChange = useCallback((index: number, type: PlayerType) => {
    setPlayerTypes((prev) => {
      const next = [...prev];
      next[index] = type;
      return next;
    });
  }, []);

  const seatNames = useMemo(
    () => assignNames(playerNames, playerTypes),
    [playerNames, playerTypes]
  );

  const handleStart = useCallback(() => {
    onStart({
      num_players: numPlayers,
      player_names: seatNames,
      player_types: playerTypes.slice(0, numPlayers),
      rules: selectedRules,
      seed,
    });
  }, [numPlayers, seatNames, playerTypes, selectedRules, seed, onStart]);

  return (
    <Card>
      <CardContent className="space-y-4">
        <h2 className="text-3xl">Game Setup</h2>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
          <Field label="Number of Players">{(control) => (
            <Select value={String(numPlayers)} onValueChange={handleNumPlayersChange}>
              <SelectTrigger className="w-full" {...control}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {[2, 3, 4, 5, 6, 7, 8].map((n) => (
                  <SelectItem key={n} value={String(n)}>
                    {n} Players
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}</Field>

          <Field label="Rules">{(control) => (
            <Select value={selectedRules} onValueChange={setSelectedRules}>
              <SelectTrigger className="w-full" {...control}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {rules.map((r) => (
                  <SelectItem key={r} value={r}>
                    {r}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}</Field>
        </div>

        <div className="space-y-2">
          <h3 className="font-semibold">Players</h3>
          <div className="space-y-2">
            {Array.from({ length: numPlayers }, (_, i) => (
              <div key={i} className="flex flex-col sm:flex-row gap-2">
                <div className="flex flex-wrap sm:flex-nowrap gap-2 items-center">
                  <span className="text-sm text-muted-foreground w-6 shrink-0">{i + 1}.</span>
                  <Select
                    value={playerTypes[i] || 'Human'}
                    onValueChange={(v) => handleTypeChange(i, v as PlayerType)}
                  >
                    <SelectTrigger className="w-44 grow sm:grow-0" aria-label={`Who plays seat ${i + 1}`}>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {typeOptions.map((opt) => (
                        <SelectItem key={opt.value} value={opt.value}>
                          {opt.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  {/* Generation picker for Genetic bots */}
                  {playerTypes[i]?.startsWith('Bot:Genetic') && (
                    <Select
                      value={playerTypes[i] === 'Bot:Genetic' ? '__latest__' : playerTypes[i]?.slice(12) || '__latest__'}
                      onValueChange={(v) => handleTypeChange(i, v === '__latest__' ? 'Bot:Genetic' : `Bot:Genetic:${v}` as PlayerType)}
                    >
                      <SelectTrigger className="w-32 sm:w-40" aria-label={`Generation for seat ${i + 1}`}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="__latest__">Latest</SelectItem>
                        {(() => {
                          const hasMultipleLineages = new Set(savedGens.map(g => g.lineage_hash)).size > 1;
                          return savedGens.map((sg) => (
                            <SelectItem key={sg.name} value={sg.name}>
                              <span>{sg.name}</span>
                              {hasMultipleLineages && sg.lineage_hash && (
                                <span className="ml-1 font-mono text-muted-foreground">{sg.lineage_hash.slice(0, 4)}</span>
                              )}
                              <span className="ml-1 text-muted-foreground">({sg.best_fitness.toFixed(0)})</span>
                            </SelectItem>
                          ));
                        })()}
                      </SelectContent>
                    </Select>
                  )}
                </div>
                <div className="flex flex-wrap sm:flex-nowrap gap-2 items-center sm:flex-1 min-w-0 pl-8 sm:pl-0">
                  <Input
                    placeholder={seatNames[i]}
                    aria-label={`Name for player ${i + 1}`}
                    value={playerNames[i] || ''}
                    onChange={(e) => handleNameChange(i, e.target.value)}
                    className="min-w-0"
                  />
                  {playerTypes[i] !== 'Human' && (
                    <BotBadge name={seatNames[i]} strategy={playerTypes[i].slice(4)} />
                  )}
                  {playerTypes[i] !== 'Human' && (
                    <Link
                      to={`/rules/strategies/${playerTypes[i]?.slice(4) || ''}`}
                      className="grid size-11 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-accent"
                      title={`View ${playerTypes[i]?.slice(4) || ''} strategy guide`}
                    >
                      <svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/></svg>
                    </Link>
                  )}
                </div>
              </div>
            ))}
          </div>
        </div>

        <Field label="Seed" hint="The same number deals the same cards.">{(control) => (
          <div className="flex flex-wrap gap-2">
            <Input
              {...control}
              type="number"
              value={seed}
              onChange={(e) => setSeed(parseInt(e.target.value) || 0)}
              className="w-28 sm:w-40"
            />
            <Button
              variant="outline"
              size="sm"
              onClick={() => setSeed(Math.floor(Math.random() * 1000000))}
            >
              Random
            </Button>
          </div>
        )}</Field>

        {hasSavedGame && (
          <Button onClick={onResume} size="lg" className="w-full">
            Resume Saved Game
          </Button>
        )}

        <Button onClick={handleStart} variant={hasSavedGame ? 'secondary' : 'default'} size="lg" className="w-full">
          Start New Game
        </Button>

        <Button variant="outline" className="w-full" asChild>
          <Link to="/play/online">Play Online</Link>
        </Button>

        <div className="flex justify-center pt-2">
          <Button
            variant="ghost"
            size="sm"
            className="text-muted-foreground"
            onClick={() => fileInputRef.current?.click()}
          >
            Import Game
          </Button>
          <input
            ref={fileInputRef}
            type="file"
            accept=".json"
            className="hidden"
            onChange={(e) => {
              const file = e.target.files?.[0];
              if (!file) return;
              const reader = new FileReader();
              reader.onload = () => {
                if (typeof reader.result === 'string') {
                  onImport(reader.result);
                }
              };
              reader.readAsText(file);
              e.target.value = '';
            }}
          />
        </div>
      </CardContent>
    </Card>
  );
}

// --- Main Play Route ---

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
      <>
        <h1 className="text-4xl mb-6">Play Skyjo</h1>
        {game.error && <Notice kind="problem" className="mb-4">{game.error}</Notice>}
        <GameSetup
          rules={wasm.rules}
          strategies={wasm.strategies}
          onStart={game.createGame}
          hasSavedGame={game.hasSavedGame}
          onResume={game.resumeGame}
          onImport={game.importGame}
          lastConfig={game.lastConfig}
        />
      </>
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
        <Results key={game.phase + view.round} state={gameState} view={view} you={you} history={game.roundHistory}>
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
