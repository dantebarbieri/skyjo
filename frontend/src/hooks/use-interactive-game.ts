import { useState, useCallback, useEffect, useRef } from 'react';
import type {
  InteractiveGameState,
  ActionNeeded,
  PlayerAction,
  PlayConfig,
  PlayerType,
} from '@/types';
import { z } from 'zod';
import {
  InteractiveGameStateSchema,
  PlayerActionSchema,
  PlayConfigSchema,
  WasmErrorResponseSchema,
  CreateGameResponseSchema,
  ApplyActionResponseSchema,
  BotActionResponseSchema,
  SetGenomeResponseSchema,
} from '@/schemas';
import { soleHumanSeat, type LocalSubmission } from '@/lib/local-history';
import { saveAge } from '@/lib/save-age';
import { loadedWasm } from '@/hooks/use-wasm';
import { API } from '@/lib/paths';

export type PlayPhase =
  | 'setup'
  | 'initial_flips'
  | 'playing'
  | 'round_over'
  | 'game_over';

export interface RoundRecord {
  roundNumber: number;
  roundScores: number[];
  rawRoundScores: number[];
  cumulativeScores: number[];
  goingOutPlayer: number | null;
}

export interface PendingColumnClear {
  playerIndex: number;
  column: number;
}

/** How long a completed column stays to be seen. */
export const COLUMN_CLEAR_DELAY_MS = 1200;

/** Whether a move completed a column that should be shown before it leaves. */
export function completesColumn(action: PlayerAction, state: InteractiveGameState): boolean {
  return /^(DiscardAndFlip|KeepDeckDraw|PlaceDiscardDraw)$/.test(action.type)
    && state.last_column_clears.length > 0
    && state.action_needed.type !== 'RoundOver'
    && state.action_needed.type !== 'GameOver';
}

/**
 * Build an intermediate "pre-clear" state from a post-clear state.
 * Replaces Cleared slots in the clearing columns with Revealed(card_value)
 * so the UI can show the matching column before it disappears.
 */
export function buildPreClearState(state: InteractiveGameState): InteractiveGameState {
  const { last_column_clears, num_rows } = state;
  if (last_column_clears.length === 0) return state;

  const boards = state.boards.map(b => [...b]);
  for (const clear of last_column_clears) {
    for (let r = 0; r < num_rows; r++) {
      const idx = clear.column * num_rows + r;
      if (boards[clear.player_index][idx] === 'Cleared') {
        boards[clear.player_index][idx] = { Revealed: clear.card_value };
      }
    }
  }
  return { ...state, boards, last_column_clears: [] };
}

/** Serializable save data for localStorage and export/import */
export interface GameSaveData {
  config: PlayConfig;
  actions: PlayerAction[];
  /** Identifies the game for history submission (absent in older saves). */
  client_game_id?: string;
  started_at?: string;
  /** `RULES_REV` of the engine it was played with (absent in older saves, see `saveAge`). */
  rules_rev?: number;
}

/** The first saves, of April 2026, did not say who is a bot. All of them are too old (see `saveAge`). */
function markFirstSaves(data: unknown): unknown {
  const save = data as { config?: { player_types?: unknown } } | null;
  if (!save?.config || typeof save.config !== 'object' || save.config.player_types !== undefined) return data;
  return { ...save, config: { ...save.config, player_types: [] }, rules_rev: 0 };
}

const GameSaveDataSchema = z.preprocess(markFirstSaves, z.object({
  config: PlayConfigSchema,
  actions: z.array(PlayerActionSchema),
  client_game_id: z.string().optional(),
  started_at: z.string().optional(),
  rules_rev: z.number().optional(),
}));

function newGameMeta() {
  return { client_game_id: crypto.randomUUID(), started_at: new Date().toISOString() };
}

const STORAGE_KEY = 'skyjo-play-save';

const DAMAGED = 'This is not a saved Skyjo game, or it is damaged, so it cannot be opened. You can start a new game.';
const REFUSED = {
  old: 'This game is from an older version of Skyjo and cannot be opened. You can start a new game.',
  newer: 'This game is from a newer version of Skyjo. Reload the page, then open it again.',
};

