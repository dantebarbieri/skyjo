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
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
} from '@/components/ui/dialog';
import { ActionButtons } from '@/components/action-buttons';
import SkyjoCard from '@/components/skyjo-card';
import { RoundScorecard } from '@/components/round-scorecard';
import { BotBadge } from '@/components/bot-badge';
import { SeatName } from '@/components/seat-name';
import { useWasmContext } from '@/contexts/wasm-context';
import { useInteractiveGame } from '@/hooks/use-interactive-game';
import type { PendingColumnClear } from '@/hooks/use-interactive-game';
import { useBotTurns } from '@/hooks/use-bot-turns';
import { useLocalHistory } from '@/hooks/use-local-history';
import { assignNames, seatBot, typedNames } from '@/lib/bot-names';
import { cn } from '@/lib/utils';
import { toSlot, getPlayerName, computeVisibleScore } from '@/lib/game-helpers';
import { getCardColorGroup, COLUMN_CLEAR_COLORS } from '@/lib/card-styles';
import { useResponsiveCardSize } from '@/hooks/use-responsive-card-size';
import type {
  PlayConfig,
  PlayerType,
  BotSpeed,
  InteractiveGameState,
  ActionNeeded,
  PlayerAction,
} from '@/types';
import { BOT_SPEED_LABELS } from '@/types';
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

// --- Interactive Board ---

