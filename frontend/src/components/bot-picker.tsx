import { useEffect, useState } from 'react';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { API } from '@/lib/paths';

/** The bot that plays when nobody chose one. */
export const usualBot = (strategies: string[]) => (strategies.includes('Greedy') ? 'Greedy' : strategies[0] ?? 'Random');

const LATEST = '__latest__';

/** Which way a bot plays. `value` is "Greedy", or "Genetic:gen-42" for an older version of that one. */
export function BotPicker({ value, strategies, label, newestOnly = false, onChange }: {
  value: string;
  strategies: string[];
  label: string;
  /** Online rooms always have the newest version. */
  newestOnly?: boolean;
  onChange: (value: string) => void;
}) {
  const [type, version = LATEST] = value.split(/:(.*)/);
  const [versions, setVersions] = useState<string[]>([]);
  const genetic = type === 'Genetic' && !newestOnly;
  useEffect(() => {
    if (!genetic) return;
    fetch(`${API}/genetic/saved`)
      .then((res) => (res.ok ? res.json() : []))
      .then((saved: { name: string }[]) => setVersions(saved.map(({ name }) => name)))
      .catch(() => {});
  }, [genetic]);
  const older = version === LATEST || versions.includes(version) ? versions : [version, ...versions];

  return (
    <div className="flex min-w-0 flex-1 flex-wrap gap-2">
      <Select value={type} onValueChange={onChange}>
        <SelectTrigger className="min-w-0 flex-1 basis-32" aria-label={label}><SelectValue /></SelectTrigger>
        <SelectContent>
          {strategies.map((strategy) => <SelectItem key={strategy} value={strategy}>{strategy}</SelectItem>)}
        </SelectContent>
      </Select>
      {genetic && older.length > 0 && (
        <Select value={version} onValueChange={(next) => onChange(next === LATEST ? type : `${type}:${next}`)}>
          <SelectTrigger className="min-w-0 flex-1 basis-32" aria-label={`${label}: version`}><SelectValue /></SelectTrigger>
          <SelectContent>
            <SelectItem value={LATEST}>Newest version</SelectItem>
            {older.map((name) => <SelectItem key={name} value={name}>{name}</SelectItem>)}
          </SelectContent>
        </Select>
      )}
    </div>
  );
}
