import { useCallback, useEffect, useRef, useState } from 'react';
import { useSharedAccount } from '@/lib/shared-accounts';
import { enqueue, flushQueue, type LocalSubmission, type SavedResult } from '@/lib/local-history';

/**
 * Background history submission for finished local games. Returns the replay
 * URLs of saved games by `client_game_id`.
 */
export function useLocalHistory() {
  const shared = useSharedAccount();
  const [saved, setSaved] = useState<Record<string, string>>({});
  const getTokenRef = useRef(shared.getGameToken);
  getTokenRef.current = shared.getGameToken;
  const full = shared.enabled && shared.account?.kind === 'full';
  const accountId = shared.account?.id ?? null;

  const flush = useCallback(() => {
    if (!shared.enabled) return;
    void flushQueue({
      storage: localStorage,
      fetch: (...args) => fetch(...args),
      getToken: force => getTokenRef.current(force),
      now: () => Date.now(),
      onSaved: (id: string, result: SavedResult) =>
        setSaved(prev => ({ ...prev, [id]: result.replay_url })),
    });
  }, [shared.enabled]);

  // Retry on load (and sign-in), when back online, and when the tab is shown.
  useEffect(() => {
    if (!accountId) return;
    flush();
    const onVisible = () => {
      if (document.visibilityState === 'visible') flush();
    };
    window.addEventListener('online', flush);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      window.removeEventListener('online', flush);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [accountId, flush]);

  const submit = useCallback(
    (submission: LocalSubmission | null) => {
      if (!full || !submission) return false;
      enqueue(localStorage, submission, Date.now());
      flush();
      return true;
    },
    [full, flush],
  );

  return { submit, saved };
}
