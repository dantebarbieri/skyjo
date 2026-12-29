import { PartySeatSchema } from '@/schemas';
import type { PartySeat } from '@/types';

/** Longest player name the server accepts. */
export const MAX_PLAYER_NAME_LENGTH = 32;

export function roomHeaders(bearer: string | null): HeadersInit {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' };
  if (bearer) headers.Authorization = `Bearer ${bearer}`;
  return headers;
}

/** The seat this tab plays online; `/play/online` picks it up. */
export function storeOnlineSession({ room_code, session_token, player_index }: PartySeat) {
  sessionStorage.setItem('skyjo-online-token', session_token);
  sessionStorage.setItem('skyjo-online-room', room_code);
  sessionStorage.setItem('skyjo-online-player', player_index.toString());
}

/** Kept per tab for the online forms, and per browser for party links. */
export function rememberPlayerName(name: string) {
  sessionStorage.setItem('skyjo-online-name', name);
  localStorage.setItem('skyjo-online-name', name);
}

export function lastPlayerName(): string {
  return sessionStorage.getItem('skyjo-online-name') || localStorage.getItem('skyjo-online-name') || '';
}

const partyKey = (partyId: string) => `skyjo-party-${partyId}`;

/**
 * Party seats are kept per browser, not per tab: tapping the link in a message
 * again opens a new tab, which must return to the same seat.
 */
export function loadPartySeat(partyId: string): PartySeat | null {
  try {
    const parsed = PartySeatSchema.safeParse(JSON.parse(localStorage.getItem(partyKey(partyId)) ?? 'null'));
    return parsed.success ? parsed.data : null;
  } catch {
    return null;
  }
}

export function savePartySeat(partyId: string, seat: PartySeat) {
  localStorage.setItem(partyKey(partyId), JSON.stringify(seat));
}

/** The party whose seat this browser holds in the given room, if any. */
export function partyForRoom(roomCode: string | null): string | null {
  const prefix = partyKey('');
  for (const key of Object.keys(localStorage)) {
    if (!key.startsWith(prefix)) continue;
    const partyId = key.slice(prefix.length);
    if (loadPartySeat(partyId)?.room_code === roomCode) return partyId;
  }
  return null;
}

/**
 * History state for returning to a party after losing the seat. `rejoin` sends
 * the party page to take a new one; `rejoined` marks the room page it leads to
 * until the player is seated, so a second loss shows an error, not a loop.
 */
export interface PartyReturn {
  rejoin?: 'auto' | 'failed';
  rejoined?: boolean;
}

export function clearPartySeat(partyId: string) {
  localStorage.removeItem(partyKey(partyId));
}
