import { useCallback, useEffect, useMemo, useState } from 'react';
import { Link, Navigate, useLocation, useNavigate, useParams } from 'react-router-dom';
import { Wifi, WifiOff } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Notice } from '@/components/ui/notice';
import { Invite } from '@/components/invite';
import { JoinOrCreate, OnlineMessage } from '@/components/online/join';
import { Lobby } from '@/components/online/lobby';
import { RoundScorecard } from '@/components/round-scorecard';
import { ShareReplay } from '@/components/share-replay';
import { GameBar, LeaveGame } from '@/components/table/game-bar';
import { GameTable } from '@/components/table/game-table';
import { Results } from '@/components/table/results';
import { viewOfGame } from '@/components/table/view';
import { GameErrorBoundary } from '@/components/game-error-boundary';
import { cn } from '@/lib/utils';
import { useConnection } from '@/contexts/connection-context';
import { ACCOUNT_SESSION, useSharedAccount } from '@/lib/shared-accounts';
import {
  fetchAsPlayer,
  forgetOnlineSession,
  leaveCurrentRoom,
  loadOnlineSession,
  partyForRoom,
  rememberPlayerName,
  responseError,
  roomHeaders,
  setCurrentRoom,
  storeOnlineSession,
  type PartyReturn,
} from '@/lib/online-session';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { useOnlineGame } from '@/hooks/use-online-game';
import type { RoundRecord } from '@/hooks/use-interactive-game';
import type { InteractiveGameState, PartySeat } from '@/types';
import { useGameScreen } from '@/lib/game-screen';
import { API, roomPath } from '@/lib/paths';

// --- API helpers ---

/** With a shared-account bearer the server binds the seat to the account and mints no session token. */
async function createRoom(playerName: string, numPlayers: number, bearer: string | null = null) {
  const res = await fetchAsPlayer(`${API}/rooms`, {
    method: 'POST',
    headers: roomHeaders(bearer),
    body: JSON.stringify({ player_name: playerName, num_players: numPlayers, rules: 'Standard' }),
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

const OFFLINE = 'The server cannot be reached. Are you online?';

/** `fetch` throws a `TypeError` without a connection. The server's own words are for the player. */
function formProblem(e: unknown): string {
  if (e instanceof TypeError || !(e instanceof Error)) return OFFLINE;
  return e.message === 'Room is full' ? 'This room is full. Ask the host to add a seat, then try again.' : e.message;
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
  useDocumentTitle('Play online');
  const { roomCode: urlRoomCode } = useParams<{ roomCode?: string }>();
  const navigate = useNavigate();
  const { connectivityStatus } = useConnection();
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
      .catch(formProblem)
      .then(error => {
        if (canceled) return;
        setFormError(error);
        setLooked(true);
      });
    return () => { canceled = true; };
  }, [urlRoomCode, seated, accountKnown, sharedName, accountBearer, takeSeat]);

  const handleCreate = useCallback(async (playerName: string, numPlayers: number) => {
    setFormError(null);
    try {
      const result = await createRoom(playerName, numPlayers, await accountBearer());
      rememberPlayerName(playerName);
      takeSeat(result.room_code, result);
    } catch (e) {
      setFormError(formProblem(e));
    }
  }, [accountBearer, takeSeat]);

  const handleJoin = useCallback(async (code: string, playerName: string) => {
    setFormError(null);
    try {
      const result = await joinRoom(code, playerName, await accountBearer());
      rememberPlayerName(playerName);
      takeSeat(code, result);
    } catch (e) {
      setFormError(formProblem(e));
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

  const back = (leave: () => void) => <Button size="lg" onClick={leave}>Play with friends</Button>;
  if (game.kicked) {
    return (
      <OnlineMessage title="You are out of this room" actions={back(handleLeave)}>
        <p>{game.lastError || 'The host removed you from the room.'}</p>
      </OnlineMessage>
    );
  }

  if (game.signInNeeded) {
    return (
      <OnlineMessage
        title="Sign in to go on"
        actions={
          <>
            <Button size="lg" variant="outline" onClick={() => { leaveCurrentRoom(); backToOnlinePlay(); }}>Play something else</Button>
            <Button size="lg" asChild><a href={shared.loginUrl()}>Sign in</a></Button>
          </>
        }
      >
        <p>Your seat in room {roomCode} belongs to an account. Sign in to go back to it.</p>
      </OnlineMessage>
    );
  }

  if (seatLost) return null;

  if (game.sessionExpired) {
    return (
      <OnlineMessage title="Your seat is gone" actions={back(handleLeave)}>
        <p>The game is over, or you were away for too long. You can start or join another one.</p>
      </OnlineMessage>
    );
  }

  if (connectivityStatus !== 'online') {
    return (
      <OnlineMessage title="No connection" actions={<Button size="lg" asChild><Link to="/play/local">Play on this device</Link></Button>}>
        <p>The game server cannot be reached, so you cannot play online right now. Games on this device still work.</p>
      </OnlineMessage>
    );
  }

  if (!roomCode) {
    if (urlRoomCode && shared.enabled && !looked) return <p role="status">Opening the game…</p>;
    return <JoinOrCreate key={urlRoomCode} invitedTo={urlRoomCode} onCreate={handleCreate} onJoin={handleJoin} error={formError} />;
  }

  if (game.gameState) {
    return (
      <GameErrorBoundary>
        <OnlineGame game={game} state={game.gameState} roomCode={roomCode} playerIndex={playerIndex!} onLeave={handleLeave} />
      </GameErrorBoundary>
    );
  }

  return (
    <div className="space-y-4">
      {!game.roomState && <h1 className="sr-only">Online game</h1>}
      <ConnectionTrouble game={game} onLeave={handleLeave} />

      {game.updating && (
        <Notice>The server is being updated. This takes a moment.</Notice>
      )}

      {game.lastError && (
        <Notice kind="problem">{game.lastError}</Notice>
      )}

      {game.roomState && (
        <Lobby
          state={game.roomState}
          you={playerIndex!}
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

/** Only while something is wrong with it. Nobody needs to know that a connection works. */
function ConnectionTrouble({ game, onLeave }: { game: ReturnType<typeof useOnlineGame>; onLeave: () => void }) {
  const { connectionStatus: status, reconnectAttempt: attempt, maxReconnectAttempts: most } = game;
  if (status === 'connected') return null;
  if (status === 'disconnected' && attempt >= most) {
    return (
      <Notice kind="problem">
        <p>The server cannot be reached.</p>
        <div className="mt-2 flex flex-wrap justify-end gap-2">
          <Button variant="outline" onClick={onLeave}>Leave the room</Button>
          <Button onClick={game.retryConnect}>Try again</Button>
        </div>
      </Notice>
    );
  }
  return <Notice>{attempt > 0 ? 'The connection was lost. Connecting again…' : 'Connecting…'}</Notice>;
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
        <Invite roomCode={roomCode} />
        {!over && leave}
      </GameBar>

      {over || action_needed.type === 'RoundOver' ? (
        <>
          {trouble ?? (notice && <Notice kind="problem" className="m-3">{notice}</Notice>)}
          <Results key={`${action_needed.type}${view.round}`} state={state} view={view} you={playerIndex} live history={history} ready={roundReady} historyId={game.replayRef}>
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