interface UseInteractiveGame {
  phase: PlayPhase;
  gameState: InteractiveGameState | null;
  actionNeeded: ActionNeeded | null;
  error: string | null;
  roundHistory: RoundRecord[];
  showStartingPlayer: boolean;
  /** Who has the first turn of this round. Null while the first cards are turned over. */
  startingPlayerIndex: number | null;
  /** What led to `gameState`, if it came from a move. */
  lastAction: PlayerAction | null;
  hasSavedGame: boolean;
  /** A game is kept in this browser, but from a version that dealt other cards. */
  savedGameTooOld: boolean;
  playerTypes: PlayerType[];
  gameId: number | null;
  lastConfig: PlayConfig | null;
  pendingClearColumns: PendingColumnClear[] | null;

  createGame: (config: PlayConfig) => void;
  applyAction: (action: PlayerAction) => void;
  applyBotTurn: (strategyName: string) => void;
  continueToNextRound: () => void;
  resetGame: () => void;
  dismissStartingPlayer: () => void;
  resumeGame: () => void;
  exportGame: () => string | null;
  importGame: (json: string) => void;
  /** History submission for a finished game with a single human seat. */
  localSubmission: () => LocalSubmission | null;
  clientGameId: string | null;
}

// Module-level WASM module reference
let wasmMod: typeof import('../../pkg/skyjo_wasm.js') | null = null;

async function ensureWasm() {
  if (wasmMod) return wasmMod;
  const mod = await import('../../pkg/skyjo_wasm.js');
  await mod.default();
  wasmMod = mod;
  return mod;
}

function derivePhase(state: InteractiveGameState): PlayPhase {
  const { action_needed } = state;
  switch (action_needed.type) {
    case 'ChooseInitialFlips':
      return 'initial_flips';
    case 'ChooseDraw':
    case 'ChooseDeckDrawAction':
    case 'ChooseDiscardDrawPlacement':
      return 'playing';
    case 'RoundOver':
      return 'round_over';
    case 'GameOver':
      return 'game_over';
  }
}

/** Extract round records by replaying state transitions */
function extractRoundHistory(
  mod: typeof import('../../pkg/skyjo_wasm.js'),
  config: PlayConfig,
  actions: PlayerAction[],
): { gameId: number; state: InteractiveGameState; roundHistory: RoundRecord[]; starter: number | null } | { error: string } {
  const resultJson = mod.create_interactive_game(
    JSON.stringify({
      num_players: config.num_players,
      player_names: config.player_names,
      rules: config.rules,
      seed: config.seed,
    })
  );
  const createResult = JSON.parse(resultJson);
  const errorCheck = WasmErrorResponseSchema.safeParse(createResult);
  if (errorCheck.success) return { error: errorCheck.data.error };
  const createData = CreateGameResponseSchema.parse(createResult);

  const gameId: number = createData.game_id;
  let state: InteractiveGameState = createData.state;
  const roundHistory: RoundRecord[] = [];
  let starter: number | null = null;

  for (const action of actions) {
    const actionResultJson = mod.apply_action(gameId, JSON.stringify(action));
    const actionResult = JSON.parse(actionResultJson);
    const actionErrorCheck = WasmErrorResponseSchema.safeParse(actionResult);
    if (actionErrorCheck.success) {
      mod.destroy_interactive_game(gameId);
      return { error: actionErrorCheck.data.error };
    }
    const actionData = ApplyActionResponseSchema.parse(actionResult);
    if (state.action_needed.type === 'ChooseInitialFlips') {
      starter = actionData.state.action_needed.type === 'ChooseInitialFlips' ? null : actionData.state.current_player;
    }
    state = actionData.state;

    // Capture round data
    if (state.action_needed.type === 'RoundOver') {
      const a = state.action_needed;
      roundHistory.push({
        roundNumber: a.round_number,
        roundScores: a.round_scores,
        rawRoundScores: a.raw_round_scores,
        cumulativeScores: a.cumulative_scores,
        goingOutPlayer: a.going_out_player,
      });
    }
    if (state.action_needed.type === 'GameOver') {
      const a = state.action_needed;
      roundHistory.push({
        roundNumber: a.round_number,
        roundScores: a.round_scores,
        rawRoundScores: a.raw_round_scores,
        cumulativeScores: a.final_scores,
        goingOutPlayer: a.going_out_player,
      });
    }
  }

  return { gameId, state, roundHistory, starter };
}

function loadSavedGame(): GameSaveData | null {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const data = JSON.parse(raw);
    const result = GameSaveDataSchema.safeParse(data);
    if (!result.success) return null;
    return result.data;
  } catch { /* ignore corrupt data */ }
  return null;
}

