import { useEffect, useRef, useState } from 'react';
import { useLocation, useNavigate, useParams } from 'react-router-dom';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { Notice } from '@/components/ui/notice';
import { Input } from '@/components/ui/input';
import { useAuth } from '@/contexts/auth-context';
import { useDocumentTitle } from '@/hooks/use-document-title';
import {
  MAX_PLAYER_NAME_LENGTH,
  clearPartySeat,
  fetchAsPlayer,
  lastPlayerName,
  loadPartySeat,
  rememberPlayerName,
  responseError,
  roomHeaders,
  savePartySeat,
  storeOnlineSession,
  type PartyReturn,
} from '@/lib/online-session';
import { ACCOUNT_SESSION, useSharedAccount } from '@/lib/shared-accounts';
import { PartyResponseSchema } from '@/schemas';
import type { PartySeat } from '@/types';
import { ALL_GAMES_URL, API, roomPath } from '@/lib/paths';

const ACCOUNT_WAIT_MS = 2000;

async function request(url: string, init?: RequestInit): Promise<Response> {
  try {
    return await fetchAsPlayer(url, init);
  } catch {
    throw new Error('The server cannot be reached. Are you online?');
  }
}

/** Whether a stored seat's room is still there and still ours. */
async function seatIsLive({ room_code, session_token }: PartySeat): Promise<boolean> {
  const res = await request(
    session_token === ACCOUNT_SESSION
      ? `${API}/rooms/${room_code}`
      : `${API}/rooms/${room_code}/validate-session?token=${encodeURIComponent(session_token)}`,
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
  useDocumentTitle('Join the game');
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
        const res = await request(`${API}/party/${encodeURIComponent(partyId)}`, {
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
      navigate(roomPath(seat.room_code), {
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
    <div className="mx-auto max-w-lg space-y-5">
      <h1 className="text-4xl sm:text-5xl">Join the game</h1>

      {step === 'joining' && <p role="status">Joining the game…</p>}

      {step === 'name' && (
        <form
          className="space-y-4 rounded-lg border bg-card p-4 sm:p-6"
          onSubmit={e => {
            e.preventDefault();
            void join();
          }}
        >
          <Field label="Your name" hint="The others see it.">{(control) => (
            <Input
              {...control}
              value={name}
              onChange={e => setName(e.target.value)}
              maxLength={MAX_PLAYER_NAME_LENGTH}
              autoComplete="nickname"
              autoFocus
            />
          )}</Field>
          <Button type="submit" size="lg" className="w-full" disabled={!name.trim()}>Join</Button>
        </form>
      )}

      {step === 'error' && (
        <>
          <Notice kind="problem">{error}</Notice>
          <div className="flex flex-wrap justify-end gap-2">
            <Button size="lg" variant="outline" asChild><a href={ALL_GAMES_URL}>All games</a></Button>
            <Button size="lg" onClick={() => void join()}>Try again</Button>
          </div>
        </>
      )}
    </div>
  );
}
