import { useCallback, useEffect, useMemo, useState } from 'react';
import { Link, Navigate, useLocation, useNavigate, useParams } from 'react-router-dom';
import { Wifi, WifiOff } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Notice } from '@/components/ui/notice';
import { Card, CardContent } from '@/components/ui/card';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from '@/components/ui/dialog';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Badge } from '@/components/ui/badge';
import { RoundScorecard } from '@/components/round-scorecard';
import { SeatName } from '@/components/seat-name';
import { ShareReplay } from '@/components/share-replay';
import { GameBar, LeaveGame } from '@/components/table/game-bar';
import { GameTable } from '@/components/table/game-table';
import { Results } from '@/components/table/results';
import { viewOfGame } from '@/components/table/view';
import { GameErrorBoundary } from '@/components/game-error-boundary';
import { cn } from '@/lib/utils';
import { useAuth } from '@/contexts/auth-context';
import { ACCOUNT_SESSION, accountsClient, useSharedAccount } from '@/lib/shared-accounts';
import {
  fetchAsPlayer,
  forgetOnlineSession,
  leaveCurrentRoom,
  loadOnlineSession,
  partyForRoom,
  rememberPlayerName,
  responseError,
  ROOM_CODE_LENGTH,
  roomCodeIn,
  roomHeaders,
  setCurrentRoom,
  storeOnlineSession,
  type PartyReturn,
} from '@/lib/online-session';
import { FindMatch } from '@/components/find-match';
import {
  useOnlineGame,
  type RoomLobbyState,
  type ConnectionStatus,
} from '@/hooks/use-online-game';
import type { RoundRecord } from '@/hooks/use-interactive-game';
import type { InteractiveGameState, PartySeat } from '@/types';
import { useGameScreen } from '@/lib/game-screen';
import { API, BASE, roomPath } from '@/lib/paths';

// --- API helpers ---

/** With a shared-account bearer the server binds the seat to the account and mints no session token. */
async function createRoom(playerName: string, numPlayers: number, rules: string, bearer: string | null = null) {
  const res = await fetchAsPlayer(`${API}/rooms`, {
    method: 'POST',
    headers: roomHeaders(bearer),
    body: JSON.stringify({ player_name: playerName, num_players: numPlayers, rules }),
  });
  if (!res.ok) throw await responseError(res);
  return res.json() as Promise<{ room_code: string; session_token: string | null; player_index: number }>;
}

async function joinRoom(code: string, playerName: string, bearer: string | null = null) {
  const res = await fetchAsPlayer(`${API}/rooms/${code}/join`, {
    method: 'POST',
    headers: roomHeaders(bearer),
    body: JSON.stringify({ player_name: playerName }),
  });
  if (!res.ok) throw await responseError(res);
  return res.json() as Promise<{ session_token: string | null; player_index: number }>;
}

// --- Main Route ---

/** `/play/online/:roomCode`: where rooms used to be. */
export function OldRoomRoute() {
  const { roomCode = '' } = useParams<{ roomCode: string }>();
  return <Navigate to={roomPath(roomCode)} replace />;
}

/** How long a room link waits to learn who is signed in. */
const ACCOUNT_WAIT_MS = 2000;

/**
 * `/play/online`, and `/rooms/:roomCode` for one room. The accounts service
 * links to rooms from turn alerts and matched games, and its alerts look for
 * exactly that address among the open pages, so a room stays on it.
 */
