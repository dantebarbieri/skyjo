/** Where this game lives on the shared host, without a trailing slash (`base` in vite.config.ts). */
export const BASE = import.meta.env.BASE_URL.replace(/\/$/, '');

/** The game server. The proxy removes `BASE`, so its own routes still start at `/api`. */
export const API = `${BASE}/api`;

/** The portal that lists every game, at the root of the shared host. */
export const ALL_GAMES_URL = '/';

/** Every finished game of who is signed in, kept by the shared accounts. */
export const HISTORY_URL = '/accounts/history?game=skyjo';

/** The page of an online room, within the app. Turn alerts and invitations open it too. */
export const roomPath = (roomCode: string) => `/rooms/${roomCode}`;

/** Whether this is a page someone made public, a replay or a scorecard, where nobody is asked who they are. */
export const isSharedPage = (pathname: string) => pathname.startsWith('/shared/') || pathname.startsWith('/scorecard/shared');
