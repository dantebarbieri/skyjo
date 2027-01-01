import { useCallback, useEffect, useRef, useState } from 'react';
import { AccountsError, accountErrorMessage } from '@danteb/accounts-client';
import type { ManualClaimLink, ManualGame as SavedManualGame } from '@danteb/accounts-client';
import { copyLink, hasShareSheet, openShareSheet } from '@danteb/accounts-client/replay-share';
import { Check, Cloud, Copy, Link2, Share2, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Input } from '@/components/ui/input';
import { shareScorecard } from '@/lib/share-scorecard';
import { useSharedAccount } from '@/lib/shared-accounts';
import { accountSheet, sheetKey, type ManualAccountSync, type ManualGame } from '@/lib/manual-scorecard';

/** Waits before retrying a save that failed on the network or the server. */
export const SAVE_RETRY_DELAYS_MS = [1000, 3000, 10000];

/** Network failures and server errors are worth retrying; other refusals are final. */
export function isRetryable(error: unknown): boolean {
  if (!(error instanceof AccountsError)) return true;
  if (error.code === 'network') return true;
  return (error.status ?? 0) >= 500;
}

type AccountUpdate = (account: ManualAccountSync | undefined, sentKey?: string) => void;

const SEAT_STATUS: Record<string, string> = {
  recorder: 'You',
  link_pending: 'Link sent',
  open: 'No link yet',
};

/**
 * Saves a finished sheet to the visitor's account, keeps it saved after edits,
 * and sends claim links. Hidden when accounts are off or unreachable; the
 * scorecard itself never needs them, and nothing here creates a guest.
 */
export function ScorecardAccount({ game, onAccount }: { game: ManualGame; onAccount: AccountUpdate }) {
  const shared = useSharedAccount();
  const { client, account } = shared;
  const full = !!client && account?.kind === 'full';
  const saved = game.account;
  const key = sheetKey(game);

  const [seat, setSeat] = useState<string>(saved?.recorderSeat ?? '');
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<{ message: string; key: string; final: boolean } | null>(null);
  const [remote, setRemote] = useState<SavedManualGame | null>(null);
  const inFlight = useRef(false);
  const latest = useRef({ game, onAccount });
  latest.current = { game, onAccount };

  const save = useCallback(async (recorderSeat: string | null) => {
    if (!client || inFlight.current) return;
    inFlight.current = true;
    setSaving(true);
    setError(null);
    const sent = latest.current.game;
    const sentKey = sheetKey(sent);
    try {
      for (let attempt = 0; ; attempt++) {
        try {
          const result = await client.saveManualGame(accountSheet(sent), { recorderSeat });
          latest.current.onAccount({
            historyId: result.game.id,
            recorderSeat,
            dirty: false,
            savedAt: new Date().toISOString(),
          }, sentKey);
          setRemote(result.game);
          return;
        } catch (e) {
          const retry = isRetryable(e) && attempt < SAVE_RETRY_DELAYS_MS.length;
          if (!retry) {
            setError({ message: accountErrorMessage(e), key: sentKey, final: !isRetryable(e) });
            return;
          }
          await new Promise((r) => setTimeout(r, SAVE_RETRY_DELAYS_MS[attempt]));
        }
      }
    } finally {
      inFlight.current = false;
      setSaving(false);
    }
  }, [client]);

  // Keeps a saved sheet saved: any edit marks it dirty, and a finished dirty sheet is sent again.
  useEffect(() => {
    if (!full || !saved?.dirty || !game.finishedAt || saving) return;
    if (error && error.key === key) return;
    void save(saved.recorderSeat);
  }, [full, saved?.dirty, saved?.recorderSeat, game.finishedAt, key, saving, error, save]);

  const refresh = useCallback(async () => {
    if (!client) return;
    try {
      setRemote(await client.getManualGame(game.id));
    } catch {
      // Seat status is a nicety; the sheet stays usable without it.
    }
  }, [client, game.id]);

  const savedRemotely = full && !!saved?.historyId;
  useEffect(() => {
    if (savedRemotely && !remote) void refresh();
  }, [savedRemotely, remote, refresh]);

  if (!shared.enabled || !shared.settled) return null;

  if (!account) {
    if (!shared.signedOut) {
      return game.finishedAt || saved
        ? <p className="text-sm text-muted-foreground">Accounts can't be reached right now. This game is still saved on this device.</p>
        : null;
    }
    if (!game.finishedAt && !saved) return null;
    return (
      <Card>
        <CardContent className="flex flex-wrap items-center gap-2">
          <span className="mr-auto">
            {saved ? 'Sign in to keep this game up to date in your account.' : 'Sign in to save this game to your account.'}
          </span>
          <Button asChild size="sm"><a href={shared.loginUrl('login')}>Sign in</a></Button>
        </CardContent>
      </Card>
    );
  }

  if (!full) {
    if (!game.finishedAt) return null;
    return (
      <Card>
        <CardContent className="flex flex-wrap items-center gap-2">
          <span className="mr-auto">Guest accounts don't keep history. Save your account to keep this game.</span>
          <Button asChild size="sm"><a href={shared.loginUrl('upgrade')}>Save your account first</a></Button>
        </CardContent>
      </Card>
    );
  }

  if (!saved && !game.finishedAt) return null;

  const chooseSeat = (value: string) => {
    setSeat(value);
    if (saved) onAccount({ ...saved, recorderSeat: value || null, dirty: true });
  };

  let status: string;
  if (saving) status = 'Saving…';
  else if (!saved) status = '';
  else if (saved.dirty && !game.finishedAt) status = 'Your changes will be saved when the game is finished.';
  else if (saved.dirty) status = 'Not saved yet.';
  else status = 'Saved to your account.';

  return (
    <Card>
      <CardContent className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <label className="flex items-center gap-2 mr-auto">
            I was
            <select
              aria-label="I was"
              className="h-11 max-w-full rounded-md border border-input bg-card px-2 text-base"
              value={seat}
              onChange={(e) => chooseSeat(e.target.value)}
            >
              <option value="">Just keeping score</option>
              {game.players.map((p) => <option key={p.seatId} value={p.seatId}>{p.name}</option>)}
            </select>
          </label>
          {!saved && (
            <Button size="sm" disabled={saving} onClick={() => void save(seat || null)}>
              <Cloud className="h-4 w-4" /> Save to my account
            </Button>
          )}
        </div>
        {status && (
          <p className="flex items-center gap-1 text-muted-foreground" role="status">
            {saved && !saved.dirty && !saving && <Check className="h-4 w-4 text-primary" />}
            {status}
          </p>
        )}
        {error && (
          <div className="flex flex-wrap items-center gap-2 text-destructive" role="alert">
            <span className="mr-auto">{error.message}</span>
            {!error.final && (
              <Button size="sm" variant="outline" onClick={() => void save(saved?.recorderSeat ?? (seat || null))}>
                Try again
              </Button>
            )}
          </div>
        )}
        {savedRemotely && client && (
          <div className="space-y-2 border-t pt-3">
            <p>
              Share the scorecard to look at, or send one link where every player picks their name and keeps the game.
            </p>
            <Button
              size="sm"
              variant="outline"
              onClick={(e) => void shareScorecard(client, saved.historyId!, e.currentTarget).then(refresh)}
            >
              <Share2 className="h-4 w-4" /> Share
            </Button>
          </div>
        )}
        {savedRemotely && client && (
          <ClaimLinks
            game={game}
            remote={remote}
            onChanged={refresh}
            createLinks={() => client.createClaimLinks(game.id)}
            revokeLink={(seatId) => client.revokeClaimLinks(game.id, [seatId])}
          />
        )}
      </CardContent>
    </Card>
  );
}

