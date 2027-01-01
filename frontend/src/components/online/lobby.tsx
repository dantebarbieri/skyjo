import { useEffect, useState, type ReactNode } from 'react';
import { Bot, Crown, Plus, X } from 'lucide-react';
import { BotPicker, grandmasterTable, usualBot } from '@/components/bot-picker';
import { Invite } from '@/components/invite';
import { SeatName } from '@/components/seat-name';
import { LeaveGame } from '@/components/table/game-bar';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Field } from '@/components/ui/field';
import { More } from '@/components/ui/more';
import { Notice } from '@/components/ui/notice';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import type { RoomLobbyState } from '@/hooks/use-online-game';
import { cn } from '@/lib/utils';

const MAX_PLAYERS = 8;
/** An idle room closes. Only worth a word when it is close. */
const WARN_SECS = 5 * 60;
const AWAY_SECS = 60;

const TURN_TIMES = [
  ['30', '30 seconds'],
  ['60', '1 minute'],
  ['90', '1½ minutes'],
  ['120', '2 minutes'],
  ['unlimited', 'No limit'],
];
const turnTime = (secs: number | null) => {
  const value = secs?.toString() ?? 'unlimited';
  return TURN_TIMES.find(([known]) => known === value)?.[1] ?? `${value} seconds`;
};

type Player = RoomLobbyState['players'][number];
const isPerson = (player: Player) => player.player_type.kind === 'Human';
const isFree = (player: Player) => player.player_type.kind === 'Empty';
const list = new Intl.ListFormat('en');

/** Why the game cannot start yet, and what helps. */
function waitingFor({ players, creator }: RoomLobbyState): string | null {
  const free = players.filter(isFree).length;
  if (free) return `${free === 1 ? 'One seat is' : `${free} seats are`} still free. Invite someone${players.length > 2 ? ', add a bot or remove the seat' : ' or add a bot'}.`;
  const away = players.filter((player) => isPerson(player) && !player.connected);
  if (away.length) return `${list.format(away.map(({ name }) => name))} ${away.length === 1 ? 'is' : 'are'} not connected right now.`;
  const notReady = players.filter((player, i) => isPerson(player) && i !== creator && !player.ready);
  return notReady.length ? `Waiting for ${list.format(notReady.map(({ name }) => name))} to be ready.` : null;
}

