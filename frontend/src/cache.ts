import type { CacheEntry, CacheExportFile, GameHistory, ProgressStats, SimConfig } from './types';
import { CacheEntrySchema, CacheExportFileSchema, SimConfigSchema, ProgressStatsSchema } from './schemas';
import { z } from 'zod';

// Relaxed schema for import: validates metadata strictly but accepts any array for histories,
// since histories may have been produced by older versions with different shapes.
const CacheImportSchema = z.object({
  format: z.literal('skyjo-sim-cache'),
  version: z.literal(1),
  config: SimConfigSchema,
  stats: ProgressStatsSchema,
  gamesCompleted: z.number().int().nonnegative(),
  totalGames: z.number().int().nonnegative(),
  elapsedMs: z.number().nonnegative(),
  histories: z.array(z.any()).nullable(),
  exportedAt: z.number().int().nonnegative(),
});

const INDEX_KEY = 'skyjo_cache_index';
const SIM_PREFIX = 'skyjo_sim_';
const HIST_PREFIX = 'skyjo_hist_';

/**
 * Every game on the shared host keeps its saves in the same storage, about five
 * million characters in all, so this cache takes a small part of it.
 */
export const MAX_CACHE_CHARS = 1_000_000;
export const MAX_CACHE_ENTRIES = 20;

function djb2Hash(str: string): string {
  let hash = 5381;
  for (let i = 0; i < str.length; i++) {
    hash = ((hash << 5) + hash + str.charCodeAt(i)) >>> 0;
  }
  return hash.toString(36);
}

function computeCacheKey(config: SimConfig): string {
  const obj = {
    strategies: config.strategies,
    rules: config.rules,
    seed: config.seed,
    num_games: config.num_games,
    maxTurnsPerRound: config.maxTurnsPerRound,
  };
  return djb2Hash(JSON.stringify(obj));
}

function getIndex(): string[] {
  try {
    const raw = localStorage.getItem(INDEX_KEY);
    return raw ? JSON.parse(raw) : [];
  } catch {
    return [];
  }
}

function setIndex(index: string[]): boolean {
  return trySetItem(INDEX_KEY, JSON.stringify(index));
}

function touchIndex(key: string): void {
  const index = getIndex();
  if (index[0] !== key) setIndex([key, ...index.filter(k => k !== key)]);
}

export function getCacheEntry(config: SimConfig): CacheEntry | null {
  const key = computeCacheKey(config);
  try {
    const raw = localStorage.getItem(SIM_PREFIX + key);
    if (!raw) return null;
    const result = CacheEntrySchema.safeParse(JSON.parse(raw));
    if (!result.success) return null;
    touchIndex(key);
    return result.data;
  } catch {
    return null;
  }
}

