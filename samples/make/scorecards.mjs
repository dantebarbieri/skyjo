// Scorecards of games with real cards, as an older version of the app kept them. See ../README.md.
//
//   node samples/make/scorecards.mjs --source PATH/manual-scorecard.ts --name NAME
import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const { values: options } = parseArgs({ options: { source: { type: 'string' }, name: { type: 'string' } } });
const cards = await import(resolve(options.source));
const kept = new Map();
const storage = { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) };

function sheet(names, rounds) {
  let game = cards.createGame(names, new Date('2026-12-31T20:00:00Z'));
  rounds.forEach(([scores, out], round) => {
    if (round) game = cards.addRound(game);
    scores.forEach((score, i) => { if (score !== null) game = cards.setScore(game, round, game.players[i].seatId, score); });
    if (out !== undefined) game = cards.setWentOut(game, round, game.players[out].seatId);
  });
  return game;
}
let over = sheet(['Sample Ann', 'Sample Ben'], [[[12, 60], 0], [[30, 45], 0]]);
// Since accounts can keep a sheet too.
if (cards.markEdited) over = { ...over, account: { historyId: '00000000-0000-4000-8000-00000000000b', recorderSeat: 's1', dirty: false, savedAt: '2026-12-31T21:00:00.000Z' } };
cards.saveGame(over, storage);
// One score is missing, and the one who went out was not the lowest.
cards.saveGame(sheet(['Sample Cleo', 'Sample Dan', 'Sample Eve'], [[[20, 9, -2], 0], [[5, null, 14]]]), storage);
cards.saveGame(sheet(['', ''], [[[null, null]]]), storage);
const file = fileURLToPath(new URL(`../scorecards/${options.name}.json`, import.meta.url));
writeFileSync(file, `${JSON.stringify(JSON.parse(kept.get(cards.STORAGE_KEY)), null, 2)}\n`);
console.log(options.name, [...kept.keys()].join());
