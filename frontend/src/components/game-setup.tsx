import { useMemo, useRef, useState, type FormEvent } from 'react';
import { Link } from 'react-router-dom';
import { Bot, UserPlus, X } from 'lucide-react';
import { BotBadge } from '@/components/bot-badge';
import { BotPicker, grandmasterHint, grandmasterTable, usualBot } from '@/components/bot-picker';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { More } from '@/components/ui/more';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { assignNames, typedNames } from '@/lib/bot-names';
import type { PlayConfig, PlayerType } from '@/types';

const MAX_PLAYERS = 8;
const randomSeed = () => Math.floor(Math.random() * 1000000);

interface Seat {
  key: number;
  type: PlayerType;
  name: string;
}

/** Who plays on this device. Ready to start as it opens: one person against one bot, or the same as last time. */
export function GameSetup({ rules, strategies, onStart, hasSavedGame, onResume, onImport, lastConfig }: {
  rules: string[];
  strategies: string[];
  onStart: (config: PlayConfig) => void;
  hasSavedGame: boolean;
  onResume: () => void;
  onImport: (json: string) => void;
  lastConfig: PlayConfig | null;
}) {
  const file = useRef<HTMLInputElement>(null);
  const bot: PlayerType = `Bot:${usualBot(strategies)}`;
  const nextKey = useRef(MAX_PLAYERS);
  const [seats, setSeats] = useState<Seat[]>(() => {
    const types = lastConfig?.player_types ?? ['Human', bot];
    const names = lastConfig ? typedNames(lastConfig.player_names, types) : [];
    return types.map((type, key) => ({ key, type, name: names[key] ?? '' }));
  });
  const [ruleSet, setRuleSet] = useState(lastConfig?.rules ?? 'Standard');
  const [seed, setSeed] = useState(randomSeed);

  const names = useMemo(() => assignNames(seats.map(({ name }) => name), seats.map(({ type }) => type)), [seats]);
  const change = (key: number, to: Partial<Seat>) => setSeats((all) => all.map((seat) => (seat.key === key ? { ...seat, ...to } : seat)));
  const add = (type: PlayerType) => setSeats((all) => [...all, { key: nextKey.current++, type, name: '' }]);
  const people = seats.filter(({ type }) => type === 'Human').length;
  const bots = seats.flatMap((seat, i) => (seat.type === 'Human' ? [] : [{ ...seat, called: names[i] }]));
  const grandmaster = seats.some(s => s.type === 'Bot:Grandmaster');
  const full = seats.length >= MAX_PLAYERS;
  const incompatible = grandmaster && !grandmasterTable(seats.length);

  const start = (event: FormEvent) => {
    event.preventDefault();
    if (incompatible) return;
    onStart({
      num_players: seats.length,
      player_names: names,
      player_types: seats.map(({ type }) => type),
      rules: ruleSet,
      seed,
    });
  };

  return (
    <div className="space-y-5">
      {hasSavedGame && (
        <div className="space-y-2 rounded-lg border bg-card p-4">
          <p>Your last game is not finished. A new one takes its place.</p>
          <Button size="lg" className="w-full" onClick={onResume}>Continue your game</Button>
        </div>
      )}

      <form onSubmit={start} className="space-y-4 rounded-lg border bg-card p-4 sm:p-6">
        <h2 className="text-3xl">Who is playing?</h2>
        <ol className="space-y-2">
          {seats.map((seat, i) => (
            <li key={seat.key} className="flex items-center gap-2">
              {seat.type === 'Human' ? (
                <Input
                  className="min-w-0 flex-1"
                  value={seat.name}
                  placeholder={people === 1 ? 'You' : names[i]}
                  aria-label={people === 1 ? 'Your name' : `Name of player ${i + 1}`}
                  maxLength={32}
                  autoComplete="off"
                  onChange={(event) => change(seat.key, { name: event.target.value })}
                />
              ) : (
                <span className="flex min-h-11 min-w-0 flex-1 items-center gap-2 rounded-md bg-muted px-3">
                  <span className="min-w-0 break-words">{names[i]}</span>
                  <BotBadge name={names[i]} strategy={seat.type.slice(4)} />
                </span>
              )}
              {seats.length > 2 && (
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  aria-label={`Remove ${names[i]}`}
                  onClick={() => setSeats((all) => all.filter(({ key }) => key !== seat.key))}
                >
                  <X className="size-5" aria-hidden />
                </Button>
              )}
            </li>
          ))}
        </ol>
        <div className="flex flex-wrap gap-2 *:grow">
          <Button type="button" variant="outline" disabled={full} onClick={() => add('Human')}>
            <UserPlus aria-hidden /> Add a person
          </Button>
          <Button type="button" variant="outline" disabled={full} onClick={() => add(bot)}>
            <Bot aria-hidden /> Add a bot
          </Button>
        </div>
        {people > 1 && <p className="text-muted-foreground">You pass the device around. It turns to whoever plays next.</p>}
        {incompatible && <p role="status">{grandmasterHint}</p>}
        {bots.length > 0 && <p className="text-muted-foreground">Choose a strategy for each bot under More options.</p>}
        {people === 0 && <p className="text-muted-foreground">Only bots: you can watch them play.</p>}
        <Button type="submit" disabled={incompatible} size="lg" variant={hasSavedGame ? 'secondary' : 'default'} className="w-full">
          Start game
        </Button>
      </form>

      <More>
        {bots.length > 0 && (
          <fieldset className="space-y-2">
            <legend className="mb-1.5 font-semibold">How the bots play</legend>
            {bots.map(({ key, type, called }) => (
              <div key={key} className="flex flex-wrap items-center gap-x-3 gap-y-1">
                <span className="w-16 break-words">{called}</span>
                <BotPicker
                  value={type.slice(4)}
                  strategies={strategies}
                  players={seats.length}
                  label={`How ${called} plays`}
                  onChange={(value) => change(key, { type: `Bot:${value}` })}
                />
              </div>
            ))}
            <Link to="/rules/strategies" className="link inline-flex min-h-11 items-center">Meet the bots</Link>
          </fieldset>
        )}
        {rules.length > 1 && (
          <Field label="Rules">{(control) => (
            <Select value={ruleSet} onValueChange={setRuleSet}>
              <SelectTrigger className="w-full" {...control}><SelectValue /></SelectTrigger>
              <SelectContent>
                {rules.map((rule) => <SelectItem key={rule} value={rule}>{rule}</SelectItem>)}
              </SelectContent>
            </Select>
          )}</Field>
        )}
        <Field label="Deal number" hint="The same number deals the same cards again.">{(control) => (
          <div className="flex flex-wrap gap-2">
            <Input
              {...control}
              type="number"
              inputMode="numeric"
              value={seed}
              onChange={(event) => setSeed(parseInt(event.target.value) || 0)}
              className="w-36"
            />
            <Button type="button" variant="outline" onClick={() => setSeed(randomSeed())}>Another number</Button>
          </div>
        )}</Field>
        <div>
          <Button type="button" variant="outline" onClick={() => file.current?.click()}>Open a saved game file</Button>
          <input
            ref={file}
            type="file"
            accept=".json"
            className="hidden"
            onChange={(event) => {
              void event.target.files?.[0]?.text().then(onImport);
              event.target.value = '';
            }}
          />
        </div>
      </More>

      <p className="text-muted-foreground">
        Does everyone have a phone? <Link to="/play/online" className="link">Play online</Link> instead.
      </p>
    </div>
  );
}
