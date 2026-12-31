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

/** The bot playing a seat. */
export interface SeatBot {
  strategy?: string | null;
  /** Playing for someone who left; the seat keeps that person's name. */
  standIn?: boolean;
}

/** The bot in a seat of a local game, or null for a human. */
export function seatBot(type: PlayerType | undefined): SeatBot | null {
  return type?.startsWith('Bot:') ? { strategy: type.slice(4) } : null;
}

/** The server marks a seat held for someone who left as "Name (Bot)". */
export function splitStandIn(name: string): { name: string; standIn: boolean } {
  const standIn = name.endsWith(' (Bot)');
  return { name: standIn ? name.slice(0, -' (Bot)'.length) : name, standIn };
}

/** How each strategy plays, in one sentence (same text as `bots.json`). */
export const BOT_DESCRIPTIONS: Record<string, string> = {
  Random: 'Makes every decision by pure chance; a control for the others.',
  Greedy: 'Takes known-good cards and only keeps draws that strictly improve its board.',
  Gambler: 'Always draws from the deck, replaces hidden cards and chases long-shot column clears.',
  Rusher: 'Reveals everything as fast as possible to end the round early.',
  Defensive: 'Improves its board while denying the next player useful discards.',
  Clearer: 'Builds matching columns to clear them, even keeping high cards to do it.',
  Mimic: 'Copies the board patterns of whoever is leading.',
  Saboteur: 'Controls the discard pile so the next player never finds a useful card.',
  Survivor: 'Adjusts its risk to its cumulative score: bold when safe, cautious near 100.',
  Statistician: 'Counts cards and decides every move by expected value.',
  Genetic: 'A neural network whose weights were evolved by a genetic algorithm.',
};

export function botDescription(strategy: string): string | null {
  return BOT_DESCRIPTIONS[strategy.split(':')[0]] ?? null;
}

/** "Greedy", or "Genetic (gen-42)" for a saved generation ("Genetic:gen-42"). */
export function botTypeLabel(strategy: string, generation = 0): string {
  const [type, saved] = strategy.split(/:(.*)/);
  if (saved) return `${type} (${saved})`;
  return type === 'Genetic' && generation > 0 ? `Genetic (Gen ${generation})` : type;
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