export function Lobby({ state, you, onConfigureSlot, onSetNumPlayers, onSetRules, onSetTurnTimer, onKickPlayer, onBanPlayer, onPromoteHost, onStartGame, onSetReady, onLeave }: {
  state: RoomLobbyState;
  you: number;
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
  const { players, matchmaking } = state;
  // A matched room has no host: it starts by itself once everyone is there.
  const host = !matchmaking && you === state.creator;
  const waiting = waitingFor(state);
  const [managing, setManaging] = useState<number | null>(null);
  const ready = players[you]?.ready;
  const bots = players.flatMap((player, slot) => (player.player_type.kind === 'Bot' ? [{ slot, name: player.name, strategy: player.player_type.strategy }] : []));
  const canResize = (count: number) => grandmasterTable(count) || !bots.some(b => b.strategy === 'Grandmaster');

  return (
    <div className="mx-auto grid max-w-4xl items-start gap-5 lg:grid-cols-2">
      <section aria-label="Invite" className="space-y-3 rounded-lg border bg-card p-4 sm:p-6">
        <h1 className="text-4xl">Room <span className="font-mono tracking-wider">{state.room_code}</span></h1>
        {matchmaking ? (
          <p>
            {matchmaking.rated ? 'A rated match.' : 'A casual match.'}{' '}
            {matchmaking.starting ? 'It is starting…' : `It starts when everyone is here, within ${matchmaking.join_secs_remaining} s.`}
          </p>
        ) : (
          <>
            <p>Your friends open the link, or choose “Play with friends” and type the code.</p>
            <Invite roomCode={state.room_code} />
            {state.idle_timeout_secs != null && <ClosingSoon key={state.idle_timeout_secs} secs={state.idle_timeout_secs} />}
          </>
        )}
      </section>

      <section aria-label="Players" className="space-y-4 rounded-lg border bg-card p-4 sm:p-6">
        <h2 className="text-3xl">Players</h2>
        <ol className="space-y-2">
          {players.map((player, i) => (
            <li key={i} className={cn('flex min-h-13 flex-wrap items-center gap-x-2 gap-y-1 rounded-md border px-3 py-1', isFree(player) && 'border-dashed border-input')}>
              <span className="flex min-w-0 flex-1 basis-28 flex-wrap items-center gap-x-2">
                {isFree(player) ? (
                  <span className="text-muted-foreground">Free seat</span>
                ) : player.player_type.kind === 'Bot' ? (
                  <SeatName name={player.name} bot={player.player_type} live />
                ) : (
                  <span className="min-w-0 font-semibold break-words">{player.name}</span>
                )}
                {state.last_winners.includes(i) && <Crown className="size-5" role="img" aria-label="Won the last game" />}
                {i === you && <Badge variant="outline">You</Badge>}
                {!matchmaking && i === state.creator && <Badge variant="outline">Host</Badge>}
                {isPerson(player) && <Presence player={player} ready={matchmaking || i === state.creator ? null : player.ready} />}
              </span>
              {host && isFree(player) && (
                <>
                  <Button variant="outline" aria-label={`Add a bot to seat ${i + 1}`} onClick={() => onConfigureSlot(i, `Bot:${usualBot(state.available_strategies)}`)}>
                    <Bot aria-hidden /> Add a bot
                  </Button>
                  {/* The server can only remove the last seat. */}
                  {i === players.length - 1 && players.length > 2 && canResize(players.length - 1) && (
                    <IconButton label="Remove this seat" onClick={() => onSetNumPlayers(players.length - 1)} />
                  )}
                </>
              )}
              {host && player.player_type.kind === 'Bot' && <IconButton label={`Remove ${player.name}`} onClick={() => onConfigureSlot(i, 'Empty')} />}
              {host && i !== you && isPerson(player) && (
                <Button variant="ghost" aria-label={`Options for ${player.name}`} onClick={() => setManaging(i)}>Options</Button>
              )}
            </li>
          ))}
        </ol>
        {host && bots.length > 0 && <p className="text-muted-foreground">Choose how the bots play under More options. Grandmaster plays with 2, 3 or 8 players.</p>}
        {host && !canResize(players.length === MAX_PLAYERS ? players.length - 1 : players.length + 1) && <p>Change Grandmaster to another bot before resizing this table.</p>}
        {host && players.length < MAX_PLAYERS && canResize(players.length + 1) && (
          <Button variant="outline" className="w-full" onClick={() => onSetNumPlayers(players.length + 1)}>
            <Plus aria-hidden /> Add a seat
          </Button>
        )}

        <p role="status" className="font-semibold">
          {host
            ? waiting ?? 'Everyone is ready.'
            : matchmaking
              ? 'Waiting for the other players…'
              : ready ? `You are ready. ${players[state.creator]?.name ?? 'The host'} starts the game.` : 'Tap the button when you are ready.'}
        </p>
        <div className="flex flex-wrap justify-end gap-2">
          <div className="mr-auto">
            <LeaveGame label="Leave" title="Leave this room?" stay="Stay" confirm="Leave" onLeave={onLeave}>
              You can come back with the code while there is a free seat.
            </LeaveGame>
          </div>
          {host ? (
            <Button size="lg" className="grow" disabled={waiting !== null} onClick={onStartGame}>Start game</Button>
          ) : !matchmaking && (ready
            ? <Button size="lg" variant="outline" className="grow" onClick={() => onSetReady(false)}>Not ready after all</Button>
            : <Button size="lg" className="grow" onClick={() => onSetReady(true)}>I am ready</Button>
          )}
        </div>
        {!host && <p className="text-muted-foreground">Time for each turn: {turnTime(state.turn_timer_secs).toLowerCase()}</p>}
      </section>

      {host && (
        <More className="lg:col-start-2">
          <Field label="Time for each turn" hint="When it runs out, a random move is played.">{(control) => (
            <Choice
              control={control}
              value={state.turn_timer_secs?.toString() ?? 'unlimited'}
              options={TURN_TIMES}
              onChange={(value) => onSetTurnTimer(value === 'unlimited' ? null : Number(value))}
            />
          )}</Field>
          {state.available_rules.length > 1 && (
            <Field label="Rules">{(control) => (
              <Choice control={control} value={state.rules} options={state.available_rules.map((rule) => [rule, rule])} onChange={onSetRules} />
            )}</Field>
          )}
          {bots.length > 0 ? (
            <fieldset className="space-y-2">
              <legend className="mb-1.5 font-semibold">How the bots play</legend>
              {bots.map(({ slot, name, strategy }) => (
                <div key={slot} className="flex flex-wrap items-center gap-x-3 gap-y-1">
                  <span className="w-16 break-words">{name}</span>
                  <BotPicker
                    value={strategy.split(':')[0]}
                    strategies={state.available_strategies}
                    label={`How ${name} plays`}
                    onChange={(value) => onConfigureSlot(slot, `Bot:${value}`)}
                  />
                </div>
              ))}
            </fieldset>
          ) : (
            <p className="text-muted-foreground">Add a bot to choose how it plays.</p>
          )}
        </More>
      )}

      {managing !== null && players[managing] && isPerson(players[managing]) && (
        <ManagePlayer
          key={managing}
          player={players[managing]}
          onClose={() => setManaging(null)}
          onPromote={() => onPromoteHost(managing)}
          onKick={() => onKickPlayer(managing)}
          onBan={() => onBanPlayer(managing)}
        />
      )}
    </div>
  );
}

function IconButton({ label, onClick }: { label: string; onClick: () => void }) {
  return <Button variant="ghost" size="icon" aria-label={label} onClick={onClick}><X className="size-5" aria-hidden /></Button>;
}

function Choice({ control, value, options, onChange }: {
  control: { id: string; 'aria-describedby': string | undefined };
  value: string;
  options: string[][];
  onChange: (value: string) => void;
}) {
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger className="w-full" {...control}><SelectValue /></SelectTrigger>
      <SelectContent>
        {options.map(([option, label]) => <SelectItem key={option} value={option}>{label}</SelectItem>)}
      </SelectContent>
    </Select>
  );
}