export default function PlayOnlineRoute() {
  const { roomCode: urlRoomCode } = useParams<{ roomCode?: string }>();
  const navigate = useNavigate();
  const { backendAvailable } = useAuth();
  const shared = useSharedAccount();
  const sharedSignedIn = shared.account != null;
  const getGameToken = shared.getGameToken;
  const accountBearer = useCallback(
    () => (sharedSignedIn ? getGameToken() : Promise.resolve(null)),
    // getGameToken is recreated each render; the signed-in flag is what matters.
    [sharedSignedIn],
  );

  const [taken, setTaken] = useState<PartySeat | null>(null);
  const seat = useMemo(
    () => (taken && (!urlRoomCode || taken.room_code === urlRoomCode) ? taken : loadOnlineSession(urlRoomCode)),
    [taken, urlRoomCode],
  );
  const roomCode = seat?.room_code ?? null;
  const playerIndex = seat?.player_index ?? null;

  const takeSeat = useCallback((room_code: string, joined: { session_token?: string | null; player_index: number }) => {
    const seat = {
      room_code,
      session_token: joined.session_token ?? ACCOUNT_SESSION,
      player_index: joined.player_index,
    };
    storeOnlineSession(seat);
    setTaken(seat);
    navigate(roomPath(room_code), { replace: true });
  }, [navigate]);

  const partyId = useMemo(() => partyForRoom(roomCode), [roomCode]);
  const game = useOnlineGame(roomCode, seat?.session_token ?? null, playerIndex, partyId != null);

  // A party player whose seat was released while they were away joins again.
  const { pathname, state: locationState } = useLocation();
  const rejoined = (locationState as PartyReturn | null)?.rejoined ?? false;
  const inRoom = game.roomState != null || game.gameState != null;
  const seatLost = partyId != null && game.sessionExpired;
  useEffect(() => {
    if (seatLost) {
      const state: PartyReturn = { rejoin: rejoined ? 'failed' : 'auto' };
      navigate(`/party/${partyId}`, { replace: true, state });
    } else if (rejoined && inRoom) {
      navigate(pathname, { replace: true, state: null });
    }
  }, [seatLost, rejoined, inRoom, partyId, pathname, navigate]);

  // Opening a room makes it the one that `/play/online` goes back to.
  useEffect(() => {
    if (!roomCode) return;
    setCurrentRoom(roomCode);
    if (!urlRoomCode) navigate(roomPath(roomCode), { replace: true });
  }, [roomCode, urlRoomCode, navigate]);

  const [formError, setFormError] = useState<string | null>(null);

  // A room link without a seat in this tab. The signed-in account may have one,
  // from another device or tab, and goes straight back to it.
  const [waited, setWaited] = useState(false);
  const [looked, setLooked] = useState(false);
  const accountKnown = shared.settled || waited;
  useEffect(() => {
    const timer = setTimeout(() => setWaited(true), ACCOUNT_WAIT_MS);
    return () => clearTimeout(timer);
  }, []);
  const seated = seat != null;
  const sharedName = shared.account?.name ?? null;
  useEffect(() => {
    if (!urlRoomCode || seated || !accountKnown) return;
    let canceled = false;
    const look = async (): Promise<string | null> => {
      const res = await fetch(`${API}/rooms/${encodeURIComponent(urlRoomCode)}`);
      if (res.status === 404) return `Room "${urlRoomCode}" does not exist. The game may be over.`;
      if (!res.ok) return (await responseError(res)).message;
      const { matchmade } = await res.json() as { matchmade?: boolean };
      if (!sharedName) {
        return matchmade ? 'This is a matched game. Sign in with the account that was matched to join.' : null;
      }
      const bearer = await accountBearer();
      if (matchmade) {
        const joined = await joinRoom(urlRoomCode, sharedName, bearer);
        if (!canceled) takeSeat(urlRoomCode, joined);
        return null;
      }
      const mine = await fetchAsPlayer(`${API}/me/rooms`, { headers: roomHeaders(bearer) });
      if (mine.status === 503) return (await responseError(mine)).message;
      const rooms = mine.ok ? await mine.json() as { room_code: string; player_index: number }[] : [];
      const own = rooms.find(room => room.room_code === urlRoomCode);
      if (own && !canceled) takeSeat(urlRoomCode, { player_index: own.player_index });
      return null;
    };
    look()
      .catch((e: unknown) => (e instanceof TypeError || !(e instanceof Error)
        ? 'Could not reach the server. Are you online?'
        : e.message))
      .then(error => {
        if (canceled) return;
        setFormError(error);
        setLooked(true);
      });
    return () => { canceled = true; };
  }, [urlRoomCode, seated, accountKnown, sharedName, accountBearer, takeSeat]);

  const handleCreate = useCallback(async (playerName: string, numPlayers: number, rules: string) => {
    setFormError(null);
    try {
      const result = await createRoom(playerName, numPlayers, rules, await accountBearer());
      rememberPlayerName(playerName);
      takeSeat(result.room_code, result);
    } catch (e) {
      setFormError(e instanceof Error ? e.message : 'Failed to create room');
    }
  }, [accountBearer, takeSeat]);

  const handleJoin = useCallback(async (code: string, playerName: string) => {
    setFormError(null);
    try {
      const result = await joinRoom(code, playerName, await accountBearer());
      rememberPlayerName(playerName);
      takeSeat(code, result);
    } catch (e) {
      setFormError(e instanceof Error ? e.message : 'Failed to join room');
    }
  }, [accountBearer, takeSeat]);

  const backToOnlinePlay = useCallback(() => {
    setTaken(null);
    navigate('/play/online', { replace: true });
  }, [navigate]);

  const handleLeave = useCallback(() => {
    game.disconnect();
    if (roomCode) forgetOnlineSession(roomCode);
    backToOnlinePlay();
  }, [game, roomCode, backToOnlinePlay]);

  // Kicked
  if (game.kicked) {
    return (
      <div className="max-w-md mx-auto space-y-4 text-center">
        <h1 className="text-4xl">Kicked from Room</h1>
        <p className="text-muted-foreground">{game.lastError || 'You were removed from the room by the host.'}</p>
        <Button onClick={handleLeave}>Back to Online Play</Button>
      </div>
    );
  }

  if (game.signInNeeded) {
    return (
      <div className="max-w-md mx-auto space-y-4 text-center">
        <h1 className="text-4xl">Sign In to Continue</h1>
        <p className="text-muted-foreground">
          Your seat in room {roomCode} belongs to an account. Sign in to go back to it.
        </p>
        <div className="flex gap-2 justify-center">
          <Button asChild><a href={shared.loginUrl()}>Sign in</a></Button>
          <Button
            variant="outline"
            onClick={() => {
              leaveCurrentRoom();
              backToOnlinePlay();
            }}
          >
            Back to Online Play
          </Button>
        </div>
      </div>
    );
  }

  if (seatLost) return null;

  // Session expired (e.g. after server restart)
  if (game.sessionExpired) {
    return (
      <div className="max-w-md mx-auto space-y-4 text-center">
        <h1 className="text-4xl">Session Expired</h1>
        <p className="text-muted-foreground">
          Your session is no longer valid. This can happen after a server restart.
        </p>
        <p className="text-muted-foreground text-sm">Please create or join a new room to continue playing.</p>
        <Button onClick={handleLeave}>Back to Online Play</Button>
      </div>
    );
  }

  // Not connected to a room yet — show create/join
  if (!backendAvailable) {
    return (
      <div className="max-w-md mx-auto space-y-6">
        <h1 className="text-4xl text-center">Online Play</h1>
        <div className="text-center py-8 text-muted-foreground">
          <p className="text-lg font-medium mb-2">Server unavailable</p>
          <p>Online play requires a connection to the game server.</p>
          <p className="mt-3">
            <Link to="/play" className="underline">Play locally</Link> for offline mode.
          </p>
        </div>
      </div>
    );
  }

  if (!roomCode) {
    if (urlRoomCode && shared.enabled && !looked) {
      return <p className="text-center text-muted-foreground" role="status">Opening the game…</p>;
    }
    return (
      <JoinOrCreate
        key={urlRoomCode}
        initialRoomCode={urlRoomCode || ''}
        onCreate={handleCreate}
        onJoin={handleJoin}
        error={formError}
      />
    );
  }

  if (game.gameState) {
    return (
      <GameErrorBoundary
        fallbackMessage="An error occurred while rendering the game. Check the browser console for details."
      >
        <OnlineGame game={game} state={game.gameState} roomCode={roomCode} playerIndex={playerIndex!} onLeave={handleLeave} />
      </GameErrorBoundary>
    );
  }

  return (
    <div className="space-y-4">
      {!game.roomState && <h1 className="sr-only">Online game</h1>}
      <ConnectionIndicator
        status={game.connectionStatus}
        roomCode={roomCode}
        reconnectAttempt={game.reconnectAttempt}
        maxReconnectAttempts={game.maxReconnectAttempts}
        retryConnect={game.retryConnect}
        onLeave={handleLeave}
      />

      {game.updating && (
        <Notice>Updating… your move will go through in a moment.</Notice>
      )}

      {game.lastError && (
        <Notice kind="problem">{game.lastError}</Notice>
      )}

      {game.roomState && (
        <Lobby
          state={game.roomState}
          playerIndex={playerIndex!}
          onConfigureSlot={game.configureSlot}
          onSetNumPlayers={game.setNumPlayers}
          onSetRules={game.setRules}
          onSetTurnTimer={game.setTurnTimer}
          onKickPlayer={game.kickPlayer}
          onBanPlayer={game.banPlayer}
          onPromoteHost={game.promoteHost}
          onStartGame={game.startGame}
          onSetReady={game.setReady}
          onLeave={handleLeave}
        />
      )}
    </div>
  );
}

