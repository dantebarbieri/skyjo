import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';

/** The bot that plays when nobody chose one. */
export const usualBot = (strategies: string[]) => (strategies.includes('Greedy') ? 'Greedy' : strategies[0] ?? 'Random');

/** Which way a bot plays. Older setups may name a version, "Genetic:gen-42"; there is only one now. */
export function BotPicker({ value, strategies, label, onChange }: {
  value: string;
  strategies: string[];
  label: string;
  onChange: (value: string) => void;
}) {
  return (
    <Select value={value.split(':')[0]} onValueChange={onChange}>
      <SelectTrigger className="min-w-0 flex-1 basis-32" aria-label={label}><SelectValue /></SelectTrigger>
      <SelectContent>
        {strategies.map((strategy) => <SelectItem key={strategy} value={strategy}>{strategy}</SelectItem>)}
      </SelectContent>
    </Select>
  );
}
