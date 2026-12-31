import { useCallback, useEffect, useRef, useState } from 'react';
import type { SeatBot } from '@/lib/bot-names';
import type { InteractiveGameState, PlayerAction } from '@/types';
import {
  ServerMessageSchema,
  RoomLobbyStateSchema,
  LobbyPlayerSchema,
  PlayerSlotTypeSchema,
} from '@/schemas';
import type { PendingColumnClear } from './use-interactive-game';
import { useAuth } from '@/contexts/auth-context';
import { ACCOUNT_SESSION, WS_CLOSE_ACCOUNT_REVOKED, useSharedAccount } from '@/lib/shared-accounts';
import type { z } from 'zod';
import { API } from '@/lib/paths';

export type ConnectionStatus = 'disconnected' | 'connecting' | 'connected';

/**
 * Custom WebSocket close code (RFC 6455 §7.4.2 application range 4000–4999).
 * The server does not currently send this code, but the client handles it
 * defensively in case future server logic actively closes sockets on session
 * invalidation. The primary detection mechanism is the HTTP session validation
 * fetch before each reconnect attempt.
 */
const WS_CLOSE_SESSION_EXPIRED = 4001;

/** RFC 6455 "Service Restart": the server is redeploying; reconnect promptly. */
const WS_CLOSE_SERVICE_RESTART = 1012;
const SERVICE_RESTART_RECONNECT_MS = 1000;

/** The server cannot check sign-ins right now; the seat is still there. */
const WS_CLOSE_TRY_AGAIN = 1013;

/** The same seat connected from another tab or device; reconnecting would take it back. */
const WS_CLOSE_REPLACED = 4002;

/** Messages the server may answer with `Paused` during a deploy; resent once it clears. */
const RESENDABLE_TYPES = new Set(['Action', 'StartGame', 'ContinueRound', 'ReadyForNextRound']);

const COLUMN_CLEAR_DELAY_MS = 2500;
const MAX_RECONNECT_ATTEMPTS = 10;
/** How long a socket that looks open may stay silent after a ping on return. */
const WAKE_PING_TIMEOUT_MS = 4000;

/**
 * Build an intermediate "pre-clear" state from a post-clear state.
 * Replaces Cleared slots in the clearing columns with Revealed(card_value).
 */
