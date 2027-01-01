import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { ROOT } from '../scripts/host.mjs';

/** The sample files of one kind, by name. */
export function samples<T>(kind: 'saves' | 'scorecards'): [string, T][] {
  const directory = join(ROOT, 'samples', kind);
  return readdirSync(directory).sort().map((file) => [file.slice(0, -5), JSON.parse(readFileSync(join(directory, file), 'utf8'))]);
}

export interface Save {
  config: { num_players: number; player_names: string[]; player_types?: string[]; rules: string; seed: number };
  actions: { type: string }[];
}

export interface SavedGame {
  save: Save;
  /** Where the version that wrote the save left the game. */
  ends: { round_number: number; current_player: number; deck_remaining: number; discard_sizes: number[]; cumulative_scores: number[]; discard_tops: (number | null)[]; boards: ('Hidden' | 'Cleared' | { Revealed: number })[][] };
}

export const saves = () => samples<{ unfinished: SavedGame; finished: SavedGame }>('saves');

/** What the maker of `samples/databases` saw in the games it played. */
export interface Sample {
  finished: { kind: string; local_ref: string; names: string[]; final_scores: number[]; account?: string }[];
  running: { kind: string; room_code: string; tokens: string[]; names: string[]; scores: number[] }[];
  share: { url: string } | null;
}