export function getCacheHistories(config: SimConfig): GameHistory[] | null {
  const key = computeCacheKey(config);
  try {
    const raw = localStorage.getItem(HIST_PREFIX + key);
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

function trySetItem(key: string, value: string): boolean {
  try {
    localStorage.setItem(key, value);
    return true;
  } catch {
    return false;
  }
}

function removeEntry(key: string): void {
  localStorage.removeItem(SIM_PREFIX + key);
  localStorage.removeItem(HIST_PREFIX + key);
}

/** Drops the entry used longest ago, but never `keep`. */
function evictOldest(keep: string): boolean {
  const index = getIndex();
  const oldest = index.findLast(k => k !== keep);
  if (oldest === undefined) return false;
  removeEntry(oldest);
  setIndex(index.filter(k => k !== oldest));
  return true;
}

function removeUnlisted(): void {
  const index = new Set(getIndex());
  for (const name of Object.keys(localStorage)) {
    const prefix = [SIM_PREFIX, HIST_PREFIX].find(p => name.startsWith(p));
    if (prefix && !index.has(name.slice(prefix.length))) localStorage.removeItem(name);
  }
}

/** Stores a value of the entry `key`, dropping older entries as far as needed. */
function store(prefix: string, key: string, value: string): boolean {
  if (value.length > MAX_CACHE_CHARS) return false;
  localStorage.removeItem(prefix + key);
  while (getCacheSizeEstimate().used / 2 + value.length > MAX_CACHE_CHARS) {
    if (!evictOldest(key)) return false;
  }
  while (!trySetItem(prefix + key, value)) {
    if (!evictOldest(key)) return false;
  }
  return true;
}

export function saveCacheEntry(
  config: SimConfig,
  stats: ProgressStats,
  meta: { elapsedMs: number; gamesCompleted: number; totalGames: number },
  histories: GameHistory[] | null,
): void {
  const key = computeCacheKey(config);
  const entry: CacheEntry = {
    version: 1,
    key,
    config,
    stats,
    gamesCompleted: meta.gamesCompleted,
    totalGames: meta.totalGames,
    elapsedMs: meta.elapsedMs,
    hasHistories: histories !== null && histories.length > 0,
    savedAt: Date.now(),
  };

  removeUnlisted();
  removeEntry(key);
  const others = getIndex().filter(k => k !== key);
  others.splice(MAX_CACHE_ENTRIES - 1).forEach(removeEntry);
  while (!setIndex([key, ...others])) {
    const oldest = others.pop();
    if (oldest === undefined) return;
    removeEntry(oldest);
  }

  // The statistics matter more than the histories, so make sure of them first.
  const statsOnly = JSON.stringify({ ...entry, hasHistories: false });
  if (!store(SIM_PREFIX, key, statsOnly)) {
    deleteCacheEntry(key);
    return;
  }
  if (entry.hasHistories && store(HIST_PREFIX, key, JSON.stringify(histories))) {
    if (!trySetItem(SIM_PREFIX + key, JSON.stringify(entry))) localStorage.removeItem(HIST_PREFIX + key);
  }
}

export function listCacheEntries(): CacheEntry[] {
  const index = getIndex();
  const entries: CacheEntry[] = [];
  for (const key of index) {
    try {
      const raw = localStorage.getItem(SIM_PREFIX + key);
      if (raw) {
        const result = CacheEntrySchema.safeParse(JSON.parse(raw));
        if (result.success) entries.push(result.data);
      }
    } catch {
      // skip corrupt entries
    }
  }
  return entries;
}

export function deleteCacheEntry(key: string): void {
  removeEntry(key);
  const index = getIndex().filter(k => k !== key);
  setIndex(index);
}

export function clearCache(): void {
  const index = getIndex();
  index.forEach(removeEntry);
  setIndex([]);
}

export function exportCacheEntry(key: string): string | null {
  try {
    const raw = localStorage.getItem(SIM_PREFIX + key);
    if (!raw) return null;
    const parseResult = CacheEntrySchema.safeParse(JSON.parse(raw));
    if (!parseResult.success) return null;
    const entry = parseResult.data;

    const histRaw = localStorage.getItem(HIST_PREFIX + key);
    const histories: GameHistory[] | null = histRaw ? JSON.parse(histRaw) : null;

    const exportObj: CacheExportFile = {
      format: 'skyjo-sim-cache',
      version: 1,
      config: entry.config,
      stats: entry.stats,
      gamesCompleted: entry.gamesCompleted,
      totalGames: entry.totalGames,
      elapsedMs: entry.elapsedMs,
      histories,
      exportedAt: Date.now(),
    };
    return JSON.stringify(exportObj);
  } catch {
    return null;
  }
}

export function importCacheEntry(json: string): string | null {
  try {
    const result = CacheImportSchema.safeParse(JSON.parse(json));
    if (!result.success) return null;
    const obj = result.data;

    saveCacheEntry(obj.config, obj.stats, {
      elapsedMs: obj.elapsedMs,
      gamesCompleted: obj.gamesCompleted,
      totalGames: obj.totalGames,
    }, obj.histories);

    return computeCacheKey(obj.config);
  } catch {
    return null;
  }
}

export function getCacheSizeEstimate(): { used: number; entries: number } {
  const index = getIndex();
  let used = 0;
  for (const key of index) {
    const sim = localStorage.getItem(SIM_PREFIX + key);
    const hist = localStorage.getItem(HIST_PREFIX + key);
    if (sim) used += sim.length * 2;
    if (hist) used += hist.length * 2;
  }
  return { used, entries: index.length };
}
