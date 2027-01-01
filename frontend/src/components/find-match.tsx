import { useEffect, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { AccountsError, accountErrorMessage } from '@danteb/accounts-client';
import { useAccount } from '@danteb/accounts-react';
import { Button } from '@/components/ui/button';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { API, BASE, roomPath } from '@/lib/paths';

/** `GET /api/matchmaking/config`. */
interface MatchmakingConfig {
  enabled: boolean;
  game: string;
  rules_version: string;
  variant: string;
  pools: { pool: string; rated: boolean }[];
}

/** The accounts service's `/v1/matchmaking/state`, as far as this panel reads it. */
interface MatchmakingState {
  state: 'none' | 'queued' | 'reserved' | 'creating' | 'assigned' | 'playing';
  request_id?: string;
  url?: string;
  partition?: { pool: string };
}

const POOL_LABELS: Record<string, string> = {
  'skyjo:ffa': 'Rated',
  'skyjo:casual': 'Casual',
  party: 'Casual',
};

/** How often to ask about a match that is being set up. */
const POLL_MS = 2000;

/** The last match this page went to, so that coming back to the lobby stays there. */
let visited: string | null = null;

/** Path within this app for a matchmaking room or party URL, or null if it points elsewhere. */
export function matchRoomPath(url: string): string | null {
  try {
    const parsed = new URL(url, window.location.origin);
    if (parsed.origin !== window.location.origin) return null;
    if (!parsed.pathname.startsWith(`${BASE}/`)) return null;
    const path = parsed.pathname.slice(BASE.length);
    if (/^\/party\/[0-9a-f-]+$/i.test(path)) return path;
    const m = /^\/rooms\/([A-Za-z0-9_-]+)$/.exec(path);
    return m ? roomPath(m[1]) : null;
  } catch {
    return null;
  }
}

/** The accounts client calls every answer that isn't JSON an outage, even a refusal. */
function problem(e: unknown): string {
  if (e instanceof AccountsError && e.code === 'unavailable' && e.status && e.status >= 400 && e.status < 500) {
    return `Accounts turned down this request (error ${e.status}). Reload the page and try again.`;
  }
  return accountErrorMessage(e);
}

/**
 * Queue for a matched game through the shared accounts service (design §10.2).
 * Render only when shared accounts are enabled and the player is signed in.
 */
export function FindMatch() {
  const { client, matchmaking } = useAccount();
  const navigate = useNavigate();
  const [config, setConfig] = useState<MatchmakingConfig | null>(null);
  const [pool, setPool] = useState('skyjo:casual');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [acceptedId, setAcceptedId] = useState<string | null>(null);

  useEffect(() => {
    let canceled = false;
    fetch(`${API}/matchmaking/config`)
      .then(res => (res.ok ? res.json() : null))
      .then(json => { if (!canceled) setConfig(json as MatchmakingConfig | null); })
      .catch(() => {});
    return () => { canceled = true; };
  }, []);

  const state = (matchmaking ?? { state: 'none' }) as MatchmakingState;

  // Accounts announces a match, but not what becomes of it.
  const settingUp = ['reserved', 'creating', 'assigned'].includes(state.state);
  useEffect(() => {
    if (!settingUp) return;
    const timer = setInterval(() => { client.resync().catch(() => {}); }, POLL_MS);
    return () => clearInterval(timer);
  }, [client, settingUp]);

  // Go to the room once it is assigned; a game in progress gets a button instead.
  const returning = state.state === 'playing' || (state.state === 'assigned' && state.url === visited);
  useEffect(() => {
    if (state.state === 'assigned' && state.url) {
      if (visited === state.url) return;
      visited = state.url;
      const path = matchRoomPath(state.url);
      if (path) navigate(path);
      else window.location.assign(state.url);
    }
  }, [state.state, state.url, navigate]);

  if (!config?.enabled) return null;

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
      await client.resync();
    } catch (e) {
      setError(problem(e));
    } finally {
      setBusy(false);
    }
  };

  const join = () => run(() => {
    const rated = config.pools.find(p => p.pool === pool)?.rated ?? false;
    // The portal looks for casual players here too, so both find each other.
    if (!rated) {
      return client.api('/v1/matchmaking/casual', { method: 'POST', body: JSON.stringify({ game: config.game }) });
    }
    return client.api('/v1/matchmaking/queue', {
      method: 'POST',
      body: JSON.stringify({
        game: config.game,
        variant: config.variant,
        pool,
        rated,
        rules_version: config.rules_version,
      }),
    });
  });
  const leave = () => run(() => client.api('/v1/matchmaking/queue', { method: 'DELETE' }));
  const accept = () => run(async () => {
    await client.api(`/v1/matchmaking/requests/${state.request_id}/accept`, { method: 'POST' });
    setAcceptedId(state.request_id ?? null);
  });
  const openGame = () => {
    if (!state.url) return;
    const path = matchRoomPath(state.url);
    if (path) navigate(path);
    else window.location.assign(state.url);
  };

  return (
    <section aria-label="Play with anyone" className="space-y-3 rounded-lg border bg-card p-4 sm:p-6">
        <h2 className="text-3xl">Play with anyone</h2>
        {error && <p className="text-sm text-destructive">{error}</p>}
        {state.state === 'none' && (
          <div className="flex flex-wrap gap-2">
            <Select value={pool} onValueChange={setPool}>
              <SelectTrigger className="w-32" aria-label="Kind of match"><SelectValue /></SelectTrigger>
              <SelectContent>
                {config.pools.map(p => (
                  <SelectItem key={p.pool} value={p.pool}>{POOL_LABELS[p.pool] ?? p.pool}</SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button className="flex-1" onClick={join} disabled={busy}>Find a match</Button>
          </div>
        )}
        {state.state === 'queued' && (
          <div className="flex flex-wrap items-center justify-end gap-2">
            <p className="flex-1 text-sm text-muted-foreground" role="status">
              Searching for a {POOL_LABELS[state.partition?.pool ?? ''] ?? ''} match…
            </p>
            <Button variant="outline" onClick={leave} disabled={busy}>Cancel</Button>
          </div>
        )}
        {state.state === 'reserved' && acceptedId === state.request_id && (
          <div className="flex flex-wrap items-center justify-end gap-2">
            <p className="flex-1 text-sm text-muted-foreground" role="status">Waiting for the other players to accept…</p>
            <Button variant="outline" onClick={leave} disabled={busy}>Leave</Button>
          </div>
        )}
        {state.state === 'reserved' && acceptedId !== state.request_id && (
          <div className="flex flex-wrap items-center justify-end gap-2">
            <p className="flex-1 text-sm" role="status">Match found!</p>
            <Button variant="outline" onClick={leave} disabled={busy}>Decline</Button>
            <Button onClick={accept} disabled={busy}>Accept</Button>
          </div>
        )}
        {(state.state === 'creating' || state.state === 'assigned') && !returning && (
          <p className="text-sm text-muted-foreground" role="status">Setting up your game…</p>
        )}
        {returning && (
          <div className="flex flex-wrap items-center justify-end gap-2">
            <p className="flex-1 text-sm">You have a matched game in progress.</p>
            <Button onClick={openGame}>Back to the game</Button>
          </div>
        )}
    </section>
  );
}