// --- Join or Create ---

function JoinOrCreate({
  initialRoomCode,
  onCreate,
  onJoin,
  error,
}: {
  initialRoomCode: string;
  onCreate: (name: string, numPlayers: number, rules: string) => void;
  onJoin: (code: string, name: string) => void;
  error: string | null;
}) {
  const [mode, setMode] = useState<'choose' | 'create' | 'join'>(initialRoomCode ? 'join' : 'choose');
  const { user, isAuthenticated } = useAuth();
  const shared = useSharedAccount();
  const [name, setName] = useState(() => sessionStorage.getItem('skyjo-online-name') || '');
  const [numPlayers, setNumPlayers] = useState(2);
  const [rules, setRules] = useState('Standard');
  const [joinCode, setJoinCode] = useState(initialRoomCode);

  // For authenticated users: use display_name as default if input is empty
  const effectiveName = name.trim()
    || (shared.account ? shared.account.name : '')
    || (isAuthenticated && user ? user.display_name : '');
  const canSubmit = effectiveName.length > 0;

  return (
    <div className="max-w-md mx-auto space-y-6">
      <h1 className="text-4xl text-center">Online Play</h1>

      {error && (
        <Notice kind="problem">{error}</Notice>
      )}

      {shared.enabled && (
        <div className="text-sm text-center text-muted-foreground">
          {shared.account ? (
            <>Playing as <span className="font-medium text-foreground">{shared.account.name}</span></>
          ) : shared.signedOut ? (
            <>
              {initialRoomCode
                ? 'You can join with just a name. If your account already has a seat here, '
                : 'You can play with just a name. To keep your games and stats, '}
              <a href={shared.loginUrl()} className="underline">sign in</a>.
            </>
          ) : shared.settled ? (
            <>Accounts is unavailable right now. You can still play with just a name.</>
          ) : (
            <>Connecting account…</>
          )}
        </div>
      )}

      {mode === 'choose' && accountsClient && shared.account && <FindMatch />}

      {mode === 'choose' && (
        <div className="space-y-3">
          <Button onClick={() => setMode('create')} className="w-full" size="lg">
            Create Room
          </Button>
          <Button onClick={() => setMode('join')} variant="outline" className="w-full" size="lg">
            Join Room
          </Button>
        </div>
      )}

      {mode === 'create' && (
        <Card>
          <CardContent className="space-y-4">
            <h2 className="text-3xl">Create Room</h2>
            <Field label="Your Display Name" hint="This is your player name, visible to everyone in the room.">{control => (
              <Input
                {...control}
                value={name}
                onChange={e => setName(e.target.value)}
                placeholder={isAuthenticated && user ? user.display_name : 'Your Name'}
                maxLength={20}
              />
            )}</Field>
            <Field label="Number of Players" hint="You can change this in the lobby and fill empty slots with bots.">{control => (
              <Select value={numPlayers.toString()} onValueChange={v => setNumPlayers(parseInt(v))}>
                <SelectTrigger className="w-full" {...control}><SelectValue /></SelectTrigger>
                <SelectContent>
                  {[2, 3, 4, 5, 6, 7, 8].map(n => (
                    <SelectItem key={n} value={n.toString()}>{n} players</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}</Field>
            <Field label="Rules">{control => (
              <Select value={rules} onValueChange={setRules}>
                <SelectTrigger className="w-full" {...control}><SelectValue /></SelectTrigger>
                <SelectContent>
                  <SelectItem value="Standard">Standard</SelectItem>
                </SelectContent>
              </Select>
            )}</Field>
            <div className="flex gap-2">
              <Button onClick={() => setMode('choose')} variant="outline">Back</Button>
              <Button
                onClick={() => onCreate(effectiveName, numPlayers, rules)}
                className="flex-1"
                disabled={!canSubmit}
              >
                Create
              </Button>
            </div>
          </CardContent>
        </Card>
      )}

      {mode === 'join' && (
        <Card>
          <CardContent className="space-y-4">
            <h2 className="text-3xl">Join Room</h2>
            <Field label="Your Display Name">{control => (
              <Input
                {...control}
                value={name}
                onChange={e => setName(e.target.value)}
                placeholder={isAuthenticated && user ? user.display_name : 'Your Name'}
                maxLength={20}
              />
            )}</Field>
            <Field label="Room Code" hint="6 letters and numbers. You can also paste the link.">{control => (
              <Input
                {...control}
                className="h-13 font-mono text-2xl font-bold tracking-[0.2em] uppercase placeholder:font-normal"
                value={joinCode}
                onChange={e => setJoinCode(roomCodeIn(e.target.value))}
                autoCapitalize="characters"
                autoComplete="off"
                autoCorrect="off"
                spellCheck={false}
              />
            )}</Field>
            <div className="flex gap-2">
              <Button onClick={() => setMode('choose')} variant="outline">Back</Button>
              <Button
                onClick={() => onJoin(joinCode, effectiveName)}
                className="flex-1"
                disabled={!canSubmit || joinCode.length < ROOM_CODE_LENGTH}
              >
                Join
              </Button>
            </div>
          </CardContent>
        </Card>
      )}

      <p className="text-center text-sm text-muted-foreground">
        Online play requires an internet connection.{' '}
        <Link to="/play" className="underline">Play locally</Link> for offline mode.
      </p>
    </div>
  );
}

// --- Room Timer ---

function RoomTimer({ initialSecs }: { initialSecs: number }) {
  const [secs, setSecs] = useState(initialSecs);

  useEffect(() => {
    setSecs(initialSecs);
  }, [initialSecs]);

  const isActive = secs > 0;
  useEffect(() => {
    if (!isActive) return;
    const id = setInterval(() => setSecs(s => Math.max(0, s - 1)), 1000);
    return () => clearInterval(id);
  }, [isActive]);

  const mins = Math.floor(secs / 60);
  const seconds = secs % 60;
  const isLow = secs < 5 * 60;

  return (
    <p className={cn(
      'text-xs mt-1',
      isLow ? 'text-destructive' : 'text-muted-foreground',
    )}>
      Room expires in {mins}:{seconds.toString().padStart(2, '0')}
    </p>
  );
}

// --- Connection Indicator ---

function ConnectionIndicator({
  status,
  roomCode,
  reconnectAttempt,
  maxReconnectAttempts,
  retryConnect,
  onLeave,
}: {
  status: ConnectionStatus;
  roomCode: string;
  reconnectAttempt: number;
  maxReconnectAttempts: number;
  retryConnect: () => void;
  onLeave: () => void;
}) {
  const isReconnecting = (status === 'connecting' || status === 'disconnected') && reconnectAttempt > 0 && reconnectAttempt <= maxReconnectAttempts;
  const failedAllRetries = status === 'disconnected' && reconnectAttempt === maxReconnectAttempts;

  return (
    <div className="space-y-1">
      <div className="flex flex-wrap items-center gap-2 text-sm">
        <div className={cn(
          'w-2 h-2 rounded-full',
          status === 'connected' && 'bg-low',
          status === 'connecting' && 'bg-mid animate-pulse',
          status === 'disconnected' && 'bg-high',
        )} />
        <span className="text-muted-foreground">
          {status === 'connected' && 'Connected'}
          {isReconnecting && `Reconnecting… (attempt ${reconnectAttempt}/${maxReconnectAttempts})`}
          {failedAllRetries && 'Connection failed'}
          {status === 'disconnected' && reconnectAttempt === 0 && 'Disconnected'}
          {status === 'connecting' && reconnectAttempt === 0 && 'Connecting…'}
        </span>
        <Badge variant="outline" className="font-mono ml-auto">
          {roomCode}
        </Badge>
        <Button
          variant="ghost"
          size="sm"
          onClick={() => navigator.clipboard.writeText(roomCode)}
        >
          Copy Code
        </Button>
        <Button
          variant="ghost"
          size="sm"
          onClick={() => navigator.clipboard.writeText(`${window.location.origin}${BASE}${roomPath(roomCode)}`)}
        >
          Copy Link
        </Button>
      </div>
      {(isReconnecting || failedAllRetries) && (
        <div className="flex items-center gap-2 text-xs text-muted-foreground pl-4">
          {failedAllRetries && (
            <Button variant="outline" size="sm" className="text-sm" onClick={retryConnect}>
              Retry
            </Button>
          )}
          <Button variant="ghost" size="sm" className="text-sm" onClick={onLeave}>
            Leave Game
          </Button>
        </div>
      )}
    </div>
  );
}

// --- Lobby ---

const TURN_TIMER_OPTIONS: { value: string; label: string }[] = [
  { value: '30', label: '30s' },
  { value: '60', label: '60s' },
  { value: '90', label: '90s' },
  { value: '120', label: '120s' },
  { value: 'unlimited', label: 'Unlimited' },
];

function Lobby({
  state,
  playerIndex,
  onConfigureSlot,
  onSetNumPlayers,
  onSetRules,
  onSetTurnTimer,
  onKickPlayer,
  onBanPlayer,
  onPromoteHost,
  onStartGame,
  onSetReady,
  onLeave,
}: {
  state: RoomLobbyState;
  playerIndex: number;
  onConfigureSlot: (slot: number, playerType: string) => void;
  onSetNumPlayers: (n: number) => void;
  onSetRules: (rules: string) => void;
  onSetTurnTimer: (secs: number | null) => void;
  onKickPlayer: (slot: number) => void;
  onBanPlayer: (slot: number) => void;
  onPromoteHost: (slot: number) => void;
  onStartGame: () => void;
  onSetReady: (ready: boolean) => void;
  onLeave: () => void;
}) {
  const matchmade = state.matchmaking != null;
  // A matchmade room has no host: it starts on its own once everyone connects.
  const isCreator = !matchmade && playerIndex === state.creator;
  const hasEmptySlots = state.players.some(p => p.player_type.kind === 'Empty');
  const hasDisconnectedHuman = state.players.some(
    p => p.player_type.kind === 'Human' && !p.connected
  );
  const notAllReady = state.players.some(p => p.player_type.kind !== 'Empty' && !p.ready);
  const cantStart = hasEmptySlots || hasDisconnectedHuman || notAllReady;
  const [banConfirmSlot, setBanConfirmSlot] = useState<number | null>(null);

  return (
    <Card>
      <CardContent className="space-y-4">
        <div className="text-center">
          <h1 className="text-3xl">Room {state.room_code}</h1>
          <p className="text-sm text-muted-foreground">
            {state.rules} rules
          </p>
          {state.matchmaking && (
            <p className="text-sm">
              {state.matchmaking.rated ? 'Rated' : 'Casual'} match ·{' '}
              {state.matchmaking.starting
                ? 'starting…'
                : `starts when everyone has joined (${state.matchmaking.join_secs_remaining}s left)`}
            </p>
          )}
          {!matchmade && state.idle_timeout_secs != null && (
            <RoomTimer initialSecs={state.idle_timeout_secs} />
          )}
        </div>

        {/* Room config (creator only) */}
        {isCreator && (
          <div className="flex items-center gap-4 justify-center flex-wrap">
            <div className="flex max-w-full flex-wrap items-center gap-2">
              <label className="text-sm font-medium">Players:</label>
              <Select
                value={state.num_players.toString()}
                onValueChange={v => onSetNumPlayers(parseInt(v))}
              >
                <SelectTrigger className="w-20" aria-label="Number of players">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {[2, 3, 4, 5, 6, 7, 8].map(n => (
                    <SelectItem key={n} value={n.toString()}>{n}</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="flex max-w-full flex-wrap items-center gap-2">
              <label className="text-sm font-medium">Rules:</label>
              <Select
                value={state.rules}
                onValueChange={onSetRules}
              >
                <SelectTrigger className="w-32" aria-label="Rules">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {state.available_rules.map(r => (
                    <SelectItem key={r} value={r}>{r}</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="flex max-w-full flex-wrap items-center gap-2">
              <label className="text-sm font-medium">Turn Timer:</label>
              <Select
                value={state.turn_timer_secs?.toString() ?? 'unlimited'}
                onValueChange={v => onSetTurnTimer(v === 'unlimited' ? null : parseInt(v))}
              >
                <SelectTrigger className="w-32" aria-label="Turn timer">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {TURN_TIMER_OPTIONS.map(opt => (
                    <SelectItem key={opt.value} value={opt.value}>{opt.label}</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </div>
        )}

        {/* Show turn timer info for non-creators */}
        {!isCreator && (
          <p className="text-xs text-muted-foreground text-center">
            Turn timer: {state.turn_timer_secs ? `${state.turn_timer_secs}s` : 'Unlimited'}
          </p>
        )}

        <div className="space-y-2">
          <h2 className="font-sans font-semibold">Players</h2>
          {state.players.map((player, i) => (
            <div
              key={i}
              className={cn(
                'flex flex-wrap items-center gap-2 rounded-md border px-3 py-2',
                i === playerIndex && 'border-primary bg-primary/5',
              )}
            >
              <div className={cn(
                'w-2 h-2 rounded-full shrink-0',
                player.player_type.kind === 'Bot' ? 'bg-zero' :
                player.player_type.kind === 'Empty' ? 'bg-input' :
                !player.connected ? 'bg-high' :
                player.ready ? 'bg-low' : 'bg-negative',
              )} title={
                player.player_type.kind === 'Bot' ? 'Bot' :
                player.player_type.kind === 'Empty' ? 'Empty slot' :
                !player.connected ? 'Disconnected' :
                player.ready ? 'Ready' : 'Not ready'
              } />

              <span className="flex min-w-0 flex-1 basis-24 flex-wrap items-center gap-1">
                {player.player_type.kind === 'Empty' ? (
                  <span className="text-muted-foreground italic">Waiting for player...</span>
                ) : (
                  <>
                    {state.last_winners.includes(i) && (
                      <span className="text-foreground" title="Winner of last game">👑</span>
                    )}
                    {player.player_type.kind === 'Bot' ? (
                      <SeatName
                        name={player.name}
                        bot={player.player_type}
                        live
                        generation={state.genetic_generation}
                      />
                    ) : (
                      <span>{player.name}</span>
                    )}
                    {!matchmade && i === state.creator && (
                      <Badge className="bg-mid text-on-mid text-xs py-0 px-1">host</Badge>
                    )}
                    {i === playerIndex && (
                      <Badge variant="outline" className="text-xs py-0 px-1">you</Badge>
                    )}
                    {player.disconnect_secs != null ? (
                      <span className="text-sm text-destructive">
                        offline, {Math.max(0, 60 - player.disconnect_secs)}s left
                      </span>
                    ) : !matchmade && player.player_type.kind === 'Human' && i !== state.creator && (
                      <span className="text-sm text-muted-foreground">{player.ready ? 'ready' : 'not ready'}</span>
                    )}
                  </>
                )}
              </span>

              {/* Bot/empty slot configuration (creator only, not for self or other humans) */}
              {isCreator && i !== playerIndex && player.player_type.kind !== 'Human' && (
                <Select
                  value={
                    player.player_type.kind === 'Bot'
                      ? `Bot:${player.player_type.strategy}`
                      : 'Empty'
                  }
                  onValueChange={v => onConfigureSlot(i, v)}
                >
                  <SelectTrigger className="w-36 shrink-0" aria-label={`Player type for ${player.name || `seat ${i + 1}`}`}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="Empty">Empty</SelectItem>
                    {state.available_strategies.map(s => (
                      <SelectItem key={s} value={`Bot:${s}`}>
                        Bot: {s}{s === 'Genetic' && state.genetic_generation > 0 ? ` (Gen ${state.genetic_generation})` : ''}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}

              {/* Host actions for other humans */}
              {isCreator && i !== playerIndex && player.player_type.kind === 'Human' && (
                <div className="flex flex-wrap gap-1">
                  <Button
                    variant="ghost"
                    size="sm"
                    className="px-2 text-sm"
                    onClick={() => onPromoteHost(i)}
                    title="Make this player the host"
                  >
                    Promote
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    className="px-2 text-sm text-destructive hover:text-destructive"
                    onClick={() => onKickPlayer(i)}
                  >
                    Kick
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    className="px-2 text-sm text-destructive hover:text-destructive"
                    onClick={() => setBanConfirmSlot(i)}
                  >
                    Ban
                  </Button>
                </div>
              )}
            </div>
          ))}
        </div>

        {/* Ready toggle for non-host human players */}
        {!matchmade && !isCreator && state.players[playerIndex]?.player_type.kind === 'Human' && (
          <div className="flex justify-center">
            <Button
              variant={state.players[playerIndex].ready ? 'default' : 'outline'}
              className={cn(
                'w-full',
                state.players[playerIndex].ready && 'bg-low text-on-low hover:bg-low',
              )}
              onClick={() => onSetReady(!state.players[playerIndex].ready)}
            >
              {state.players[playerIndex].ready ? '✓ Ready' : 'Ready Up'}
            </Button>
          </div>
        )}

        <div className="flex gap-2">
          <Button variant="outline" onClick={onLeave}>Leave</Button>
          {isCreator && (
            <Button
              className="flex-1"
              onClick={onStartGame}
              disabled={cantStart}
              title={
                hasEmptySlots ? 'Fill empty slots with bots or wait for players' :
                hasDisconnectedHuman ? 'A player is disconnected — wait for them or kick/replace' :
                notAllReady ? 'Waiting for all players to ready up' :
                undefined
              }
            >
              {hasEmptySlots ? 'Fill all slots to start' :
               hasDisconnectedHuman ? 'Waiting for players to connect' :
               notAllReady ? 'Waiting for players to ready up' :
               'Start Game'}
            </Button>
          )}
          {!isCreator && (
            <p className="flex-1 text-center text-sm text-muted-foreground self-center">
              {matchmade ? 'Waiting for matched players to connect...' : 'Waiting for host to start...'}
            </p>
          )}
        </div>

        {isCreator && hasEmptySlots && (
          <p className="text-xs text-muted-foreground text-center">
            Tip: Use the dropdowns to fill empty slots with bots, or reduce the player count above.
          </p>
        )}
      </CardContent>

      {/* Ban confirmation dialog */}
      <Dialog open={banConfirmSlot !== null} onOpenChange={open => { if (!open) setBanConfirmSlot(null); }}>
        <DialogContent>
          {banConfirmSlot !== null && (() => {
            const target = state.players[banConfirmSlot];
            const sharesIp = target?.shares_ip_with_host === true;
            return (
              <>
                <DialogHeader>
                  <DialogTitle>Ban player?</DialogTitle>
                  <DialogDescription>
                    <strong>{target?.name}</strong> will be removed and won't be able to rejoin this room.
                  </DialogDescription>
                </DialogHeader>
                {sharesIp ? (
                  <Notice kind="problem">
                    This player is on the same network as you. Banning them would also ban you from your own room.
                  </Notice>
                ) : (
                  <p className="text-sm text-last">
                    IP bans affect all users sharing the same network (e.g., same household or office Wi-Fi). Use this only for genuinely disruptive players.
                  </p>
                )}
                <div className="flex gap-2 justify-end">
                  <Button variant="outline" onClick={() => setBanConfirmSlot(null)}>
                    Cancel
                  </Button>
                  <Button
                    variant="destructive"
                    disabled={sharesIp}
                    onClick={() => {
                      onBanPlayer(banConfirmSlot);
                      setBanConfirmSlot(null);
                    }}
                  >
                    Ban Player
                  </Button>
                </div>
              </>
            );
          })()}
        </DialogContent>
      </Dialog>
    </Card>
  );
}

// --- Online Game Board ---

/** The seconds left, big enough to notice and red only together with a smaller number. */
function TurnTimer({ deadlineSecs }: { deadlineSecs: number }) {
  const [secs, setSecs] = useState(deadlineSecs);
  useEffect(() => {
    const end = Date.now() + deadlineSecs * 1000;
    const id = setInterval(() => setSecs(Math.max(0, Math.round((end - Date.now()) / 1000))), 1000);
    return () => clearInterval(id);
  }, [deadlineSecs]);
  return (
    <span className={cn('font-sans text-base font-bold tabular-nums', secs > 15 ? 'text-muted-foreground' : secs > 5 ? 'text-last' : 'text-destructive')}>
      <span className="sr-only">Time left: </span>{secs} s
    </span>
  );
}

const STARTER_KEY = 'skyjo-online-starter';

/** Who started this round. The server does not say, so the page notes it and keeps it for a refresh. */
function useStarter(roomCode: string, state: InteractiveGameState): number | null {
  const id = `${roomCode}:${state.round_number}`;
  const [note, setNote] = useState<{ id: string; seat: number } | null>(() => {
    try {
      return JSON.parse(sessionStorage.getItem(STARTER_KEY) ?? 'null');
    } catch {
      return null;
    }
  });
  const first = state.action_needed.type === 'ChooseDraw'
    && state.discard_sizes[0] === 1
    && state.boards.every((board) => board.filter((slot) => typeof slot === 'object').length === 2);
  const flipping = state.action_needed.type === 'ChooseInitialFlips';
  useEffect(() => {
    if (!first) return;
    const next = { id, seat: state.current_player };
    setNote(next);
    try { sessionStorage.setItem(STARTER_KEY, JSON.stringify(next)); } catch { /* Only forgotten on a refresh. */ }
  }, [first, id, state.current_player]);
  if (first) return state.current_player;
  return !flipping && note?.id === id ? note.seat : null;
}

function OnlineGame({ game, state, roomCode, playerIndex, onLeave }: {
  game: ReturnType<typeof useOnlineGame>;
  state: InteractiveGameState;
  roomCode: string;
  playerIndex: number;
  onLeave: () => void;
}) {
  useGameScreen(true);
  const { action_needed } = state;
  const { seatBots, pendingClearColumns, connectionStatus, roundReady } = game;

  // Track round history for the scorecard
  const [roundHistory, setRoundHistory] = useState<RoundRecord[]>([]);
  useEffect(() => {
    if (action_needed.type !== 'RoundOver' && action_needed.type !== 'GameOver') return;
    const round = action_needed;
    setRoundHistory((rounds) => [
      // A new game in the same room starts over.
      ...rounds.filter(({ roundNumber }) => roundNumber < round.round_number),
      {
        roundNumber: round.round_number,
        roundScores: round.round_scores,
        rawRoundScores: round.raw_round_scores,
        cumulativeScores: round.type === 'GameOver' ? round.final_scores : round.cumulative_scores,
        goingOutPlayer: round.going_out_player,
      },
    ]);
  }, [action_needed]);
  const history = roundHistory.filter(({ roundNumber }) => roundNumber <= state.round_number);

  const starter = useStarter(roomCode, state);
  const view = useMemo(
    () => viewOfGame(state, { bots: state.player_names.map((_, i) => seatBots[i] ?? null), starter, clearing: pendingClearColumns }),
    [state, seatBots, starter, pendingClearColumns],
  );

  const over = action_needed.type === 'GameOver';
  const connected = connectionStatus === 'connected';
  const gaveUp = connectionStatus === 'disconnected' && game.reconnectAttempt >= game.maxReconnectAttempts;
  const trouble = connected ? null : (
    <div className="grid justify-items-center gap-1 px-2 py-1 text-center" role="alert">
      <p className="text-lg font-bold">{gaveUp ? 'Not connected' : 'Connecting again…'}</p>
      <p className="text-sm">{gaveUp ? game.lastError ?? 'The server cannot be reached. Your seat is kept for a while.' : 'The connection was lost. Your seat is kept for now.'}</p>
      {gaveUp && <Button size="sm" onClick={game.retryConnect}>Try again</Button>}
    </div>
  );
  const leave = (
    <LeaveGame label="Leave the game" title="Leave the game?" confirm="Leave" onLeave={onLeave}>
      After about a minute a bot plays on in your place. Without an account you cannot come back to your seat.
    </LeaveGame>
  );
  const notice = game.lastError ?? (game.updating
    ? 'The server is being updated. Your move goes through in a moment.'
    : game.wasTimeout ? 'Time ran out, so a random move was played.' : null);

  return (
    <>
      <GameBar
        title={over ? 'Skyjo' : `Round ${view.round}`}
        status={
          <span className="grid size-6 place-items-center">
            {connected ? <Wifi className="size-4 text-good" aria-hidden /> : <WifiOff className="size-5 text-destructive" aria-hidden />}
            <span className="sr-only">{connected ? 'Connected' : 'Not connected'}</span>
          </span>
        }
        scores={<RoundScorecard roundHistory={history} playerNames={view.names} seatBots={view.bots} live currentCumulativeScores={over ? action_needed.final_scores : state.cumulative_scores} />}
      >
        <p>Room <b className="font-mono text-lg">{roomCode}</b></p>
        <div className="grid grid-cols-2 gap-2">
          <Button variant="outline" onClick={() => navigator.clipboard.writeText(roomCode)}>Copy code</Button>
          <Button variant="outline" onClick={() => navigator.clipboard.writeText(`${window.location.origin}${BASE}${roomPath(roomCode)}`)}>Copy link</Button>
        </div>
        {!over && leave}
      </GameBar>

      {over || action_needed.type === 'RoundOver' ? (
        <>
          {trouble ?? (notice && <Notice kind="problem" className="m-3">{notice}</Notice>)}
          <Results key={`${action_needed.type}${view.round}`} state={state} view={view} you={playerIndex} live history={history} ready={roundReady}>
            {over ? (
              <>
                {game.replayRef && <ShareReplay localRef={game.replayRef} />}
                <Button variant="outline" onClick={onLeave}>Leave</Button>
                <Button variant="secondary" onClick={game.returnToLobby}>Back to the lobby</Button>
                <Button size="lg" onClick={game.playAgain}>Play again</Button>
              </>
            ) : roundReady?.[playerIndex] ? (
              <p role="status" className="py-2 font-semibold">
                Waiting for the others… {roundReady.filter(Boolean).length} of {roundReady.length} ready
              </p>
            ) : (
              <Button size="lg" onClick={game.readyForNextRound}>Ready for the next round</Button>
            )}
          </Results>
        </>
      ) : (
        <GameTable
          view={view}
          near={playerIndex}
          you={playerIndex}
          live
          action={game.lastAction}
          onAction={view.active === playerIndex ? game.applyAction : undefined}
          aside={game.turnDeadlineSecs ? <TurnTimer key={game.deadlineKey} deadlineSecs={game.turnDeadlineSecs} /> : null}
          instead={trouble}
          notice={notice}
        />
      )}
    </>
  );
}
