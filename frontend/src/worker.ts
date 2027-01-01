import init, { simulate_one } from '../pkg/skyjo_wasm.js';
import type { GameStats, ProgressStats, SimConfig, WorkerRequest, WorkerResponse } from './types';
import { GameStatsSchema } from './schemas';

let stopped = false;

function post(msg: WorkerResponse) {
  self.postMessage(msg);
}

async function initialize() {
  const wasmUrl = new URL('../pkg/skyjo_wasm_bg.wasm', import.meta.url);
  await init(wasmUrl);
  post({ type: 'ready' });
}

async function runSimulation(config: SimConfig) {
  stopped = false;

  const numPlayers = config.strategies.length;
  const totalGames = config.num_games;

  const wins = new Array(numPlayers).fill(0);
  const scoreSums = new Array(numPlayers).fill(0);
  const minScores = new Array(numPlayers).fill(Infinity);
  const maxScores = new Array(numPlayers).fill(-Infinity);
  let totalRounds = 0;
  let totalTurns = 0;
  let gamesCompleted = 0;

  let lastProgressTime = performance.now();

  for (let i = 0; i < totalGames; i++) {
    if (stopped) break;

    const seed = config.seed + i;
    const gameConfig = JSON.stringify({
      seed,
      strategies: config.strategies,
      rules: config.rules,
      max_turns_per_round: config.maxTurnsPerRound,
    });

    let stats: GameStats;
    try {
      const parsed = JSON.parse(simulate_one(gameConfig));
      if (parsed && typeof parsed === 'object' && 'error' in parsed) {
        post({ type: 'error', message: `Game ${i + 1} (seed ${seed}): ${parsed.error}` });
        return;
      }
      stats = GameStatsSchema.parse(parsed);
    } catch (e) {
      post({ type: 'error', message: `Game ${i + 1} (seed ${seed}) crashed: ${e}` });
      return;
    }

    for (const w of stats.winners) {
      wins[w]++;
    }
    for (let p = 0; p < numPlayers; p++) {
      const score = stats.final_scores[p];
      scoreSums[p] += score;
      if (score < minScores[p]) minScores[p] = score;
      if (score > maxScores[p]) maxScores[p] = score;
    }
    totalRounds += stats.num_rounds;
    totalTurns += stats.total_turns;
    gamesCompleted++;

    // Post progress and yield every ~50ms to process a stop message
    const now = performance.now();
    if (now - lastProgressTime >= 50) {
      post({
        type: 'progress',
        stats: buildProgressStats(numPlayers, gamesCompleted, wins, scoreSums, minScores, maxScores, totalRounds, totalTurns),
        gamesCompleted,
        totalGames,
      });
      lastProgressTime = now;
      // Always yield to let the event loop process incoming messages
      await new Promise<void>((r) => setTimeout(r, 0));
    }
  }

  post({
    type: 'complete',
    stats: buildProgressStats(numPlayers, gamesCompleted, wins, scoreSums, minScores, maxScores, totalRounds, totalTurns),
    gamesCompleted,
    totalGames,
  });
}

function buildProgressStats(
  numPlayers: number,
  gamesCompleted: number,
  wins: number[],
  scoreSums: number[],
  minScores: number[],
  maxScores: number[],
  totalRounds: number,
  totalTurns: number
): ProgressStats {
  const n = Math.max(gamesCompleted, 1);
  return {
    num_games: gamesCompleted,
    num_players: numPlayers,
    wins_per_player: [...wins],
    win_rate_per_player: wins.map((w) => w / n),
    avg_score_per_player: scoreSums.map((s) => s / n),
    min_score_per_player: minScores.map((m) => (m === Infinity ? 0 : m)),
    max_score_per_player: maxScores.map((m) => (m === -Infinity ? 0 : m)),
    avg_rounds_per_game: totalRounds / n,
    avg_turns_per_game: totalTurns / n,
  };
}

self.addEventListener('message', ({ data }: MessageEvent<WorkerRequest>) => {
  if (data.type === 'start') void runSimulation(data.config);
  else stopped = true;
});

initialize().catch((e) => {
  post({ type: 'error', message: `WASM init failed: ${e}` });
});
