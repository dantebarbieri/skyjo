import { useState, type FormEvent, type ReactNode } from 'react';
import { Link } from 'react-router-dom';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Notice } from '@/components/ui/notice';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { FindMatch } from '@/components/find-match';
import { useAuth } from '@/contexts/auth-context';
import { MAX_PLAYER_NAME_LENGTH, ROOM_CODE_LENGTH, lastPlayerName, roomCodeIn } from '@/lib/online-session';
import { accountsClient, useSharedAccount } from '@/lib/shared-accounts';

/** A page that only has one thing to say, and the ways on from there. */
export function OnlineMessage({ title, children, actions }: { title: string; children: ReactNode; actions: ReactNode }) {
  return (
    <div className="mx-auto max-w-lg space-y-4">
      <h1 className="text-4xl sm:text-5xl">{title}</h1>
      <div className="space-y-2">{children}</div>
      <div className="flex flex-wrap justify-end gap-2">{actions}</div>
    </div>
  );
}

/** A new room, or a place in someone else's. With `invitedTo`, from a link, only that room. */
export function JoinOrCreate({ invitedTo, onCreate, onJoin, error }: {
  invitedTo?: string;
  onCreate: (name: string, numPlayers: number) => Promise<void>;
  onJoin: (code: string, name: string) => Promise<void>;
  error: string | null;
}) {
  const { user, isAuthenticated } = useAuth();
  const shared = useSharedAccount();
  const [name, setName] = useState(lastPlayerName);
  const [numPlayers, setNumPlayers] = useState(2);
  const [code, setCode] = useState('');
  const [missing, setMissing] = useState(false);
  const [busy, setBusy] = useState(false);

  const known = shared.account?.name ?? (isAuthenticated ? user?.display_name : undefined) ?? '';
  const playerName = name.trim() || known;

  const submit = (go: () => Promise<void>) => (event: FormEvent) => {
    event.preventDefault();
    setMissing(!playerName);
    if (!playerName) {
      document.getElementById('online-name')?.focus();
      return;
    }
    setBusy(true);
    void go().finally(() => setBusy(false));
  };

  // With an account the server takes its name.
  const nameField = !shared.account && (
    <div className="space-y-1.5">
      <label htmlFor="online-name" className="block font-semibold">Your name</label>
      <Input
        id="online-name"
        value={name}
        onChange={(event) => { setName(event.target.value); setMissing(false); }}
        placeholder={known || undefined}
        maxLength={MAX_PLAYER_NAME_LENGTH}
        autoComplete="nickname"
        aria-invalid={missing || undefined}
        aria-describedby={missing ? 'online-name-missing' : undefined}
      />
      {missing && <p id="online-name-missing" role="alert" className="text-destructive">First type a name for the others to see.</p>}
    </div>
  );
  const account = shared.enabled && (
    <p className="text-muted-foreground">
      {shared.account ? (
        <>Playing as <b className="text-foreground">{shared.account.name}</b></>
      ) : shared.signedOut ? (
        <>
          {invitedTo ? 'A name is enough. If your account already has a seat here, ' : 'A name is enough. To keep your games and stats, '}
          <a href={shared.loginUrl()} className="link">sign in</a>.
        </>
      ) : shared.settled ? (
        'Accounts is unavailable right now. You can still play with just a name.'
      ) : (
        'Connecting account…'
      )}
    </p>
  );

  if (invitedTo) {
    return (
      <div className="mx-auto max-w-lg space-y-5">
        <h1 className="text-4xl sm:text-5xl">Join the game</h1>
        {error && <Notice kind="problem">{error}</Notice>}
        <form className="space-y-4 rounded-lg border bg-card p-4 sm:p-6" onSubmit={submit(() => onJoin(invitedTo, playerName))}>
          <p>You are invited to room <b className="font-mono text-lg">{invitedTo}</b>.</p>
          {nameField}
          <Button type="submit" size="lg" className="w-full" disabled={busy}>Join</Button>
        </form>
        {account}
        <p><Link to="/play/online" className="link inline-flex min-h-11 items-center">Use another code, or start your own room</Link></p>
      </div>
    );
  }

  return (
    <div className="mx-auto max-w-lg space-y-5">
      <h1 className="text-4xl sm:text-5xl">Play with friends</h1>
      {error && <Notice kind="problem">{error}</Notice>}
      <div className="space-y-2">
        {nameField}
        {account}
      </div>

      <form className="space-y-4 rounded-lg border bg-card p-4 sm:p-6" onSubmit={submit(() => onCreate(playerName, numPlayers))}>
        <h2 className="text-3xl">Start a room</h2>
        <Field label="How many players?" hint="You can change this later. Bots can take free seats.">{(control) => (
          <Select value={String(numPlayers)} onValueChange={(value) => setNumPlayers(Number(value))}>
            <SelectTrigger className="w-full" {...control}><SelectValue /></SelectTrigger>
            <SelectContent>
              {[2, 3, 4, 5, 6, 7, 8].map((n) => <SelectItem key={n} value={String(n)}>{n} players</SelectItem>)}
            </SelectContent>
          </Select>
        )}</Field>
        <Button type="submit" size="lg" className="w-full" disabled={busy}>Create room</Button>
      </form>

      <form className="space-y-4 rounded-lg border bg-card p-4 sm:p-6" onSubmit={submit(() => onJoin(code, playerName))}>
        <h2 className="text-3xl">Got a code?</h2>
        <Field label="Room code" hint="6 letters and numbers. You can also paste the link.">{(control) => (
          <Input
            {...control}
            className="h-13 font-mono text-2xl font-bold tracking-[0.2em] uppercase"
            value={code}
            onChange={(event) => setCode(roomCodeIn(event.target.value))}
            autoCapitalize="characters"
            autoComplete="off"
            autoCorrect="off"
            spellCheck={false}
          />
        )}</Field>
        <Button type="submit" size="lg" variant="secondary" className="w-full" disabled={busy || code.length < ROOM_CODE_LENGTH}>Join room</Button>
      </form>

      {accountsClient && shared.account && <FindMatch />}

      <p className="text-muted-foreground">
        No internet, or only one phone? <Link to="/play/local" className="link">Play on this device</Link> instead.
      </p>
    </div>
  );
}
