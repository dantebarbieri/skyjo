import { useEffect, useRef, useState } from 'react';
import { useLocation, useNavigate, useParams } from 'react-router-dom';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Input } from '@/components/ui/input';
import { useAuth } from '@/contexts/auth-context';
import { useDocumentTitle } from '@/hooks/use-document-title';
import {
  MAX_PLAYER_NAME_LENGTH,
  clearPartySeat,
  lastPlayerName,
  loadPartySeat,
  rememberPlayerName,
  roomHeaders,
  savePartySeat,
  storeOnlineSession,
  type PartyReturn,
} from '@/lib/online-session';
import { ACCOUNT_SESSION, ALL_GAMES_URL, useSharedAccount } from '@/lib/shared-accounts';
import { PartyResponseSchema } from '@/schemas';
import type { PartySeat } from '@/types';

const ACCOUNT_WAIT_MS = 2000;

const ERROR_TEXT: Record<string, string> = {
  RoomFull: 'This game is full. You can try again if someone leaves.',
  GameAlreadyStarted: 'This game has already started, so you can’t join it right now.',
  PartyLinkInvalid: 'This party link is not valid. Ask for a new one.',
};

async function request(url: string, init?: RequestInit): Promise<Response> {
  try {
    return await fetch(url, init);
  } catch {
    throw new Error('Could not reach the server. Are you online?');
  }
}

async function responseError(res: Response): Promise<Error> {
  const body = await res.json().catch(() => null) as { error?: { code?: string; message?: string } } | null;
  return new Error(ERROR_TEXT[body?.error?.code ?? ''] ?? body?.error?.message ?? 'Something went wrong joining the game.');
}

/** Whether a stored seat's room is still there and still ours. */
async function seatIsLive({ room_code, session_token }: PartySeat): Promise<boolean> {
  const res = await request(
    session_token === ACCOUNT_SESSION
      ? `/api/rooms/${room_code}`
      : `/api/rooms/${room_code}/validate-session?token=${encodeURIComponent(session_token)}`,
  );
  if (res.ok) return true;
  if (res.status === 401 || res.status === 404) return false;
  throw await responseError(res);
}

function nameFromHash(hash: string): string {
  const name = new URLSearchParams(hash.slice(1)).get('name')?.trim() ?? '';
  return Array.from(name).slice(0, MAX_PLAYER_NAME_LENGTH).join('').trim();
}

/** `/party/:partyId`: everyone who opens the same link lands in the same room. */
export default function PartyRoute() {
  useDocumentTitle('Join Game');
  const { partyId = '' } = useParams<{ partyId: string }>();
  const { hash, state } = useLocation();
  const rejoin = (state as PartyReturn | null)?.rejoin;
  const navigate = useNavigate();
  const { user, isLoading } = useAuth();
  const shared = useSharedAccount();
  const [timedOut, setTimedOut] = useState(false);
  const [step, setStep] = useState<'joining' | 'name' | 'error'>(rejoin === 'failed' ? 'error' : 'joining');
  const [error, setError] = useState('We could not get you back into the game.');
  const [name, setName] = useState('');
  const busy = useRef(false);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    const timer = setTimeout(() => setTimedOut(true), ACCOUNT_WAIT_MS);
    return () => {
      mounted.current = false;
      clearTimeout(timer);
    };
  }, []);

  const join = async () => {
    if (busy.current) return;
    busy.current = true;
    setStep('joining');
    try {
      const bearer = shared.account
        ? await Promise.race([
          shared.getGameToken().catch(() => null),
          new Promise<null>(resolve => setTimeout(resolve, ACCOUNT_WAIT_MS, null)),
        ])
        : null;

      // The server has already said that this seat is gone.
      if (rejoin) clearPartySeat(partyId);
      let seat = loadPartySeat(partyId);
      // With the account at hand, joining again returns its own seat.
      if (seat?.session_token === ACCOUNT_SESSION && bearer) seat = null;
      if (seat && !(await seatIsLive(seat))) {
        clearPartySeat(partyId);
        seat = null;
      }

      if (!seat) {
        const playerName = name.trim() || shared.account?.name || user?.display_name
          || nameFromHash(hash) || lastPlayerName();
        if (!playerName) {
          setStep('name');
          return;
        }
        const res = await request(`/api/party/${encodeURIComponent(partyId)}`, {
          method: 'POST',
          headers: roomHeaders(bearer),
          body: JSON.stringify({ player_name: playerName }),
        });
        if (!res.ok) throw await responseError(res);
        const joined = PartyResponseSchema.parse(await res.json());
        seat = { ...joined, session_token: joined.session_token ?? ACCOUNT_SESSION };
        savePartySeat(partyId, seat);
        rememberPlayerName(playerName);
      }

      if (!mounted.current) return;
      storeOnlineSession(seat);
      navigate(`/play/online/${seat.room_code}`, {
        replace: true,
        state: rejoin ? { rejoined: true } satisfies PartyReturn : null,
      });
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Something went wrong joining the game.');
      setStep('error');
    } finally {
      busy.current = false;
    }
  };

  const accountKnown = timedOut || (shared.enabled ? shared.settled : !isLoading);
  useEffect(() => {
    if (accountKnown && rejoin !== 'failed') void join();
  }, [accountKnown, partyId]);

  return (
    <div className="max-w-md mx-auto space-y-6">
      <h1 className="text-2xl font-bold text-center">Join Game</h1>

      {step === 'joining' && (
        <p className="text-center text-muted-foreground" role="status">Joining the game…</p>
      )}

      {step === 'name' && (
        <Card>
          <CardContent className="pt-6">
            <form
              className="space-y-4"
              onSubmit={e => {
                e.preventDefault();
                void join();
              }}
            >
              <div>
                <label htmlFor="party-name" className="text-sm font-medium">Your name</label>
                <Input
                  id="party-name"
                  value={name}
                  onChange={e => setName(e.target.value)}
                  maxLength={MAX_PLAYER_NAME_LENGTH}
                  autoFocus
                />
              </div>
              <Button type="submit" className="w-full" disabled={!name.trim()}>Join</Button>
            </form>
          </CardContent>
        </Card>
      )}

      {step === 'error' && (
        <div className="space-y-4">
          <div className="bg-destructive/15 text-destructive px-4 py-3 rounded-md text-sm text-center" role="alert">
            {error}
          </div>
          <div className="flex gap-2">
            <Button className="flex-1" onClick={() => void join()}>Try again</Button>
            <Button variant="outline" className="flex-1" asChild>
              <a href={ALL_GAMES_URL}>All games</a>
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}
