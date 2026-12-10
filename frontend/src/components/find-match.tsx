import { useEffect, useRef, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useAccount } from '@danteb/accounts-react';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';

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
};

/** Path within this app for a matchmaking room URL, or null if it points elsewhere. */
export function matchRoomPath(url: string): string | null {
  try {
    const parsed = new URL(url, window.location.origin);
    if (parsed.origin !== window.location.origin) return null;
    const m = /^\/rooms\/([A-Za-z0-9-]+)$/.exec(parsed.pathname);
    return m ? `/play/online/${m[1]}` : null;
  } catch {
    return null;
  }
}

function clearStoredRoom() {
  sessionStorage.removeItem('skyjo-online-token');
  sessionStorage.removeItem('skyjo-online-room');
  sessionStorage.removeItem('skyjo-online-player');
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
  const navigated = useRef<string | null>(null);
  const [acceptedId, setAcceptedId] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    fetch('/api/matchmaking/config')
      .then(res => (res.ok ? res.json() : null))
      .then(json => { if (!cancelled) setConfig(json as MatchmakingConfig | null); })
      .catch(() => {});
    return () => { cancelled = true; };
  }, []);

  const state = (matchmaking ?? { state: 'none' }) as MatchmakingState;

  // Go to the room once it is assigned; a game in progress gets a button instead.
  useEffect(() => {
    if (state.state === 'assigned' && state.url) {
      if (navigated.current === state.url) return;
      navigated.current = state.url;
      const path = matchRoomPath(state.url);
      clearStoredRoom();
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
      setError(e instanceof Error ? e.message : 'Matchmaking request failed');
    } finally {
      setBusy(false);
    }
  };

  const join = () => run(() => {
    const rated = config.pools.find(p => p.pool === pool)?.rated ?? false;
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
    clearStoredRoom();
    if (path) navigate(path);
    else window.location.assign(state.url);
  };

  return (
    <Card>
      <CardContent className="pt-6 space-y-3">
        <h2 className="text-lg font-semibold">Find a Match</h2>
        {error && <p className="text-sm text-destructive">{error}</p>}
        {state.state === 'none' && (
          <div className="flex gap-2">
            <Select value={pool} onValueChange={setPool}>
              <SelectTrigger className="w-32"><SelectValue /></SelectTrigger>
              <SelectContent>
                {config.pools.map(p => (
                  <SelectItem key={p.pool} value={p.pool}>{POOL_LABELS[p.pool] ?? p.pool}</SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button className="flex-1" onClick={join} disabled={busy}>Find Match</Button>
          </div>
        )}
        {state.state === 'queued' && (
          <div className="flex items-center gap-2">
            <p className="flex-1 text-sm text-muted-foreground" role="status">
              Searching for a {POOL_LABELS[state.partition?.pool ?? ''] ?? ''} match…
            </p>
            <Button variant="outline" onClick={leave} disabled={busy}>Cancel</Button>
          </div>
        )}
        {state.state === 'reserved' && acceptedId === state.request_id && (
          <div className="flex items-center gap-2">
            <p className="flex-1 text-sm text-muted-foreground" role="status">Waiting for the other players to accept…</p>
            <Button variant="outline" onClick={leave} disabled={busy}>Leave</Button>
          </div>
        )}
        {state.state === 'reserved' && acceptedId !== state.request_id && (
          <div className="flex items-center gap-2">
            <p className="flex-1 text-sm" role="status">Match found!</p>
            <Button onClick={accept} disabled={busy}>Accept</Button>
            <Button variant="outline" onClick={leave} disabled={busy}>Decline</Button>
          </div>
        )}
        {(state.state === 'creating' || state.state === 'assigned') && (
          <p className="text-sm text-muted-foreground" role="status">Setting up your game…</p>
        )}
        {state.state === 'playing' && (
          <div className="flex items-center gap-2">
            <p className="flex-1 text-sm">You have a matched game in progress.</p>
            <Button onClick={openGame}>Return to Game</Button>
          </div>
        )}
      </CardContent>
    </Card>
  );
}