/** What the browser keeps. A game that cannot be judged counts as good, and says so when it is opened. */
function savedGameState(): 'none' | 'good' | 'old' {
  const saved = loadSavedGame();
  if (!saved) return 'none';
  const mod = loadedWasm();
  try {
    return mod && saveAge(mod, saved) === 'old' ? 'old' : 'good';
  } catch {
    return 'good';
  }
}

/** The saved game for the home page: null without one, or when it is over. Needs the engine to be loaded. */
export function savedGameSummary(): { round: number; others: string } | null {
  const saved = loadSavedGame();
  const mod = loadedWasm();
  if (!saved || !mod) return null;
  try {
    if (saveAge(mod, saved) !== 'current') return null;
    const result = extractRoundHistory(mod, saved.config, saved.actions);
    if ('error' in result) return null;
    mod.destroy_interactive_game(result.gameId);
    if (result.state.action_needed.type === 'GameOver') return null;
    const { player_names, player_types } = saved.config;
    const me = player_types?.indexOf('Human') ?? 0;
    return {
      round: result.state.round_number + 1,
      others: new Intl.ListFormat('en').format(player_names.filter((_, i) => i !== me)),
    };
  } catch {
    return null;
  }
}

function saveToStorage(config: PlayConfig, actions: PlayerAction[], meta: { client_game_id: string; started_at: string } | null) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify({ config, actions, ...meta, rules_rev: wasmMod?.rules_rev() }));
  } catch { /* storage full — silently fail */ }
}

function clearStorage() {
  try { localStorage.removeItem(STORAGE_KEY); } catch { /* ignore */ }
}