function buildPreClearState(state: InteractiveGameState): InteractiveGameState {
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

export type RoomLobbyState = z.infer<typeof RoomLobbyStateSchema>;
export type LobbyPlayer = z.infer<typeof LobbyPlayerSchema>;
export type PlayerSlotType = z.infer<typeof PlayerSlotTypeSchema>;

type ServerMessage = z.infer<typeof ServerMessageSchema>;

interface UseOnlineGameReturn {
  connectionStatus: ConnectionStatus;
  roomState: RoomLobbyState | null;
  gameState: InteractiveGameState | null;
  turnDeadlineSecs: number | null;
  deadlineKey: number;
  wasTimeout: boolean;
  playerIndex: number | null;
  lastError: string | null;
  /** True while the server is paused for an update; the last move is being resent. */
  updating: boolean;
  kicked: boolean;
  sessionExpired: boolean;
  /** The seat belongs to an account and nobody is signed in. Signing in goes back to it. */
  signInNeeded: boolean;
  pendingClearColumns: PendingColumnClear[] | null;
  roundReady: boolean[] | null;
  /** Per seat, the bot playing it (null for humans). */
  seatBots: (SeatBot | null)[];
  /** The finished game's `local_ref`, for a player whose account may share it. */
  replayRef: string | null;
  reconnectAttempt: number;
  maxReconnectAttempts: number;
  applyAction: (action: PlayerAction) => void;
  configureSlot: (slot: number, playerType: string) => void;
  setNumPlayers: (numPlayers: number) => void;
  setRules: (rules: string) => void;
  setTurnTimer: (secs: number | null) => void;
  kickPlayer: (slot: number) => void;
  banPlayer: (slot: number) => void;
  promoteHost: (slot: number) => void;
  startGame: () => void;
  continueRound: () => void;
  readyForNextRound: () => void;
  setReady: (ready: boolean) => void;
  playAgain: () => void;
  returnToLobby: () => void;
  disconnect: () => void;
  retryConnect: () => void;
}

export function useOnlineGame(
  roomCode: string | null,
  sessionToken: string | null,
  playerIndex: number | null,
  /** Party rooms reconnect as soon as the player returns to the page. */
  isParty = false,
): UseOnlineGameReturn {
  const [connectionStatus, setConnectionStatus] = useState<ConnectionStatus>('disconnected');
  const [roomState, setRoomState] = useState<RoomLobbyState | null>(null);
  const [gameState, setGameState] = useState<InteractiveGameState | null>(null);
  const [turnDeadlineSecs, setTurnDeadlineSecs] = useState<number | null>(null);
  const [deadlineKey, setDeadlineKey] = useState(0);
  const [wasTimeout, setWasTimeout] = useState(false);
  const [lastError, setLastError] = useState<string | null>(null);
  const [kicked, setKicked] = useState(false);
  const [sessionExpired, setSessionExpired] = useState(false);
  const [pendingClearColumns, setPendingClearColumns] = useState<PendingColumnClear[] | null>(null);
  const [roundReady, setRoundReady] = useState<boolean[] | null>(null);
  const [seatBots, setSeatBots] = useState<(SeatBot | null)[]>([]);
  const [replayRef, setReplayRef] = useState<string | null>(null);
  const [reconnectAttempt, setReconnectAttempt] = useState(0);
  const [updating, setUpdating] = useState(false);
  const lastResendableRef = useRef<{ type: string; [key: string]: unknown } | null>(null);
  const resendTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const messageCountRef = useRef(0);
  const replacedRef = useRef(false);
  const reconnectTimeoutRef = useRef<ReturnType<typeof setTimeout>>(undefined);
  const reconnectAttemptRef = useRef(0);
  const pendingClearTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const connectAbortRef = useRef<AbortController | null>(null);
  const { accessToken } = useAuth();
  const shared = useSharedAccount();
  // Account-bound seats have no room session token; they authenticate the
  // socket with a first-frame Hello carrying a game-scoped accounts token.
  const accountSession = shared.enabled && sessionToken === ACCOUNT_SESSION;
  const accountId = accountSession ? shared.account?.id : undefined;
  const signInNeeded = accountSession && shared.signedOut;
  /** The server refused the account once; a second time in a row is final. */
  const refusedRef = useRef(false);
  /** The next attempt needs a new token: the server could not check the last one. */
  const renewTokenRef = useRef(false);
  const getGameTokenRef = useRef(shared.getGameToken);
  getGameTokenRef.current = shared.getGameToken;

  const send = useCallback((msg: { type: string; [key: string]: unknown }) => {
    const ws = wsRef.current;
    if (ws && ws.readyState === WebSocket.OPEN) {
      if (RESENDABLE_TYPES.has(msg.type)) lastResendableRef.current = msg;
      ws.send(JSON.stringify(msg));
    }
  }, []);

  const clearPaused = useCallback(() => {
    if (resendTimeoutRef.current) {
      clearTimeout(resendTimeoutRef.current);
      resendTimeoutRef.current = null;
    }
    lastResendableRef.current = null;
    setUpdating(false);
  }, []);

  const connect = useCallback(() => {
    if (!roomCode || !sessionToken) return;

    // Cancel any in-flight validation fetch from a previous connect attempt
    connectAbortRef.current?.abort();
    const abortController = new AbortController();
    connectAbortRef.current = abortController;

    setConnectionStatus('connecting');

    // Validate the session before attempting WebSocket connection.
    // This detects stale tokens (e.g. after server restart) without relying on
    // browser WebSocket error codes, which don't expose HTTP status.
    const encodedToken = encodeURIComponent(sessionToken);
    const validated = accountSession
      ? getGameTokenRef.current(renewTokenRef.current).then(() => (isParty
        ? fetch(`${API}/rooms/${roomCode}`, { signal: abortController.signal })
        : new Response(null, { status: 200 })))
      : fetch(`${API}/rooms/${roomCode}/validate-session?token=${encodedToken}`, {
        signal: abortController.signal,
      });
    validated
      .then((res) => {
        if (abortController.signal.aborted) return;

        if (res.status === 401 || (accountSession && res.status === 404)) {
          // Session is invalid — stop reconnecting
          setSessionExpired(true);
          setConnectionStatus('disconnected');
          reconnectAttemptRef.current = 999;
          setReconnectAttempt(999);
          return;
        }

        if (!res.ok) {
          // Non-auth error (404, 500, etc.) — treat as transient, retry with backoff
          setConnectionStatus('disconnected');
          const attempt = reconnectAttemptRef.current;
          if (attempt < MAX_RECONNECT_ATTEMPTS) {
            const delay = Math.min(1000 * Math.pow(2, attempt), 30000);
            reconnectTimeoutRef.current = setTimeout(() => {
              reconnectAttemptRef.current++;
              setReconnectAttempt(reconnectAttemptRef.current);
              connect();
            }, delay);
          }
          return;
        }

        if (abortController.signal.aborted) return;

        const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
        let wsUrl = accountSession
          ? `${protocol}//${window.location.host}${API}/rooms/${roomCode}/ws`
          : `${protocol}//${window.location.host}${API}/rooms/${roomCode}/ws?token=${encodedToken}`;
        if (accessToken && !accountSession) {
          wsUrl += `&access_token=${encodeURIComponent(accessToken)}`;
        }
        const ws = new WebSocket(wsUrl);

        ws.onopen = () => {
          if (accountSession) {
            getGameTokenRef.current()
              .then((token) => {
                if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ type: 'Hello', token }));
              })
              .catch(() => ws.close());
          }
          setConnectionStatus('connected');
          setLastError(null);
          // An account's seat is only connected once the server says Welcome.
          if (!accountSession) {
            reconnectAttemptRef.current = 0;
            setReconnectAttempt(0);
          }
        };

        ws.onmessage = (event) => {
          messageCountRef.current++;
          let rawMessage: unknown;

          try {
            rawMessage = JSON.parse(event.data);
          } catch {
            setLastError('Received invalid JSON from server.');
            return;
          }

          const parsedMessage = ServerMessageSchema.safeParse(rawMessage);
          if (!parsedMessage.success) {
            if (import.meta.env.DEV) {
              console.error('[WS] Invalid server message:', JSON.stringify(rawMessage).slice(0, 1000), parsedMessage.error.issues);
            }
            setLastError('Received invalid server message.');
            return;
          }

          const msg: ServerMessage = parsedMessage.data;

          if (msg.type === 'Paused') {
            setUpdating(true);
            if (resendTimeoutRef.current) clearTimeout(resendTimeoutRef.current);
            resendTimeoutRef.current = setTimeout(() => {
              resendTimeoutRef.current = null;
              const pending = lastResendableRef.current;
              if (pending && wsRef.current === ws && ws.readyState === WebSocket.OPEN) {
                ws.send(JSON.stringify(pending));
              }
            }, msg.retry_after_ms);
            return;
          }
          if (
            msg.type === 'RoomState' || msg.type === 'GameState' || msg.type === 'ActionApplied' ||
            msg.type === 'BotAction' || msg.type === 'TimeoutAction' || msg.type === 'Error'
          ) {
            clearPaused();
          }

          if ('state' in msg && msg.state && 'action_needed' in msg.state) {
            const an = msg.state.action_needed;
            if (an.type === 'RoundOver' || an.type === 'GameOver') {
              if (import.meta.env.DEV) {
                console.debug(`[WS] ${msg.type} → ${an.type}`, {
                  action_needed: an,
                  boards_lengths: msg.state.boards.map(b => b.length),
                  num_players: msg.state.num_players,
                  current_player: msg.state.current_player,
                });
              }
            }
          }

          if ('state' in msg) setReplayRef(('replay_ref' in msg && msg.replay_ref) || null);

          switch (msg.type) {
            case 'RoomState':
              setRoomState(msg.state);
              setGameState(null);
              setRoundReady(null);
              break;
            case 'GameState':
              if (pendingClearTimeoutRef.current) {
                clearTimeout(pendingClearTimeoutRef.current);
                pendingClearTimeoutRef.current = null;
              }
              setPendingClearColumns(null);
              setGameState(msg.state);
              setSeatBots((msg.bots ?? []).map(b => b && { strategy: b.strategy, standIn: b.stand_in }));
              setTurnDeadlineSecs(msg.turn_deadline_secs ?? null);
              if (msg.turn_deadline_secs != null) setDeadlineKey(k => k + 1);
              setRoundReady(msg.round_ready ?? null);
              setWasTimeout(false);
              break;
            case 'ActionApplied':
            case 'BotAction': {
              setRoundReady(msg.round_ready ?? null);
              const isFlipClear = msg.action.type === 'DiscardAndFlip' && msg.state.last_column_clears.length > 0;
              if (isFlipClear) {
                const preClearState = buildPreClearState(msg.state);
                const clearCols = msg.state.last_column_clears.map(c => ({
                  playerIndex: c.player_index,
                  column: c.column,
                }));
                setPendingClearColumns(clearCols);
                setGameState(preClearState);
                setTurnDeadlineSecs(msg.turn_deadline_secs ?? null);
                if (msg.turn_deadline_secs != null) setDeadlineKey(k => k + 1);
                setWasTimeout(false);
                if (pendingClearTimeoutRef.current) clearTimeout(pendingClearTimeoutRef.current);
                pendingClearTimeoutRef.current = setTimeout(() => {
                  setPendingClearColumns(null);
                  setGameState(msg.state);
                  pendingClearTimeoutRef.current = null;
                }, COLUMN_CLEAR_DELAY_MS);
              } else {
                setGameState(msg.state);
                setTurnDeadlineSecs(msg.turn_deadline_secs ?? null);
                if (msg.turn_deadline_secs != null) setDeadlineKey(k => k + 1);
                setWasTimeout(false);
              }
              break;
            }
            case 'TimeoutAction': {
              setRoundReady(msg.round_ready ?? null);
              const isFlipClearTimeout = msg.action.type === 'DiscardAndFlip' && msg.state.last_column_clears.length > 0;
              if (isFlipClearTimeout) {
                const preClearState = buildPreClearState(msg.state);
                const clearCols = msg.state.last_column_clears.map(c => ({
                  playerIndex: c.player_index,
                  column: c.column,
                }));
                setPendingClearColumns(clearCols);
                setGameState(preClearState);
                setTurnDeadlineSecs(msg.turn_deadline_secs ?? null);
                if (msg.turn_deadline_secs != null) setDeadlineKey(k => k + 1);
                setWasTimeout(true);
                if (pendingClearTimeoutRef.current) clearTimeout(pendingClearTimeoutRef.current);
                pendingClearTimeoutRef.current = setTimeout(() => {
                  setPendingClearColumns(null);
                  setGameState(msg.state);
                  pendingClearTimeoutRef.current = null;
                }, COLUMN_CLEAR_DELAY_MS);
              } else {
                setGameState(msg.state);
                setTurnDeadlineSecs(msg.turn_deadline_secs ?? null);
                if (msg.turn_deadline_secs != null) setDeadlineKey(k => k + 1);
                setWasTimeout(true);
              }
              break;
            }
            case 'PlayerJoined':
              setRoomState(prev => {
                if (!prev) return prev;
                const players = [...prev.players];
                players[msg.player_index] = {
                  ...players[msg.player_index],
                  name: msg.name,
                  player_type: { kind: 'Human' },
                  connected: true,
                };
                return { ...prev, players };
              });
              break;
            case 'PlayerLeft':
              setRoomState(prev => {
                if (!prev) return prev;
                const players = [...prev.players];
                players[msg.player_index] = {
                  ...players[msg.player_index],
                  connected: false,
                };
                return { ...prev, players };
              });
              break;
            case 'PlayerReconnected':
              setRoomState(prev => {
                if (!prev) return prev;
                const players = [...prev.players];
                players[msg.player_index] = {
                  ...players[msg.player_index],
                  connected: true,
                };
                return { ...prev, players };
              });
              break;
            case 'Kicked':
              setKicked(true);
              setLastError(msg.reason);
              // Stop reconnecting
              reconnectAttemptRef.current = 999;
              break;
            case 'Error':
              setLastError(msg.message);
              break;
            case 'Pong':
            case 'ActionAppliedDelta':
              // Delta messages are ignored — we use the full state from ActionApplied/BotAction
              break;
            case 'PlayerConvertedToBot':
              setRoomState(prev => {
                if (!prev) return prev;
                const players = [...prev.players];
                players[msg.slot] = {
                  ...players[msg.slot],
                  name: msg.name,
                  player_type: { kind: 'Bot', strategy: 'Random' },
                  connected: false,
                };
                return { ...prev, players };
              });
              break;
            case 'Welcome':
              refusedRef.current = false;
              renewTokenRef.current = false;
              reconnectAttemptRef.current = 0;
              setReconnectAttempt(0);
              break;
            case 'ServerShutdown':
              setLastError('Server is shutting down. Please reconnect shortly.');
              break;
          }
        };

        ws.onclose = (event) => {
          // Closed from this side: whatever closed it decides what comes next.
          if (abortController.signal.aborted) return;
          setConnectionStatus('disconnected');
          wsRef.current = null;
          clearPaused();

          // The account may only have signed out, or its token may be outdated.
          if (event.code === WS_CLOSE_ACCOUNT_REVOKED && accountSession && !refusedRef.current) {
            refusedRef.current = true;
            void getGameTokenRef.current(true).catch(() => {}).then(() => {
              if (connectAbortRef.current === abortController && !abortController.signal.aborted) connect();
            });
            return;
          }

          // Session expired close code — stop reconnecting immediately
          if (event.code === WS_CLOSE_SESSION_EXPIRED || event.code === WS_CLOSE_ACCOUNT_REVOKED) {
            setSessionExpired(true);
            reconnectAttemptRef.current = 999;
            setReconnectAttempt(999);
            return;
          }

          if (event.code === WS_CLOSE_REPLACED) {
            replacedRef.current = true;
            setLastError('This game is open in another tab or on another device. Select Retry to play here.');
            reconnectAttemptRef.current = MAX_RECONNECT_ATTEMPTS;
            setReconnectAttempt(MAX_RECONNECT_ATTEMPTS);
            return;
          }

          // Planned restart: reconnect promptly without spending a retry.
          if (event.code === WS_CLOSE_SERVICE_RESTART && reconnectAttemptRef.current < MAX_RECONNECT_ATTEMPTS) {
            reconnectTimeoutRef.current = setTimeout(connect, SERVICE_RESTART_RECONNECT_MS);
            return;
          }

          if (event.code === WS_CLOSE_TRY_AGAIN) renewTokenRef.current = true;

          // Exponential backoff reconnection for network failures
          const attempt = reconnectAttemptRef.current;
          if (attempt < MAX_RECONNECT_ATTEMPTS) {
            const delay = Math.min(1000 * Math.pow(2, attempt), 30000);
            reconnectTimeoutRef.current = setTimeout(() => {
              reconnectAttemptRef.current++;
              setReconnectAttempt(reconnectAttemptRef.current);
              connect();
            }, delay);
          }
        };

        ws.onerror = () => {
          // onclose will fire after this
        };

        wsRef.current = ws;
      })
      .catch((err) => {
        // Ignore aborted requests (from cleanup/disconnect)
        if (err instanceof DOMException && err.name === 'AbortError') return;
        // Network error on validation fetch — treat as temporary, retry with backoff
        setConnectionStatus('disconnected');
        const attempt = reconnectAttemptRef.current;
        if (attempt < MAX_RECONNECT_ATTEMPTS) {
          const delay = Math.min(1000 * Math.pow(2, attempt), 30000);
          reconnectTimeoutRef.current = setTimeout(() => {
            reconnectAttemptRef.current++;
            setReconnectAttempt(reconnectAttemptRef.current);
            connect();
          }, delay);
        }
      });
  }, [roomCode, sessionToken, accessToken, accountSession, isParty, clearPaused]);

  // Connect when we have room code and token
  useEffect(() => {
    if (signInNeeded) {
      setConnectionStatus('disconnected');
    } else if (roomCode && sessionToken) {
      if (accountSession) {
        refusedRef.current = false;
        reconnectAttemptRef.current = 0;
        setReconnectAttempt(0);
        setSessionExpired(false);
      }
      connect();
    }
    return () => {
      connectAbortRef.current?.abort();
      if (reconnectTimeoutRef.current) {
        clearTimeout(reconnectTimeoutRef.current);
      }
      if (pendingClearTimeoutRef.current) {
        clearTimeout(pendingClearTimeoutRef.current);
        pendingClearTimeoutRef.current = null;
      }
      if (resendTimeoutRef.current) {
        clearTimeout(resendTimeoutRef.current);
        resendTimeoutRef.current = null;
      }
      if (wsRef.current) {
        wsRef.current.close();
        wsRef.current = null;
      }
    };
  }, [roomCode, sessionToken, connect, accountSession, accountId, signInNeeded]);

  // Keepalive ping every 30 seconds
  useEffect(() => {
    if (connectionStatus !== 'connected') return;
    const interval = setInterval(() => {
      send({ type: 'Ping' });
    }, 30000);
    return () => clearInterval(interval);
  }, [connectionStatus, send]);

  const applyAction = useCallback((action: PlayerAction) => {
    send({ type: 'Action', action });
  }, [send]);

  const configureSlot = useCallback((slot: number, playerType: string) => {
    send({ type: 'ConfigureSlot', slot, player_type: playerType });
  }, [send]);

  const setNumPlayers = useCallback((numPlayers: number) => {
    send({ type: 'SetNumPlayers', num_players: numPlayers });
  }, [send]);

  const setRules = useCallback((rules: string) => {
    send({ type: 'SetRules', rules });
  }, [send]);

  const setTurnTimer = useCallback((secs: number | null) => {
    send({ type: 'SetTurnTimer', secs });
  }, [send]);

  const kickPlayer = useCallback((slot: number) => {
    send({ type: 'KickPlayer', slot });
  }, [send]);

  const banPlayer = useCallback((slot: number) => {
    send({ type: 'BanPlayer', slot });
  }, [send]);

  const promoteHost = useCallback((slot: number) => {
    send({ type: 'PromoteHost', slot });
  }, [send]);

  const startGame = useCallback(() => {
    send({ type: 'StartGame' });
  }, [send]);

  const continueRound = useCallback(() => {
    send({ type: 'ContinueRound' });
  }, [send]);

  const readyForNextRound = useCallback(() => {
    send({ type: 'ReadyForNextRound' });
  }, [send]);

  const setReady = useCallback((ready: boolean) => {
    send({ type: 'SetReady', ready });
  }, [send]);

  const playAgain = useCallback(() => {
    send({ type: 'PlayAgain' });
  }, [send]);

  const returnToLobby = useCallback(() => {
    send({ type: 'ReturnToLobby' });
  }, [send]);

  const disconnect = useCallback(() => {
    reconnectAttemptRef.current = 999; // Prevent reconnect
    setReconnectAttempt(999);
    connectAbortRef.current?.abort();
    if (reconnectTimeoutRef.current) {
      clearTimeout(reconnectTimeoutRef.current);
    }
    if (pendingClearTimeoutRef.current) {
      clearTimeout(pendingClearTimeoutRef.current);
      pendingClearTimeoutRef.current = null;
    }
    if (wsRef.current) {
      wsRef.current.close();
      wsRef.current = null;
    }
    setConnectionStatus('disconnected');
    setRoomState(null);
    setGameState(null);
    setTurnDeadlineSecs(null);
    setDeadlineKey(0);
    setWasTimeout(false);
    setLastError(null);
    setKicked(false);
    setSessionExpired(false);
    setPendingClearColumns(null);
    setRoundReady(null);
    setReplayRef(null);
    clearPaused();
  }, [clearPaused]);

  const retryConnect = useCallback(() => {
    clearTimeout(reconnectTimeoutRef.current);
    replacedRef.current = false;
    reconnectAttemptRef.current = 0;
    setReconnectAttempt(0);
    connect();
  }, [connect]);

  // Phones suspend the page while the player is in another app: on return,
  // reconnect at once instead of waiting out the backoff (or after it gave up).
  useEffect(() => {
    if (!isParty || !roomCode || !sessionToken || signInNeeded) return;
    let pingTimeout: ReturnType<typeof setTimeout> | undefined;
    const wake = () => {
      // Above the maximum: kicked, expired or left, so there is nothing to resume.
      const stopped = replacedRef.current || reconnectAttemptRef.current > MAX_RECONNECT_ATTEMPTS;
      if (document.visibilityState === 'hidden' || stopped) return;
      const ws = wsRef.current;
      if (!ws) {
        retryConnect();
        return;
      }
      // The socket can look open although the server dropped it long ago.
      const seen = messageCountRef.current;
      send({ type: 'Ping' });
      clearTimeout(pingTimeout);
      pingTimeout = setTimeout(() => {
        if (wsRef.current !== ws || messageCountRef.current !== seen) return;
        ws.onclose = null;
        ws.close();
        wsRef.current = null;
        retryConnect();
      }, WAKE_PING_TIMEOUT_MS);
    };
    document.addEventListener('visibilitychange', wake);
    window.addEventListener('online', wake);
    window.addEventListener('pageshow', wake);
    return () => {
      clearTimeout(pingTimeout);
      document.removeEventListener('visibilitychange', wake);
      window.removeEventListener('online', wake);
      window.removeEventListener('pageshow', wake);
    };
  }, [isParty, roomCode, sessionToken, signInNeeded, retryConnect, send]);

  return {
    connectionStatus,
    roomState,
    gameState,
    turnDeadlineSecs,
    deadlineKey,
    wasTimeout,
    playerIndex,
    lastError,
    updating,
    kicked,
    sessionExpired,
    signInNeeded,
    pendingClearColumns,
    roundReady,
    seatBots,
    replayRef,
    reconnectAttempt,
    maxReconnectAttempts: MAX_RECONNECT_ATTEMPTS,
    applyAction,
    configureSlot,
    setNumPlayers,
    setRules,
    setTurnTimer,
    kickPlayer,
    banPlayer,
    promoteHost,
    startGame,
    continueRound,
    readyForNextRound,
    setReady,
    playAgain,
    returnToLobby,
    disconnect,
    retryConnect,
  };
}
