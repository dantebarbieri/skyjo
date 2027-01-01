import { useState, useEffect, useCallback, useRef } from 'react';
import { ZodError } from 'zod';
import { useAuthHeaders } from '@/hooks/use-auth-headers';
import { GameListResponseSchema } from '@/schemas';
import type { GameSummary } from '@/types';
import { fetchAsPlayer } from '@/lib/online-session';
import { API } from '@/lib/paths';

export type SortBy = 'created_at' | 'num_rounds' | 'num_players';
export type SortOrder = 'asc' | 'desc';

export interface LeaderboardFilters {
  playerName: string;
  myGames: boolean;
  numPlayers: number | null;
  rules: string | null;
}

export function useLeaderboard() {
  const { authHeaders, signedIn } = useAuthHeaders();

  const [games, setGames] = useState<GameSummary[]>([]);
  const [total, setTotal] = useState(0);
  const [page, setPage] = useState(1);
  const [perPage, setPerPage] = useState(25);
  const [sortBy, setSortBy] = useState<SortBy>('created_at');
  const [sortOrder, setSortOrder] = useState<SortOrder>('desc');
  const [filters, setFilters] = useState<LeaderboardFilters>({
    playerName: '',
    myGames: false,
    numPlayers: null,
    rules: null,
  });
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  // Debounce player name search
  const [debouncedPlayerName, setDebouncedPlayerName] = useState('');
  const debounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    if (debounceRef.current) clearTimeout(debounceRef.current);
    debounceRef.current = setTimeout(() => {
      setDebouncedPlayerName(filters.playerName);
      setPage(1);
    }, 300);
    return () => {
      if (debounceRef.current) clearTimeout(debounceRef.current);
    };
  }, [filters.playerName]);

  const mine = filters.myGames && signedIn;
  const latestRequest = useRef(0);

  const fetchGames = useCallback(async () => {
    const request = ++latestRequest.current;
    setLoading(true);
    setError(null);

    const params = new URLSearchParams();
    params.set('page', String(page));
    params.set('per_page', String(perPage));
    params.set('sort_by', sortBy);
    params.set('sort_order', sortOrder);

    if (debouncedPlayerName.trim()) {
      params.set('player_name', debouncedPlayerName.trim());
    }
    if (mine) {
      params.set('mine', 'true');
    }
    if (filters.numPlayers !== null) {
      params.set('min_players', String(filters.numPlayers));
      params.set('max_players', String(filters.numPlayers));
    }
    if (filters.rules) {
      params.set('rules', filters.rules);
    }

    try {
      const res = await fetchAsPlayer(`${API}/games?${params.toString()}`, {
        headers: await authHeaders(),
      });
      if (!res.ok) {
        const body = await res.json().catch(() => ({}));
        throw new Error(body?.error?.message ?? `Failed to load games (${res.status})`);
      }

      const data = await res.json();
      const parsed = GameListResponseSchema.parse(data);
      // Signing in asks again, and the answer without names may come last.
      if (request !== latestRequest.current) return;
      setGames(parsed.games);
      setTotal(parsed.total);
    } catch (err) {
      if (request !== latestRequest.current) return;
      if (err instanceof ZodError) {
        setError('Failed to load games: unexpected data format from server');
      } else {
        setError(err instanceof Error ? err.message : 'Failed to load games');
      }
      setGames([]);
      setTotal(0);
    } finally {
      if (request === latestRequest.current) setLoading(false);
    }
  }, [page, perPage, sortBy, sortOrder, debouncedPlayerName, mine, filters.numPlayers, filters.rules, authHeaders]);

  useEffect(() => {
    fetchGames();
  }, [fetchGames]);

  const setSort = useCallback((field: SortBy) => {
    setSortBy((prev) => {
      if (prev === field) {
        setSortOrder((o) => (o === 'asc' ? 'desc' : 'asc'));
      } else {
        setSortOrder('desc');
      }
      return field;
    });
    setPage(1);
  }, []);

  const updateFilters = useCallback((update: Partial<LeaderboardFilters>) => {
    setFilters((prev) => ({ ...prev, ...update }));
    // Reset page for non-playerName changes (playerName resets via debounce)
    if (!('playerName' in update)) {
      setPage(1);
    }
  }, []);

  const updatePerPage = useCallback((newPerPage: number) => {
    setPerPage(newPerPage);
    setPage(1);
  }, []);

  return {
    signedIn,
    games,
    total,
    page,
    perPage,
    sortBy,
    sortOrder,
    filters,
    loading,
    error,
    setPage,
    setPerPage: updatePerPage,
    setSort,
    setFilters: updateFilters,
    refresh: fetchGames,
  };
}
