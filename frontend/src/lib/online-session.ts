import { PartySeatSchema } from '@/schemas';
import type { PartySeat } from '@/types';

/** Longest player name the server accepts. */
export const MAX_PLAYER_NAME_LENGTH = 32;

export const ROOM_CODE_LENGTH = 6;

/** The room code in what someone typed or pasted, which can be a whole link to the room. */
export function roomCodeIn(text: string): string {
  const code = /\/rooms\/([a-z0-9]+)/i.exec(text)?.[1] ?? text;
  return code.toUpperCase().replace(/[^A-Z0-9]/g, '').slice(0, ROOM_CODE_LENGTH);
}

export function roomHeaders(bearer: string | null): HeadersInit {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' };
  if (bearer) headers.Authorization = `Bearer ${bearer}`;
  return headers;
}

const RETRIES = 5;
const RETRY_MS = 2000;

/**
 * `fetch`, but asks again while the game server cannot check sign-ins, which is
 * brief and says nothing about the player.
 */
export async function fetchAsPlayer(url: string, init?: RequestInit, fetchImpl: typeof fetch = fetch): Promise<Response> {
  for (let retries = RETRIES; ; retries--) {
    const res = await fetchImpl(url, init);
    if (res.status !== 503 || retries === 0) return res;
    const body = await res.clone().json().catch(() => null) as { error?: { code?: string } } | null;
    if (body?.error?.code !== 'AccountsUnreachable') return res;
    await new Promise(resolve => setTimeout(resolve, RETRY_MS));
  }
}

const ERROR_TEXT: Record<string, string> = {
  RoomFull: 'This game is full. You can try again if someone leaves.',
  GameAlreadyStarted: 'This game has already started, so you can’t join it right now.',
  PartyLinkInvalid: 'This party link is not valid. Ask for a new one.',
};

export async function responseError(res: Response): Promise<Error> {
  const body = await res.json().catch(() => null) as { error?: { code?: string; message?: string } } | null;
  return new Error(ERROR_TEXT[body?.error?.code ?? ''] ?? body?.error?.message ?? 'Something went wrong joining the game.');
}

/** The other games share this storage, so it can be full through no fault of ours. */
function trySetItem(storage: Storage, key: string, value: string) {
  try {
    storage.setItem(key, value);
  } catch { /* The page plays on; only a reload forgets this. */ }
}

const CURRENT_ROOM = 'skyjo-online-room';
const seatKey = (roomCode: string) => `skyjo-online-seat-${roomCode}`;

/** The seat this tab plays online; `/play/online` picks it up. Seats in other rooms are kept. */
export function storeOnlineSession(seat: PartySeat) {
  trySetItem(sessionStorage, seatKey(seat.room_code), JSON.stringify(seat));
  setCurrentRoom(seat.room_code);
}

/** The room that `/play/online` goes back to. */
export function setCurrentRoom(roomCode: string) {
  trySetItem(sessionStorage, CURRENT_ROOM, roomCode);
}

/** This tab's seat in the given room, or in the one it played last. */
export function loadOnlineSession(roomCode = sessionStorage.getItem(CURRENT_ROOM)): PartySeat | null {
  return roomCode ? parseSeat(sessionStorage.getItem(seatKey(roomCode))) : null;
}

export function forgetOnlineSession(roomCode: string) {
  sessionStorage.removeItem(seatKey(roomCode));
  leaveCurrentRoom();
}

/** `/play/online` no longer goes back to the room, but its seat is kept. */
export function leaveCurrentRoom() {
  sessionStorage.removeItem(CURRENT_ROOM);
}

function parseSeat(json: string | null): PartySeat | null {
  try {
    const parsed = PartySeatSchema.safeParse(JSON.parse(json ?? 'null'));
    return parsed.success ? parsed.data : null;
  } catch {
    return null;
  }
}

/** Kept per tab for the online forms, and per browser for party links. */
export function rememberPlayerName(name: string) {
  trySetItem(sessionStorage, 'skyjo-online-name', name);
  trySetItem(localStorage, 'skyjo-online-name', name);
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
  return parseSeat(localStorage.getItem(partyKey(partyId)));
}

export function savePartySeat(partyId: string, seat: PartySeat) {
  trySetItem(localStorage, partyKey(partyId), JSON.stringify(seat));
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