/** `ready` is null where nobody has to say so. */
function Presence({ player, ready }: { player: Player; ready: boolean | null }) {
  if (player.disconnect_secs != null) {
    return <span className="text-destructive">away, {Math.max(0, AWAY_SECS - player.disconnect_secs)} s left</span>;
  }
  if (!player.connected) return <span className="text-destructive">not connected</span>;
  if (ready === null) return null;
  return <span className={ready ? 'font-semibold text-good' : 'text-muted-foreground'}>{ready ? 'ready' : 'not ready yet'}</span>;
}

/** Counts down from what the server said. Given a new `key` with every new number. */
function ClosingSoon({ secs }: { secs: number }) {
  const [left, setLeft] = useState(secs);
  useEffect(() => {
    const end = Date.now() + secs * 1000;
    const timer = setInterval(() => setLeft(Math.max(0, Math.round((end - Date.now()) / 1000))), 1000);
    return () => clearInterval(timer);
  }, [secs]);
  if (left > WARN_SECS) return null;
  return <p className="font-semibold text-last">This room closes in {Math.floor(left / 60)}:{String(left % 60).padStart(2, '0')} if nothing happens.</p>;
}

/** What a host can do about someone else. */
function ManagePlayer({ player, onClose, onPromote, onKick, onBan }: {
  player: Player;
  onClose: () => void;
  onPromote: () => void;
  onKick: () => void;
  onBan: () => void;
}) {
  const [banning, setBanning] = useState(false);
  const sameNetwork = player.shares_ip_with_host === true;
  const row = (label: string, hint: ReactNode, onClick: () => void, close = true) => (
    <Button
      variant="outline"
      className="grid h-auto justify-start justify-items-start gap-0 py-2 text-left"
      onClick={() => { onClick(); if (close) onClose(); }}
    >
      {label} <span className="text-sm font-normal text-muted-foreground">{hint}</span>
    </Button>
  );
  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{banning ? `Ban ${player.name}?` : player.name}</DialogTitle>
          <DialogDescription>
            {banning ? 'They leave the room and cannot come back to it.' : 'You are the host of this room.'}
          </DialogDescription>
        </DialogHeader>
        {banning ? (
          <>
            {sameNetwork ? (
              <Notice kind="problem">You are both on the same network, so this would ban you, too.</Notice>
            ) : (
              <p>This also keeps out everyone else on the same network, such as the same home Wi-Fi.</p>
            )}
            <div className="flex flex-wrap justify-end gap-2">
              <Button variant="outline" onClick={() => setBanning(false)}>Cancel</Button>
              <Button variant="destructive" disabled={sameNetwork} onClick={() => { onBan(); onClose(); }}>Ban</Button>
            </div>
          </>
        ) : (
          <div className="grid gap-2">
            {row('Make host', 'They start the game instead of you.', onPromote)}
            {row('Remove from the room', 'They can come back with the code.', onKick)}
            {row('Ban…', 'They cannot come back.', () => setBanning(true), false)}
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
