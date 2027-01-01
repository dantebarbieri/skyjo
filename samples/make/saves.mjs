// Saves of games on one device, made with the browser engine of an older version. See ../README.md.
//
//   node samples/make/saves.mjs --engine DIRECTORY_OF_WASM_PACK --name NAME [--types] [--meta]
import { readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const { values: options } = parseArgs({
  // Saves got the kinds of players in April 2026 and an ID and a start in December.
  options: { engine: { type: 'string' }, name: { type: 'string' }, types: { type: 'boolean' }, meta: { type: 'boolean' } },
});
const engine = await import(join(resolve(options.engine), 'skyjo_wasm.js'));
engine.initSync({ module: readFileSync(join(options.engine, 'skyjo_wasm_bg.wasm')) });

/** What a person could do: take low cards, leave high ones, and sometimes change their mind. */
function choose(state, turn) {
  const needed = state.action_needed;
  const board = state.boards[needed.player ?? state.current_player];
  const hidden = board.indexOf('Hidden');
  const open = board.findIndex((slot) => slot !== 'Cleared');
  switch (needed.type) {
    case 'ChooseInitialFlips': return { type: 'InitialFlip', position: hidden };
    case 'ChooseDraw': return state.discard_tops[0] !== null && state.discard_tops[0] < 2 ? { type: 'DrawFromDiscard', pile_index: 0 } : { type: 'DrawFromDeck' };
    case 'ChooseDeckDrawAction': return needed.drawn_card < 4 || hidden < 0 ? { type: 'KeepDeckDraw', position: hidden < 0 ? open : hidden } : { type: 'DiscardAndFlip', position: hidden };
    case 'ChooseDiscardDrawPlacement': return turn % 5 === 0 ? { type: 'UndoDrawFromDiscard' } : { type: 'PlaceDiscardDraw', position: hidden < 0 ? open : hidden };
    case 'RoundOver': return { type: 'ContinueToNextRound' };
  }
}

const samples = {};
for (const [kind, rounds] of [['unfinished', 1], ['finished', Infinity]]) {
  const bot = options.types && 'Greedy';
  const config = {
    num_players: 3, player_names: ['Sample Ann', 'Sample Ben', bot ? 'Sample Bot' : 'Sample Cleo'],
    ...(bot && { player_types: ['Human', 'Human', `Bot:${bot}`] }), rules: 'Standard', seed: 20260413,
  };
  const made = JSON.parse(engine.create_interactive_game(JSON.stringify({ num_players: 3, player_names: config.player_names, rules: config.rules, seed: config.seed })));
  const actions = [];
  let state = made.state;
  for (let turn = 1; state.action_needed.type !== 'GameOver' && !(state.round_number >= rounds && actions.length % 7 === 0 && state.action_needed.type === 'ChooseDraw' && state.current_player === 0); turn++) {
    const computer = bot && state.action_needed.type !== 'RoundOver' && (state.action_needed.player ?? state.current_player) === 2;
    const action = computer ? null : choose(state, turn);
    const done = JSON.parse(computer ? engine.apply_bot_action(made.game_id, bot) : engine.apply_action(made.game_id, JSON.stringify(action)));
    if (done.error) throw new Error(done.error);
    actions.push(done.action ?? action);
    state = done.state;
  }
  const save = { config, actions, ...(options.meta && { client_game_id: '00000000-0000-4000-8000-00000000000a', started_at: '2026-12-15T12:00:00.000Z' }) };
  samples[kind] = { save, ends: state };
}
const file = fileURLToPath(new URL(`../saves/${options.name}.json`, import.meta.url));
writeFileSync(file, `${JSON.stringify(samples)}\n`);
console.log(options.name, samples.unfinished.save.actions.length, samples.finished.save.actions.length, samples.finished.ends.cumulative_scores.join());
