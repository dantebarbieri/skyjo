import type { Slot } from '../types';
import { fetchAsPlayer } from '@/lib/online-session';
import { API } from '@/lib/paths';

/** Replay bundle layouts this build can render (`skyjo-server` `REPLAY_FORMAT`). */
export const SUPPORTED_REPLAY_FORMATS = [1];
/** Rules revisions this build understands (`skyjo-core` `RULES_REV`). */
export const SUPPORTED_RULES_REVS = [2];

/** Engine state after a step, as stored in the bundle (`GameSnapshot`). */
export interface ReplayView {
  num_players: number;
  player_names: string[];
  num_rows: number;
  num_cols: number;
  round_number: number;
  phase: string;
  current_player: number;
  boards: Slot[][];
  deck: number[];
  discard_piles: number[][];
  cumulative_scores: number[];
}

export interface ReplayStep {
  idx: number;
  actor_seat?: number;
  label: string;
  view_after: ReplayView;
}

export interface ReplayBundle {
  replay_format: number;
  game: string;
  rules_rev: number;
  engine_build: string;
  header: {
    seats: { seat: number; display_name: string; bot_strategy?: string }[];
    config: { rules_name: string; num_players: number };
    outcome: { final_scores: number[]; winners: number[]; rounds: number } | null;
  };
  steps: ReplayStep[];
}

export type ReplayLoad =
  | { status: 'ok'; bundle: ReplayBundle }
  | { status: 'unsupported'; raw: unknown }
  | { status: 'unavailable' };

export function isSupportedBundle(raw: unknown): raw is ReplayBundle {
  if (!raw || typeof raw !== 'object') return false;
  const b = raw as Partial<ReplayBundle>;
  return (
    typeof b.replay_format === 'number' &&
    SUPPORTED_REPLAY_FORMATS.includes(b.replay_format) &&
    typeof b.rules_rev === 'number' &&
    SUPPORTED_RULES_REVS.includes(b.rules_rev) &&
    Array.isArray(b.steps) &&
    b.steps.length > 0
  );
}

/**
 * Fetch `/api/replays/{localRef}`. Games with account seats need the game
 * token of a seated account; the server answers 404 for anyone else, for live
 * games and for missing bundles alike.
 */
export async function loadReplay(
  localRef: string,
  token: string | null,
  fetchImpl: typeof fetch = fetch,
): Promise<ReplayLoad> {
  const res = await fetchAsPlayer(`${API}/replays/${encodeURIComponent(localRef)}`, {
    headers: token ? { Authorization: `Bearer ${token}` } : {},
  }, fetchImpl);
  if (!res.ok) return { status: 'unavailable' };
  const raw: unknown = await res.json();
  return isSupportedBundle(raw) ? { status: 'ok', bundle: raw } : { status: 'unsupported', raw };
}

/** Board slot at (row, col); boards are column-major. */
export function slotAt(view: ReplayView, player: number, row: number, col: number): Slot {
  return view.boards[player][col * view.num_rows + row];
}