function PlayBoard({
  state,
  onAction,
  playerTypes,
  pendingClearColumns,
}: {
  state: InteractiveGameState;
  onAction: (action: PlayerAction) => void;
  playerTypes: PlayerType[];
  pendingClearColumns: PendingColumnClear[] | null;
}) {
  const { action_needed, boards, num_rows, num_cols, current_player } = state;
  const [wantsFlip, setWantsFlip] = useState(false);
  const cardSizes = useResponsiveCardSize();
  const activeBoardRef = useRef<HTMLDivElement>(null);

  // Get the player whose turn it is for initial flips
  const activePlayer = action_needed.type === 'ChooseInitialFlips'
    ? action_needed.player
    : current_player;

  // Auto-scroll to active player's board on mobile
  useEffect(() => {
    if (window.innerWidth < 640 && activeBoardRef.current) {
      activeBoardRef.current.scrollIntoView({ block: 'nearest' });
    }
  }, [activePlayer]);

  // Disable all UI interactions when it's a bot's turn
  const isBotTurn = playerTypes[activePlayer] !== 'Human';

  const handleCardClick = useCallback(
    (playerIndex: number, position: number) => {
      if (isBotTurn) return;
      if (action_needed.type === 'ChooseInitialFlips') {
        // Only the flip player can click during initial flips
        if (playerIndex !== action_needed.player) return;
        const slot = boards[playerIndex][position];
        if (slot === 'Hidden') {
          onAction({ type: 'InitialFlip', position });
        }
        return;
      }

      if (playerIndex !== current_player) return;

      switch (action_needed.type) {
        case 'ChooseDeckDrawAction': {
          if (wantsFlip) {
            const slot = boards[current_player][position];
            if (slot === 'Hidden') {
              onAction({ type: 'DiscardAndFlip', position });
              setWantsFlip(false);
            }
          } else {
            const slot = boards[current_player][position];
            if (slot !== 'Cleared') {
              onAction({ type: 'KeepDeckDraw', position });
            }
          }
          break;
        }
        case 'ChooseDiscardDrawPlacement': {
          const slot = boards[current_player][position];
          if (slot !== 'Cleared') {
            onAction({ type: 'PlaceDiscardDraw', position });
          }
          break;
        }
      }
    },
    [action_needed, current_player, boards, wantsFlip, onAction, isBotTurn]
  );

  const handleDrawDeck = useCallback(() => {
    if (isBotTurn) return;
    if (action_needed.type === 'ChooseDraw') {
      onAction({ type: 'DrawFromDeck' });
    }
  }, [action_needed, onAction, isBotTurn]);

  const handleDrawDiscard = useCallback(
    (pileIndex: number) => {
      if (isBotTurn) return;
      if (action_needed.type === 'ChooseDraw') {
        onAction({ type: 'DrawFromDiscard', pile_index: pileIndex });
      }
    },
    [action_needed, onAction, isBotTurn]
  );

  const handleToggleFlipMode = useCallback(() => {
    if (isBotTurn) return;
    setWantsFlip((prev) => !prev);
  }, [isBotTurn]);

  // Determine what's interactive (never interactive during bot turns)
  const isChooseDraw = !isBotTurn && action_needed.type === 'ChooseDraw';
  const isDeckDrawAction = !isBotTurn && action_needed.type === 'ChooseDeckDrawAction';
  const isDiscardPlacement = !isBotTurn && action_needed.type === 'ChooseDiscardDrawPlacement';
  const isInitialFlips = !isBotTurn && action_needed.type === 'ChooseInitialFlips';

  // Whether the game is in a draw/play phase (for stable layout, regardless of bot turn)
  const isPlayPhase = action_needed.type === 'ChooseDraw'
    || action_needed.type === 'ChooseDeckDrawAction'
    || action_needed.type === 'ChooseDiscardDrawPlacement';
  const hasDrawnCard = (action_needed.type === 'ChooseDeckDrawAction' && action_needed.drawn_card != null)
    || action_needed.type === 'ChooseDiscardDrawPlacement';

  // Prompt message
  let prompt = '';
  if (isBotTurn) {
    prompt = `${getPlayerName(state, activePlayer)} is thinking...`;
  } else if (isInitialFlips) {
    const remaining = action_needed.count;
    prompt = `Click ${remaining} hidden card${remaining !== 1 ? 's' : ''} to flip`;
  } else if (isChooseDraw) {
    prompt = 'Draw from the deck or discard pile';
  } else if (isDeckDrawAction) {
    const card = action_needed.drawn_card;
    prompt = wantsFlip
      ? `Click a hidden card to flip (discarding the ${card})`
      : `Click a card to replace with your ${card}, or discard & flip instead`;
  } else if (isDiscardPlacement) {
    const card = action_needed.drawn_card;
    prompt = `Click a card to replace with your ${card}`;
  }

  // Which cards are clickable on a given player's board
  const getCardInteractive = (playerIdx: number, pos: number): boolean => {
    if (pendingClearColumns) return false;
    if (isBotTurn) return false;
    if (isInitialFlips) {
      if (playerIdx !== action_needed.player) return false;
      return boards[playerIdx][pos] === 'Hidden';
    }
    if (playerIdx !== current_player) return false;
    const slot = boards[playerIdx][pos];
    if (isDeckDrawAction && wantsFlip) return slot === 'Hidden';
    if (isDeckDrawAction && !wantsFlip) return slot !== 'Cleared';
    if (isDiscardPlacement) return slot !== 'Cleared';
    return false;
  };

  const hasGoneOut = state.going_out_player !== null;

  return (
    <div className="space-y-4">
      {/* Info / going-out banner — always present to avoid layout shift */}
      <div
        className={cn(
          'rounded-lg border p-3 text-center transition-all duration-300',
          hasGoneOut
            ? 'border-last border-2 bg-last-soft'
            : 'border-border bg-card'
        )}
      >
        {hasGoneOut ? (
          <>
            <p className="text-sm font-bold text-last">
              ⚠ {getPlayerName(state, state.going_out_player!)} has gone out!
            </p>
            <p className="text-xs text-last mt-0.5">
              Each remaining player gets one final turn.
            </p>
          </>
        ) : (
          <>
            <p className="text-sm font-medium text-muted-foreground">
              🎮 Local Game · {state.num_players} players
            </p>
            <p className="text-xs text-muted-foreground mt-0.5">
              Round {state.round_number + 1} · {state.deck_remaining} cards in deck
            </p>
          </>
        )}
      </div>

      {/* Status bar */}
      <div className="text-center space-y-1">
        <h2 className={cn(
          'text-lg font-semibold',
          state.is_final_turn && 'text-last'
        )}>
          {getPlayerName(state, activePlayer)}'s{' '}
          {state.is_final_turn ? 'Final Turn!' : 'Turn'}
        </h2>
        <p className="text-sm text-muted-foreground">
          Round {state.round_number + 1}
        </p>
        <p className="text-sm font-medium text-primary">{prompt}</p>
      </div>

      {/* Draw area — always rendered during play phase for layout stability */}
      {isPlayPhase && (
        <div className="flex flex-wrap items-center justify-center gap-2 sm:gap-4 md:gap-8">
          {/* Deck + Discard piles group */}
          <div className="flex items-center gap-2 sm:gap-4 md:gap-8">
            {/* Deck */}
            <button
              onClick={handleDrawDeck}
              disabled={!isChooseDraw}
              className={cn(
                'flex flex-col items-center gap-1 transition-transform',
                isChooseDraw && 'hover:scale-105 cursor-pointer'
              )}
            >
              <span className="text-xs text-muted-foreground">
                Deck ({state.deck_remaining})
              </span>
              <div
                className={cn(
                  'rounded-lg',
                  isChooseDraw && 'ring-3 ring-turn'
                )}
              >
                <SkyjoCard slot={{ Hidden: 0 }} size={cardSizes.draw} />
              </div>
            </button>

            {/* Discard piles */}
            {state.discard_tops.map((top, pileIdx) => (
              <button
                key={pileIdx}
                onClick={() => handleDrawDiscard(pileIdx)}
                disabled={
                  !isChooseDraw ||
                  top === null ||
                  !action_needed.drawable_piles?.includes(pileIdx)
                }
                className={cn(
                  'flex flex-col items-center gap-1 transition-transform',
                  isChooseDraw &&
                    top !== null &&
                    action_needed.drawable_piles?.includes(pileIdx) &&
                    'hover:scale-105 cursor-pointer'
                )}
              >
                <span className="text-xs text-muted-foreground">
                  Discard ({state.discard_sizes[pileIdx]})
                </span>
                <div
                  className={cn(
                    'rounded-lg',
                    isChooseDraw &&
                      top !== null &&
                      action_needed.drawable_piles?.includes(pileIdx) &&
                      'ring-3 ring-turn'
                  )}
                >
                  {top !== null ? (
                    <SkyjoCard slot={{ Revealed: top }} size={cardSizes.draw} />
                  ) : (
                    <SkyjoCard slot="Cleared" size={cardSizes.draw} />
                  )}
                </div>
              </button>
            ))}
          </div>

          {/* Drawn card + Action buttons group */}
          <div className="flex items-center gap-2 sm:gap-4 md:gap-8">
            {/* Drawn card / placeholder — stable slot */}
            <div className="flex flex-col items-center gap-1">
              <span className="text-xs text-muted-foreground">
                {hasDrawnCard ? 'Drawn' : 'Drawn'}
              </span>
              {hasDrawnCard ? (
                <div className="ring-3 ring-good rounded-lg">
                  <SkyjoCard
                    slot={{ Revealed: action_needed.drawn_card! }}
                    size={cardSizes.draw}
                  />
                </div>
              ) : (
                <SkyjoCard slot="Cleared" size={cardSizes.draw} />
              )}
            </div>

            {/* Action icon buttons — always present, enabled/disabled contextually */}
            <ActionButtons
              wantsFlip={wantsFlip}
              onToggleFlip={handleToggleFlipMode}
              onUndo={() => onAction({ type: 'UndoDrawFromDiscard' })}
              trashEnabled={isDeckDrawAction}
              undoEnabled={isDiscardPlacement}
            />
          </div>
        </div>
      )}

      {/* Column clear notification */}
      {state.last_column_clears.length > 0 && (
        <div className="text-center text-sm font-medium text-good">
          Column cleared! ({state.last_column_clears.map(c => {
            const displaced = c.displaced_card !== null ? `, discarded ${c.displaced_card}` : '';
            return `column ${c.column + 1}${displaced}`;
          }).join('; ')})
        </div>
      )}

      {/* Player boards */}
      <div className="flex flex-wrap gap-2 sm:gap-4 justify-center">
        {boards.map((board, playerIdx) => {
          const isActive = playerIdx === activePlayer;
          const cardSize = isActive ? cardSizes.boardActive : cardSizes.board;

          return (
            <div
              key={playerIdx}
              ref={isActive ? activeBoardRef : undefined}
              className={cn(
                'rounded-lg border bg-card p-3 transition-colors',
                isActive && !state.is_final_turn && 'border-turn border-2',
                isActive && state.is_final_turn && 'border-last border-2 bg-last-soft',
                !isActive && playerIdx === state.going_out_player && 'border-last border-2',
                !isActive && playerIdx !== state.going_out_player && 'border-border'
              )}
            >
              <h3 className="text-sm font-medium mb-2">
                <SeatName name={getPlayerName(state, playerIdx)} bot={seatBot(playerTypes[playerIdx])} />
                {playerIdx === state.going_out_player && (
                  <span className="text-xs font-semibold text-last ml-1">✓ went out</span>
                )}
              </h3>
              <div className="flex gap-0.5 sm:gap-1">
                {Array.from({ length: num_cols }, (_, c) => {
                  const clearInfo = pendingClearColumns?.find(
                    pc => pc.playerIndex === playerIdx && pc.column === c
                  );
                  const isColumnClearing = !!clearInfo;

                  // Determine color from the first revealed card in the column
                  let clearStyle: React.CSSProperties | undefined;
                  if (isColumnClearing) {
                    const firstIdx = c * num_rows;
                    const slot = board[firstIdx];
                    const val = typeof slot === 'object' && 'Revealed' in slot ? slot.Revealed : 0;
                    const colors = COLUMN_CLEAR_COLORS[getCardColorGroup(val as Parameters<typeof getCardColorGroup>[0])];
                    clearStyle = {
                      '--clear-color-base': colors.base,
                      '--clear-color-bright': colors.bright,
                      '--clear-color-glow': colors.glow,
                    } as React.CSSProperties;
                  }

                  return (
                    <div
                      key={c}
                      className={cn(
                        'flex flex-col gap-0.5 sm:gap-1 rounded-lg transition-all duration-300',
                        isColumnClearing && 'outline-4 outline outline-offset-2 animate-[border-pulse_1.5s_ease-in-out_infinite]',
                      )}
                      style={clearStyle}
                    >
                      {Array.from({ length: num_rows }, (_, r) => {
                        const idx = c * num_rows + r;
                        const slot = board[idx];
                        const interactive = getCardInteractive(playerIdx, idx);

                        return (
                          <button
                            key={idx}
                            onClick={() => interactive && handleCardClick(playerIdx, idx)}
                            disabled={!interactive}
                            className={cn(
                              'transition-transform',
                              interactive && 'hover:scale-110 cursor-pointer'
                            )}
                          >
                            <SkyjoCard
                              slot={toSlot(slot)}
                              size={cardSize}
                              highlight={interactive}
                            />
                          </button>
                        );
                      })}
                    </div>
                  );
                })}
              </div>
              <div className="text-xs mt-1 space-y-0.5">
                <div className="text-muted-foreground">
                  Visible: {computeVisibleScore(board)}
                </div>
                {state.cumulative_scores[playerIdx] !== 0 && (
                  <div className="text-muted-foreground">
                    Cumulative: {state.cumulative_scores[playerIdx]}
                  </div>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

// --- Round Summary ---

function RoundSummary({
  state,
  actionNeeded,
  playerTypes,
  onContinue,
}: {
  state: InteractiveGameState;
  playerTypes: PlayerType[];
  actionNeeded: ActionNeeded;
  onContinue: () => void;
}) {
  if (actionNeeded.type !== 'RoundOver') return null;

  const { round_scores, raw_round_scores, cumulative_scores, going_out_player, end_of_round_clears } = actionNeeded;

  return (
    <Card>
      <CardContent className="space-y-4">
        <h2 className="text-3xl text-center">
          Round {actionNeeded.round_number + 1} Complete
        </h2>

        {end_of_round_clears.length > 0 && (
          <div className="text-center text-sm text-good">
            End-of-round column clears:{' '}
            {end_of_round_clears.map(
              (c) => `${getPlayerName(state, c.player_index)} col ${c.column + 1}`
            ).join(', ')}
          </div>
        )}

        {/* All boards revealed */}
        <div className="flex flex-wrap gap-2 sm:gap-4 justify-center">
          {state.boards.map((board, playerIdx) => (
            <div
              key={playerIdx}
              className={cn(
                'rounded-lg border p-3',
                playerIdx === going_out_player && 'border-last border-2'
              )}
            >
              <h3 className="text-sm font-medium mb-2">
                <SeatName name={getPlayerName(state, playerIdx)} bot={seatBot(playerTypes[playerIdx])} />
                {playerIdx === going_out_player && (
                  <span className="text-xs text-last ml-1">(went out)</span>
                )}
              </h3>
              <div
                className="grid gap-0.5 sm:gap-1"
                style={{ gridTemplateColumns: `repeat(${state.num_cols}, 1fr)` }}
              >
                {Array.from({ length: state.num_rows }, (_, r) =>
                  Array.from({ length: state.num_cols }, (_, c) => {
                    const idx = c * state.num_rows + r;
                    return (
                      <SkyjoCard
                        key={idx}
                        slot={toSlot(board[idx])}
                        size="sm"
                      />
                    );
                  })
                ).flat()}
              </div>
            </div>
          ))}
        </div>

        {/* Score table */}
        <div className="overflow-x-auto -mx-2 px-2">
          <table className="w-full text-sm">
            <thead>
              <tr className="border-b">
                <th className="text-left py-2 pr-4">Player</th>
                <th className="text-center py-2 px-2">Round Score</th>
                <th className="text-center py-2 px-2">Total</th>
              </tr>
            </thead>
            <tbody>
              {state.player_names.map((name, i) => {
                const wasPenalized = round_scores[i] !== raw_round_scores[i];
                return (
                  <tr key={i} className="border-b last:border-0">
                    <td className="py-2 any-pointer-coarse:py-3.5 pr-4 font-medium">
                      <SeatName name={name} bot={seatBot(playerTypes[i])} />
                      {i === going_out_player && ' *'}
                    </td>
                    <td className={cn(
                      'text-center py-2 px-2',
                      wasPenalized && 'text-destructive'
                    )}>
                      {wasPenalized
                        ? <>{raw_round_scores[i]} → <span className="font-bold">{round_scores[i]}</span></>
                        : round_scores[i]
                      }
                    </td>
                    <td className="text-center py-2 px-2 font-bold">
                      {cumulative_scores[i]}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>

        <Button onClick={onContinue} className="w-full">
          Next Round
        </Button>
      </CardContent>
    </Card>
  );
}

// --- Game Over ---

function GameOver({
  state,
  actionNeeded,
  playerTypes,
  onPlayAgain,
  replayUrl,
}: {
  state: InteractiveGameState;
  playerTypes: PlayerType[];
  actionNeeded: ActionNeeded;
  onPlayAgain: () => void;
  replayUrl?: string;
}) {
  if (actionNeeded.type !== 'GameOver') return null;

  const { final_scores, winners } = actionNeeded;
  const winnerNames = winners.map((i) => getPlayerName(state, i)).join(' & ');

  return (
    <Card>
      <CardContent className="space-y-6">
        <div className="text-center space-y-2">
          <h2 className="text-3xl">Game Over!</h2>
          <p className="text-xl text-primary font-semibold">
            {winners.length > 1 ? 'Winners' : 'Winner'}: {winnerNames}
          </p>
        </div>

        {/* Final standings */}
        <div className="overflow-x-auto -mx-2 px-2">
          <table className="w-full text-sm">
            <thead>
              <tr className="border-b">
                <th className="text-left py-2 pr-4">Rank</th>
                <th className="text-left py-2 pr-4">Player</th>
                <th className="text-center py-2 px-2">Final Score</th>
              </tr>
            </thead>
            <tbody>
              {final_scores
                .map((score, i) => ({ score, name: getPlayerName(state, i), index: i }))
                .sort((a, b) => a.score - b.score)
                .map((entry, rank) => (
                  <tr
                    key={entry.index}
                    className={cn(
                      'border-b last:border-0',
                      winners.includes(entry.index) && 'bg-good-soft'
                    )}
                  >
                    <td className="py-2 pr-4">{rank + 1}</td>
                    <td className="py-2 any-pointer-coarse:py-3.5 pr-4 font-medium">
                      <SeatName name={entry.name} bot={seatBot(playerTypes[entry.index])} />
                      {winners.includes(entry.index) && ' *'}
                    </td>
                    <td className="text-center py-2 px-2 font-bold">{entry.score}</td>
                  </tr>
                ))}
            </tbody>
          </table>
        </div>

        <Button onClick={onPlayAgain} className="w-full" variant="default">
          Play Again
        </Button>
        {replayUrl && (
          <p className="text-center text-sm text-muted-foreground">
            <Link to={replayUrl} className="underline underline-offset-2 hover:text-foreground">
              Saved to your history
            </Link>
          </p>
        )}
      </CardContent>
    </Card>
  );
}

// --- Main Play Route ---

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

  const hasBots = game.playerTypes.some((t) => t !== 'Human');

  const handleBotSpeedChange = useCallback((value: string) => {
    const speed = value as BotSpeed;
    setBotSpeed(speed);
    try { localStorage.setItem(BOT_SPEED_STORAGE_KEY, speed); } catch { /* ignore */ }
  }, []);

  // Auto-play bot turns
  useBotTurns({
    gameState: game.gameState,
    phase: game.phase,
    playerTypes: game.playerTypes,
    botSpeed,
    applyBotTurn: game.applyBotTurn,
    continueToNextRound: game.continueToNextRound,
    showStartingPlayer: game.showStartingPlayer,
    pendingColumnClear: game.pendingClearColumns !== null,
  });

  return (
    <>
      <h1 className="text-4xl mb-6">Play Skyjo</h1>

      {game.error && (
        <Notice kind="problem" className="mb-4">{game.error}</Notice>
      )}

      {game.phase === 'setup' && (
        <GameSetup
          rules={wasm.rules}
          strategies={wasm.strategies}
          onStart={game.createGame}
          hasSavedGame={game.hasSavedGame}
          onResume={game.resumeGame}
          onImport={game.importGame}
          lastConfig={game.lastConfig}
        />
      )}

      {(game.phase === 'initial_flips' || game.phase === 'playing') &&
        game.gameState && (
          <Card className="bg-table py-3 sm:py-5">
            <CardContent className="px-2 sm:px-6">
              {hasBots && (
                <div className="flex items-center gap-2 mb-4">
                  <label htmlFor="bot-speed" className="text-sm font-medium">Bot Speed:</label>
                  <Select value={botSpeed} onValueChange={handleBotSpeedChange}>
                    <SelectTrigger id="bot-speed" className="w-28 sm:w-32">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {(Object.entries(BOT_SPEED_LABELS) as [BotSpeed, string][]).map(([key, label]) => (
                        <SelectItem key={key} value={key}>
                          {label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              )}
              <PlayBoard state={game.gameState} onAction={game.applyAction} playerTypes={game.playerTypes} pendingClearColumns={game.pendingClearColumns} />
            </CardContent>
          </Card>
        )}

      {game.phase === 'round_over' && game.gameState && game.actionNeeded && (
        <RoundSummary
          state={game.gameState}
          actionNeeded={game.actionNeeded}
          playerTypes={game.playerTypes}
          onContinue={game.continueToNextRound}
        />
      )}

      {game.phase === 'game_over' && game.gameState && game.actionNeeded && (
        <GameOver
          state={game.gameState}
          actionNeeded={game.actionNeeded}
          playerTypes={game.playerTypes}
          onPlayAgain={game.resetGame}
          replayUrl={game.clientGameId ? history.saved[game.clientGameId] : undefined}
        />
      )}

      {/* Starting player popup */}
      <Dialog open={game.showStartingPlayer} onOpenChange={(open) => { if (!open) game.dismissStartingPlayer(); }}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Starting Player</DialogTitle>
            <DialogDescription asChild>
              <div className="space-y-3 pt-2">
                {game.gameState && (
                  <p className="text-base">
                    <span className="text-lg font-bold text-primary">
                      {getPlayerName(game.gameState, game.startingPlayerIndex)}
                    </span>
                    {' '}goes first
                    {game.gameState.round_number === 0
                      ? ' (highest initial flip sum)'
                      : ' (went out last round)'}
                  </p>
                )}
                <Button onClick={game.dismissStartingPlayer} className="w-full">
                  Start Playing
                </Button>
              </div>
            </DialogDescription>
          </DialogHeader>
        </DialogContent>
      </Dialog>

      {/* Round scorecard */}
      {game.phase !== 'setup' && game.gameState && game.roundHistory.length > 0 && (
        <RoundScorecard
          roundHistory={game.roundHistory}
          playerNames={game.gameState.player_names}
          seatBots={game.playerTypes.map(seatBot)}
          currentCumulativeScores={game.gameState.cumulative_scores}
        />
      )}

      {game.phase !== 'setup' && (
        <div className="mt-4 flex flex-wrap justify-center gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              const json = game.exportGame();
              if (!json) return;
              const blob = new Blob([json], { type: 'application/json' });
              const url = URL.createObjectURL(blob);
              const a = document.createElement('a');
              a.href = url;
              a.download = `skyjo-save-${Date.now()}.json`;
              a.click();
              URL.revokeObjectURL(url);
            }}
          >
            Export Game
          </Button>
          <Button variant="outline" size="sm" onClick={game.resetGame}>
            Quit Game
          </Button>
        </div>
      )}
    </>
  );
}
