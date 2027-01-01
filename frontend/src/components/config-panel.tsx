import { useState } from 'react';
import { Plus, X } from 'lucide-react';
import { BotPicker, grandmasterHint, grandmasterTable, usualBot } from '@/components/bot-picker';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { More } from '@/components/ui/more';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import type { SimConfig } from '../types';

const AMOUNTS = [10, 100, 1000, 10000];
const MAX_PLAYERS = 8;
const MAX_TURNS = 10000;

/** Which bots play each other, and how often. */
export default function ConfigPanel({ strategies, rules, onStart, running }: {
  strategies: string[];
  rules: string[];
  onStart: (config: SimConfig) => void;
  running: boolean;
}) {
  const [bots, setBots] = useState(() => {
    const first = usualBot(strategies);
    const second = strategies.includes('Statistician') ? 'Statistician' : strategies.find((name) => name !== first) ?? first;
    return [{ key: 0, strategy: first }, { key: 1, strategy: second }];
  });
  const [games, setGames] = useState(100);
  const [seed, setSeed] = useState(42);
  const [ruleSet, setRuleSet] = useState(rules[0] ?? 'Standard');
  const incompatible = !grandmasterTable(bots.length) && bots.some(b => b.strategy === 'Grandmaster');

  return (
    <form
      className="space-y-4 rounded-lg border bg-card p-4 sm:p-6"
      onSubmit={(event) => {
        event.preventDefault();
        if (incompatible) return;
        onStart({
          num_games: games,
          seed,
          strategies: bots.map(({ strategy }) => strategy),
          rules: ruleSet,
          maxTurnsPerRound: MAX_TURNS,
        });
      }}
    >
      <h2 className="text-3xl">Who plays?</h2>
      <ol className="space-y-2">
        {bots.map(({ key, strategy }, i) => (
          <li key={key} className="flex items-start gap-2">
            <BotPicker
              value={strategy}
              strategies={strategies}
              players={bots.length}
              label={`Bot ${i + 1}`}
              onChange={(value) => setBots((all) => all.map((bot) => (bot.key === key ? { key, strategy: value } : bot)))}
            />
            {bots.length > 2 && (
              <Button type="button" variant="ghost" size="icon" aria-label={`Remove bot ${i + 1}`} onClick={() => setBots((all) => all.filter((bot) => bot.key !== key))}>
                <X className="size-5" aria-hidden />
              </Button>
            )}
          </li>
        ))}
      </ol>
      <Button
        type="button"
        variant="outline"
        className="w-full"
        disabled={bots.length >= MAX_PLAYERS}
        onClick={() => setBots((all) => [...all, { key: Math.max(...all.map(({ key }) => key)) + 1, strategy: usualBot(strategies) }])}
      >
        <Plus aria-hidden /> Add a bot
      </Button>
      <Field label="How many games?">{(control) => (
        <Select value={String(games)} onValueChange={(value) => setGames(Number(value))}>
          <SelectTrigger className="w-full" {...control}><SelectValue /></SelectTrigger>
          <SelectContent>
            {AMOUNTS.map((n) => <SelectItem key={n} value={String(n)}>{n.toLocaleString('en')} games</SelectItem>)}
          </SelectContent>
        </Select>
      )}</Field>
      {incompatible && <p role="status">{grandmasterHint}</p>}
      <Button type="submit" size="lg" className="w-full" disabled={running || incompatible}>Let them play</Button>
      <More>
        <Field label="Deal number" hint="The same number deals the same cards again.">{(control) => (
          <Input {...control} type="number" inputMode="numeric" min={0} className="w-36" value={seed} onChange={(event) => setSeed(parseInt(event.target.value) || 0)} />
        )}</Field>
        {rules.length > 1 && (
          <Field label="Rules">{(control) => (
            <Select value={ruleSet} onValueChange={setRuleSet}>
              <SelectTrigger className="w-full" {...control}><SelectValue /></SelectTrigger>
              <SelectContent>{rules.map((rule) => <SelectItem key={rule} value={rule}>{rule}</SelectItem>)}</SelectContent>
            </Select>
          )}</Field>
        )}
      </More>
    </form>
  );
}
