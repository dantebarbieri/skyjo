import type { InteractiveGameState, PlayConfig, PlayerAction } from '@/types';

/** What the engine has to do to tell how old a saved game is. */
export interface SaveEngine {
  rules_rev(): number;
  create_interactive_game(config: string): string;
  apply_action(gameId: number, action: string): string;
  apply_bot_action(gameId: number, strategy: string): string;
  destroy_interactive_game(gameId: number): unknown;
}

interface AgedSave {
  config: PlayConfig;
  actions: PlayerAction[];
  rules_rev?: number;
  client_game_id?: string;
  started_at?: string;
}

/**
 * Whether the engine deals a saved game the same cards as the version that wrote it.
 *
 * Saves say which rules they were played by (`rules_rev`). Those from before that have an ID and a
 * start since December 14, 2026 (`0a178c9`), and still earlier ones have no mark at all. The cards
 * changed on December 9 (`b2c38bd`), so a save without a mark is refused only with proof: a move that
 * is not possible with the cards of today, or a bot that now moves differently. Bots always move the
 * same in the same place, except Genetic, which was still learning then.
 */
export function saveAge(engine: SaveEngine, save: AgedSave): 'current' | 'old' | 'newer' {
  const now = engine.rules_rev();
  if (save.rules_rev !== undefined) return save.rules_rev === now ? 'current' : save.rules_rev < now ? 'old' : 'newer';
  if (save.client_game_id || save.started_at) return 'current';

  const { num_players, player_names, player_types, rules, seed } = save.config;
  const made = JSON.parse(engine.create_interactive_game(JSON.stringify({ num_players, player_names, rules, seed })));
  if (made.error) return 'old';
  try {
    let state: InteractiveGameState = made.state;
    for (const action of save.actions) {
      const need = state.action_needed;
      const type = 'player' in need ? player_types?.[need.player] : undefined;
      const bot = type?.startsWith('Bot:') && !type.startsWith('Bot:Genetic') ? type.slice('Bot:'.length) : null;
      let done = bot === null ? null : JSON.parse(engine.apply_bot_action(made.game_id, bot));
      // A bot this version does not know says nothing about the cards.
      if (!done || done.error) done = JSON.parse(engine.apply_action(made.game_id, JSON.stringify(action)));
      else if (!sameMove(done.action, action)) return 'old';
      if (done.error) return 'old';
      state = done.state;
    }
    return 'current';
  } finally {
    engine.destroy_interactive_game(made.game_id);
  }
}

const sameMove = (a: PlayerAction, b: PlayerAction) =>
  a.type === b.type && ('position' in a ? a.position : null) === ('position' in b ? b.position : null);
