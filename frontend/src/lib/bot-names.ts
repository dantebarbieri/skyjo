import type { PlayerType } from '@/types';

/** Names in the order bots receive them (same list as `skyjo-server/src/bot_names.rs`). */
export const BOT_NAMES = [
  'Mia', 'Leo', 'Zoe', 'Max', 'Eva', 'Sam', 'Ivy', 'Kai',
  'Ben', 'Ana', 'Theo', 'Nia', 'Finn', 'Lily', 'Omar', 'Ruby',
];

const key = (name: string) => name.trim().toLowerCase();

/** The first bot name nobody in `taken` uses. */
function pickBotName(taken: string[]): string {
  const used = new Set(taken.map(key));
  for (let round = 1; ; round++) {
    for (const base of BOT_NAMES) {
      const name = round === 1 ? base : `${base} ${round}`;
      if (!used.has(key(name))) return name;
    }
  }
}

/** Every seat's name: what the player typed, or a default for empty entries. */
export function assignNames(typed: string[], types: PlayerType[]): string[] {
  const names = types.map((type, i) => {
    const name = typed[i]?.trim() ?? '';
    return name || (type === 'Human' ? `Player ${i + 1}` : '');
  });
  names.forEach((name, i) => {
    if (!name) names[i] = pickBotName(names);
  });
  return names;
}

/** Whether a bot was named before bots had names of their own: "Bot (Greedy)". */
export function nameHasStrategy(name: string, strategy: string): boolean {
  return name.endsWith(` (${strategy})`);
}

/** The note next to a bot's name in game history: "Greedy bot". */
export function botNote(name: string, strategy?: string | null): string {
  return strategy && !nameHasStrategy(name, strategy) ? `${strategy} bot` : 'bot';
}

/**
 * The setup entries that lead to a finished game's names, with defaults left
 * empty. Older games stored bots as "Bot (Greedy)" or "Name (Greedy)".
 */
export function typedNames(names: string[], types: PlayerType[]): string[] {
  const saved = names.map((name, i) => {
    if (types[i] === 'Human') return name.replace(/^Player \d+$/, '');
    const strategy = types[i].slice(4);
    if (!nameHasStrategy(name, strategy)) return name;
    const base = name.slice(0, -` (${strategy})`.length);
    return base === 'Bot' ? '' : base;
  });
  const typed = saved.map((name, i) => (types[i] === 'Human' ? name : ''));
  saved.forEach((name, i) => {
    if (name && assignNames(typed, types)[i] !== name) typed[i] = name;
  });
  return typed;
}
