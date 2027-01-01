import { useEffect, useState } from 'react';
import { useAuthHeaders } from '@/hooks/use-auth-headers';
import { fetchAsPlayer } from '@/lib/online-session';
import { API } from '@/lib/paths';
import { GameListResponseSchema } from '@/schemas';
import type { GameSummary } from '@/types';

const PAGE = 25;

/** The finished online games of who is signed in, newest first. */
export function useOwnGames() {
  const { authHeaders, signedIn } = useAuthHeaders();
  const [games, setGames] = useState<GameSummary[]>([]);
  const [total, setTotal] = useState(0);
  const [pages, setPages] = useState(1);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!signedIn) return;
    let left = false;
    void (async () => {
      try {
        const response = await fetchAsPlayer(`${API}/games?mine=true&page=${pages}&per_page=${PAGE}`, { headers: await authHeaders() });
        if (!response.ok) throw new Error(String(response.status));
        const answer = GameListResponseSchema.parse(await response.json());
        if (left) return;
        setGames((known) => [...known.slice(0, (pages - 1) * PAGE), ...answer.games]);
        setTotal(answer.total);
        setFailed(false);
      } catch {
        if (!left) setFailed(true);
      }
    })();
    return () => {
      left = true;
    };
  }, [signedIn, authHeaders, pages]);

  return signedIn
    ? { games, failed, more: games.length < total ? () => setPages(Math.floor(games.length / PAGE) + 1) : null }
    : { games: [], failed: false, more: null };
}