export function useInteractiveGame(): UseInteractiveGame {
  const [phase, setPhase] = useState<PlayPhase>('setup');
  const [gameState, setGameState] = useState<InteractiveGameState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [roundHistory, setRoundHistory] = useState<RoundRecord[]>([]);
  const [showStartingPlayer, setShowStartingPlayer] = useState(false);
  const [startingPlayerIndex, setStartingPlayerIndex] = useState<number | null>(null);
  const [lastAction, setLastAction] = useState<PlayerAction | null>(null);
  const [savedGame, setSavedGame] = useState(savedGameState);
  const [playerTypes, setPlayerTypes] = useState<PlayerType[]>([]);
  const [lastConfig, setLastConfig] = useState<PlayConfig | null>(null);
  const [pendingClearColumns, setPendingClearColumns] = useState<PendingColumnClear[] | null>(null);
  const gameIdRef = useRef<number | null>(null);
  const configRef = useRef<PlayConfig | null>(null);
  const actionsRef = useRef<PlayerAction[]>([]);
  const metaRef = useRef<{ client_game_id: string; started_at: string } | null>(null);
  const [clientGameId, setClientGameId] = useState<string | null>(null);
  const pendingClearRef = useRef(false);
  const pendingClearTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  // Cleanup on unmount
  useEffect(() => {
    return () => {
      if (gameIdRef.current !== null && wasmMod) {
        wasmMod.destroy_interactive_game(gameIdRef.current);
        gameIdRef.current = null;
      }
      if (pendingClearTimeoutRef.current !== null) {
        clearTimeout(pendingClearTimeoutRef.current);
        pendingClearTimeoutRef.current = null;
      }
    };
  }, []);

  const autoSave = useCallback(() => {
    if (configRef.current) {
      saveToStorage(configRef.current, actionsRef.current, metaRef.current);
      setSavedGame('good');
    }
  }, []);

  const createGame = useCallback(async (config: PlayConfig) => {
    try {
      setError(null);
      const mod = await ensureWasm();

      // Download genetic model if any player uses a Genetic strategy
      const geneticType = config.player_types.find(t => t.startsWith('Bot:Genetic'));
      if (geneticType) {
        try {
          // Determine which endpoint to fetch from
          const savedName = geneticType.startsWith('Bot:Genetic:') ? geneticType.slice(12) : null;
          const url = savedName
            ? `${API}/genetic/saved/${encodeURIComponent(savedName)}/model`
            : `${API}/genetic/model`;
          const res = await fetch(url);
          if (!res.ok) throw new Error('Server unavailable');
          const modelData = await res.json();
          const setResult = SetGenomeResponseSchema.parse(JSON.parse(
            mod.set_genetic_genome(JSON.stringify({
              genome: modelData.best_genome,
              games_trained: modelData.total_games_trained,
            }))
          ));
          if (!setResult.ok) {
            setError('This version of Genetic does not work here. Choose another one.');
            return;
          }
        } catch {
          setError('Genetic needs the internet, and the server cannot be reached. Choose another bot, or try again later.');
          return;
        }
      }

      // Destroy previous game if any
      if (gameIdRef.current !== null) {
        mod.destroy_interactive_game(gameIdRef.current);
        gameIdRef.current = null;
      }

      const resultJson = mod.create_interactive_game(
        JSON.stringify({
          num_players: config.num_players,
          player_names: config.player_names,
          rules: config.rules,
          seed: config.seed,
        })
      );

      const result = JSON.parse(resultJson);
      const errorResult = WasmErrorResponseSchema.safeParse(result);
      if (errorResult.success) {
        setError(errorResult.data.error);
        return;
      }
      const createData = CreateGameResponseSchema.parse(result);

      gameIdRef.current = createData.game_id;
      configRef.current = config;
      actionsRef.current = [];
      metaRef.current = newGameMeta();
      setClientGameId(metaRef.current.client_game_id);
      setPlayerTypes(config.player_types);
      setLastAction(null);
      setStartingPlayerIndex(null);
      setGameState(createData.state);
      setRoundHistory([]);
      setShowStartingPlayer(false);
      setPhase(derivePhase(createData.state));

      saveToStorage(config, [], metaRef.current);
      setSavedGame('good');
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const applyAction = useCallback((action: PlayerAction) => {
    if (gameIdRef.current === null || !wasmMod) return;
    if (pendingClearRef.current) return; // Block actions during column clear delay

    try {
      setError(null);
      const resultJson = wasmMod.apply_action(
        gameIdRef.current,
        JSON.stringify(action)
      );
      const result = JSON.parse(resultJson);
      const errorResult = WasmErrorResponseSchema.safeParse(result);
      if (errorResult.success) {
        setError(errorResult.data.error);
        return;
      }
      const actionData = ApplyActionResponseSchema.parse(result);

      // Track action for persistence
      actionsRef.current = [...actionsRef.current, action];

      const newState: InteractiveGameState = actionData.state;
      const newPhase = derivePhase(newState);
      setLastAction(action);

      // Detect transition from initial_flips → playing (starting player popup)
      if (
        gameState &&
        gameState.action_needed.type === 'ChooseInitialFlips' &&
        newPhase === 'playing'
      ) {
        setStartingPlayerIndex(newState.current_player);
        setShowStartingPlayer(true);
      }

      // Capture round data when round ends
      if (newPhase === 'round_over' && newState.action_needed.type === 'RoundOver') {
        const a = newState.action_needed;
        setRoundHistory(prev => [...prev, {
          roundNumber: a.round_number,
          roundScores: a.round_scores,
          rawRoundScores: a.raw_round_scores,
          cumulativeScores: a.cumulative_scores,
          goingOutPlayer: a.going_out_player,
        }]);
      }

      // Capture final round data when game ends
      if (newPhase === 'game_over' && newState.action_needed.type === 'GameOver') {
        const a = newState.action_needed;
        setRoundHistory(prev => [...prev, {
          roundNumber: a.round_number,
          roundScores: a.round_scores,
          rawRoundScores: a.raw_round_scores,
          cumulativeScores: a.final_scores,
          goingOutPlayer: a.going_out_player,
        }]);
      }

      // A completed column: show pre-clear state with highlight, then apply real state after delay
      const isFlipClear = completesColumn(action, newState);
      if (isFlipClear) {
        const preClearState = buildPreClearState(newState);
        const clearCols = newState.last_column_clears.map(c => ({
          playerIndex: c.player_index,
          column: c.column,
        }));

        setPendingClearColumns(clearCols);
        pendingClearRef.current = true;
        setGameState(preClearState);
        setPhase(derivePhase(preClearState));

        if (pendingClearTimeoutRef.current) clearTimeout(pendingClearTimeoutRef.current);
        pendingClearTimeoutRef.current = setTimeout(() => {
          setPendingClearColumns(null);
          pendingClearRef.current = false;
          setGameState(newState);
          setPhase(derivePhase(newState));
          pendingClearTimeoutRef.current = null;
        }, COLUMN_CLEAR_DELAY_MS);
      } else {
        setGameState(newState);
        setPhase(newPhase);
      }

      // Auto-save after every action
      autoSave();
    } catch (e) {
      setError(String(e));
    }
  }, [gameState, autoSave]);

  const applyBotTurn = useCallback((strategyName: string) => {
    if (gameIdRef.current === null || !wasmMod) return;
    if (pendingClearRef.current) return; // Block bot turns during column clear delay

    try {
      setError(null);
      const resultJson = wasmMod.apply_bot_action(gameIdRef.current, strategyName);
      const result = JSON.parse(resultJson);
      const errorResult = WasmErrorResponseSchema.safeParse(result);
      if (errorResult.success) {
        setError(errorResult.data.error);
        return;
      }
      const botData = BotActionResponseSchema.parse(result);

      const botAction: PlayerAction = botData.action;
      const newState: InteractiveGameState = botData.state;
      const newPhase = derivePhase(newState);
      setLastAction(botAction);

      // Track the bot's action for persistence (same as human actions)
      actionsRef.current = [...actionsRef.current, botAction];

      // Detect transition from initial_flips → playing (starting player popup)
      if (
        gameState &&
        gameState.action_needed.type === 'ChooseInitialFlips' &&
        newPhase === 'playing'
      ) {
        setStartingPlayerIndex(newState.current_player);
        setShowStartingPlayer(true);
      }

      // Capture round data when round ends
      if (newPhase === 'round_over' && newState.action_needed.type === 'RoundOver') {
        const a = newState.action_needed;
        setRoundHistory(prev => [...prev, {
          roundNumber: a.round_number,
          roundScores: a.round_scores,
          rawRoundScores: a.raw_round_scores,
          cumulativeScores: a.cumulative_scores,
          goingOutPlayer: a.going_out_player,
        }]);
      }

      // Capture final round data when game ends
      if (newPhase === 'game_over' && newState.action_needed.type === 'GameOver') {
        const a = newState.action_needed;
        setRoundHistory(prev => [...prev, {
          roundNumber: a.round_number,
          roundScores: a.round_scores,
          rawRoundScores: a.raw_round_scores,
          cumulativeScores: a.final_scores,
          goingOutPlayer: a.going_out_player,
        }]);
      }

      // A completed column: show pre-clear state with highlight, then apply real state after delay
      const isFlipClear = completesColumn(botAction, newState);
      if (isFlipClear) {
        const preClearState = buildPreClearState(newState);
        const clearCols = newState.last_column_clears.map(c => ({
          playerIndex: c.player_index,
          column: c.column,
        }));

        setPendingClearColumns(clearCols);
        pendingClearRef.current = true;
        setGameState(preClearState);
        setPhase(derivePhase(preClearState));

        if (pendingClearTimeoutRef.current) clearTimeout(pendingClearTimeoutRef.current);
        pendingClearTimeoutRef.current = setTimeout(() => {
          setPendingClearColumns(null);
          pendingClearRef.current = false;
          setGameState(newState);
          setPhase(derivePhase(newState));
          pendingClearTimeoutRef.current = null;
        }, COLUMN_CLEAR_DELAY_MS);
      } else {
        setGameState(newState);
        setPhase(newPhase);
      }

      autoSave();
    } catch (e) {
      setError(String(e));
    }
  }, [gameState, autoSave]);

  const continueToNextRound = useCallback(() => {
    if (gameIdRef.current === null || !wasmMod) return;

    if (pendingClearTimeoutRef.current !== null) {
      clearTimeout(pendingClearTimeoutRef.current);
      pendingClearTimeoutRef.current = null;
    }
    pendingClearRef.current = false;
    setPendingClearColumns(null);

    try {
      setError(null);
      const action: PlayerAction = { type: 'ContinueToNextRound' };
      const resultJson = wasmMod.apply_action(
        gameIdRef.current,
        JSON.stringify(action)
      );
      const result = JSON.parse(resultJson);
      const errorResult = WasmErrorResponseSchema.safeParse(result);
      if (errorResult.success) {
        setError(errorResult.data.error);
        return;
      }
      const actionData = ApplyActionResponseSchema.parse(result);

      actionsRef.current = [...actionsRef.current, action];

      const newState: InteractiveGameState = actionData.state;
      setLastAction(null);
      setStartingPlayerIndex(null);
      setGameState(newState);
      setPhase(derivePhase(newState));

      autoSave();
    } catch (e) {
      setError(String(e));
    }
  }, [autoSave]);

  const restoreFromSave = useCallback(async (saveData: GameSaveData) => {
    try {
      setError(null);
      const mod = await ensureWasm();
      const age = saveAge(mod, saveData);
      if (age !== 'current') {
        setError(REFUSED[age]);
        return;
      }
      const result = extractRoundHistory(mod, saveData.config, saveData.actions);
      if ('error' in result) {
        setError(DAMAGED);
        return;
      }

      // Destroy previous game if any
      if (gameIdRef.current !== null) mod.destroy_interactive_game(gameIdRef.current);

      gameIdRef.current = result.gameId;
      configRef.current = saveData.config;
      actionsRef.current = [...saveData.actions];
      metaRef.current =
        saveData.client_game_id && saveData.started_at
          ? { client_game_id: saveData.client_game_id, started_at: saveData.started_at }
          : newGameMeta();
      setClientGameId(metaRef.current.client_game_id);
      setPlayerTypes(saveData.config.player_types);
      setLastAction(null);
      setStartingPlayerIndex(result.starter);
      setGameState(result.state);
      setRoundHistory(result.roundHistory);
      setShowStartingPlayer(false);
      setPhase(derivePhase(result.state));
      autoSave();
    } catch {
      setError(DAMAGED);
    }
  }, [autoSave]);

  const resumeGame = useCallback(() => {
    const saveData = loadSavedGame();
    if (saveData) {
      restoreFromSave(saveData);
    }
  }, [restoreFromSave]);

  const exportGame = useCallback((): string | null => {
    if (!configRef.current) return null;
    const saveData: GameSaveData = {
      config: configRef.current,
      actions: actionsRef.current,
      ...metaRef.current,
      rules_rev: wasmMod?.rules_rev(),
    };
    return JSON.stringify(saveData);
  }, []);

  // What the browser keeps is only replaced once the file has opened.
  const importGame = useCallback((json: string) => {
    let data: unknown;
    try {
      data = JSON.parse(json);
    } catch {
      data = null;
    }
    const save = GameSaveDataSchema.safeParse(data);
    if (save.success) restoreFromSave(save.data);
    else setError(DAMAGED);
  }, [restoreFromSave]);

  const localSubmission = useCallback((): LocalSubmission | null => {
    const config = configRef.current;
    const meta = metaRef.current;
    if (!config || !meta || !wasmMod) return null;
    const humanSeat = soleHumanSeat(config);
    if (humanSeat === null) return null;
    return {
      schema: 1,
      client_game_id: meta.client_game_id,
      rules_rev: wasmMod.rules_rev(),
      engine_build: wasmMod.engine_build(),
      started_at: meta.started_at,
      ended_at: new Date().toISOString(),
      human_seat: humanSeat,
      record: { config, actions: actionsRef.current },
    };
  }, []);

  const dismissStartingPlayer = useCallback(() => {
    setShowStartingPlayer(false);
  }, []);

  const resetGame = useCallback(() => {
    if (gameIdRef.current !== null && wasmMod) {
      wasmMod.destroy_interactive_game(gameIdRef.current);
      gameIdRef.current = null;
    }
    if (pendingClearTimeoutRef.current !== null) {
      clearTimeout(pendingClearTimeoutRef.current);
      pendingClearTimeoutRef.current = null;
    }
    pendingClearRef.current = false;
    // Preserve config for "play again" pre-fill
    setLastConfig(configRef.current);
    configRef.current = null;
    actionsRef.current = [];
    metaRef.current = null;
    setClientGameId(null);
    setPlayerTypes([]);
    setGameState(null);
    setPhase('setup');
    setError(null);
    setRoundHistory([]);
    setShowStartingPlayer(false);
    setPendingClearColumns(null);
    clearStorage();
    setSavedGame('none');
  }, []);

  return {
    phase,
    gameState,
    actionNeeded: gameState?.action_needed ?? null,
    error,
    roundHistory,
    showStartingPlayer,
    startingPlayerIndex,
    lastAction,
    hasSavedGame: savedGame === 'good',
    savedGameTooOld: savedGame === 'old',
    playerTypes,
    gameId: gameIdRef.current,
    lastConfig,
    pendingClearColumns,
    createGame,
    applyAction,
    applyBotTurn,
    continueToNextRound,
    resetGame,
    dismissStartingPlayer,
    resumeGame,
    exportGame,
    importGame,
    localSubmission,
    clientGameId,
  };
}
