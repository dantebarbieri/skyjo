import { useState, useEffect, useCallback } from 'react';
import { ZodError } from 'zod';
import { useAuth } from '@/contexts/auth-context';
import { useSharedAccount } from '@/lib/shared-accounts';
import { GameDetailSchema, GameHistorySchema } from '@/schemas';
import type { GameDetail, GameHistory } from '@/types';
import { fetchAsPlayer } from '@/lib/online-session';
import { API } from '@/lib/paths';

export function useGameDetail(gameId: string) {
  const { accessToken } = useAuth();
  const shared = useSharedAccount();
  const accountId = shared.account?.id ?? null;

  const [game, setGame] = useState<GameDetail | null>(null);
  const [replay, setReplay] = useState<GameHistory | null>(null);
  const [loading, setLoading] = useState(true);
  const [replayLoading, setReplayLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const authHeaders = useCallback(async (): Promise<Record<string, string>> => {
    const token =
      shared.enabled && accountId
        ? await shared.getGameToken().catch(() => null)
        : accessToken;
    return token ? { Authorization: `Bearer ${token}` } : {};
  }, [accessToken, shared.enabled, accountId]);

  useEffect(() => {
    let canceled = false;

    async function fetchGame() {
      setLoading(true);
      setError(null);
      setReplay(null);

      try {
        const res = await fetch(`${API}/games/${gameId}`, {
          headers: await authHeaders(),
        });
        if (!res.ok) {
          const body = await res.json().catch(() => ({}));
          throw new Error(body?.error?.message ?? `Failed to load game (${res.status})`);
        }

        const data = await res.json();
        const parsed = GameDetailSchema.parse(data);
        if (!canceled) {
          setGame(parsed);
        }
      } catch (err) {
        if (!canceled) {
          if (err instanceof ZodError) {
            setError('Failed to load game: unexpected data format from server');
          } else {
            setError(err instanceof Error ? err.message : 'Failed to load game');
          }
        }
      } finally {
        if (!canceled) {
          setLoading(false);
        }
      }
    }

    fetchGame();
    return () => {
      canceled = true;
    };
  }, [gameId, authHeaders]);

  const loadReplay = useCallback(async () => {
    if (replay || replayLoading) return;

    setReplayLoading(true);
    try {
      const res = await fetchAsPlayer(`${API}/games/${gameId}/replay`, {
        headers: await authHeaders(),
      });
      if (!res.ok) {
        const body = await res.json().catch(() => ({}));
        throw new Error(body?.error?.message ?? `Failed to load replay (${res.status})`);
      }

      const data = await res.json();
      const parsed = GameHistorySchema.parse(data);
      setReplay(parsed);
    } catch (err) {
      if (err instanceof ZodError) {
        setError('Failed to load replay: unexpected data format from server');
      } else {
        setError(err instanceof Error ? err.message : 'Failed to load replay');
      }
    } finally {
      setReplayLoading(false);
    }
  }, [gameId, replay, replayLoading, authHeaders]);

  return {
    game,
    replay,
    loadReplay,
    loading,
    replayLoading,
    error,
  };
}