function ClaimLinks({ game, remote, onChanged, createLinks, revokeLink }: {
  game: ManualGame;
  remote: SavedManualGame | null;
  onChanged: () => Promise<void>;
  createLinks: () => Promise<{ links: ManualClaimLink[] }>;
  revokeLink: (seatId: string) => Promise<{ revoked: number }>;
}) {
  const [links, setLinks] = useState<ManualClaimLink[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const names = Object.fromEntries(game.players.map((p) => [p.seatId, p.name]));

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(accountErrorMessage(e));
    } finally {
      setBusy(false);
      await onChanged();
    }
  };

  const send = () => run(async () => setLinks((await createLinks()).links));
  const revoke = (seatId: string) => run(async () => {
    await revokeLink(seatId);
    setLinks((l) => l?.filter((x) => x.seat_id !== seatId) ?? null);
  });

  return (
    <div className="space-y-2 border-t pt-3">
      {remote && (
        <ul className="space-y-1" aria-label="Players">
          {remote.players.map((p) => (
            <li key={p.seat_id} className="flex items-center gap-2">
              <span className="mr-auto">{names[p.seat_id] ?? p.name}</span>
              <span className="text-sm text-muted-foreground">
                {p.status === 'claimed' ? `Added by ${p.account?.name ?? 'a player'}` : SEAT_STATUS[p.status]}
              </span>
              {p.status === 'link_pending' && !links?.some((l) => l.seat_id === p.seat_id) && (
                <Button size="sm" variant="ghost" disabled={busy} onClick={() => void revoke(p.seat_id)}>Revoke</Button>
              )}
            </li>
          ))}
        </ul>
      )}
      <Button size="sm" variant="outline" disabled={busy} onClick={() => void send()}>
        <Link2 className="h-4 w-4" /> Send links to the other players
      </Button>
      <p className="text-sm text-muted-foreground">
        Or send each player a link of their own. Each works once, for 30 days.
      </p>
      {error && <p className="text-destructive" role="alert">{error}</p>}
      {links && links.length === 0 && <p className="text-muted-foreground">Every other player has added this game already.</p>}
      {links?.map((l) => (
        <LinkRow key={l.seat_id} link={l} name={names[l.seat_id] ?? l.name} busy={busy} onRevoke={() => void revoke(l.seat_id)} />
      ))}
    </div>
  );
}

function LinkRow({ link, name, busy, onRevoke }: {
  link: ManualClaimLink;
  name: string;
  busy: boolean;
  onRevoke: () => void;
}) {
  const field = useRef<HTMLInputElement>(null);
  const [copied, setCopied] = useState(false);
  return (
    <div className="space-y-1">
      <div className="font-medium">{name}</div>
      <div className="flex items-center gap-1">
        <Input ref={field} readOnly value={link.url} aria-label={`Link for ${name}`} className="text-sm" />
        <Button
          size="icon" variant="ghost" aria-label={`Copy link for ${name}`}
          onClick={() => void copyLink(link.url, field.current).then(setCopied)}
        >
          {copied ? <Check className="h-4 w-4" /> : <Copy className="h-4 w-4" />}
        </Button>
        {hasShareSheet() && (
          <Button
            size="icon" variant="ghost" aria-label={`Share link for ${name}`}
            onClick={() => void openShareSheet(link.url, `Skyjo game for ${name}`)}
          >
            <Share2 className="h-4 w-4" />
          </Button>
        )}
        <Button size="icon" variant="ghost" aria-label={`Revoke link for ${name}`} disabled={busy} onClick={onRevoke}>
          <X className="h-4 w-4" />
        </Button>
      </div>
    </div>
  );
}
