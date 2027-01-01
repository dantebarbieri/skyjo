import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';

/** The bot that plays when nobody chose one. */
export const usualBot = (strategies: string[]) => (strategies.includes('Greedy') ? 'Greedy' : strategies[0] ?? 'Random');

export const grandmasterTable = (players: number) => [2, 3, 8].includes(players);
export const grandmasterHint = 'Grandmaster plays at tables of 2, 3 or 8. Change the bot or the number of players.';

/** Which way a bot plays. Older setups may name a version, "Genetic:gen-42"; there is only one now. */
export function BotPicker({ value, strategies, players, label, onChange }: {
  value: string;
  strategies: string[];
  players?: number;
  label: string;
  onChange: (value: string) => void;
}) {
  return (
    <Select value={value.split(':')[0]} onValueChange={onChange}>
      <SelectTrigger className="min-w-0 flex-1 basis-32" aria-label={label}><SelectValue /></SelectTrigger>
      <SelectContent>
        {strategies.map((strategy) => {
          const unavailable = strategy === 'Grandmaster' && players !== undefined && !grandmasterTable(players);
          return <SelectItem key={strategy} value={strategy} disabled={unavailable}>{strategy}{unavailable && ' (2, 3 or 8 players)'}</SelectItem>;
        })}
      </SelectContent>
    </Select>
  );
}
