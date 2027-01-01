import { useCallback } from 'react';
import { useSharedAccount } from '@/lib/shared-accounts';

/** How requests say who is asking. */
export function useAuthHeaders() {
  const shared = useSharedAccount();
  const accountId = shared.account?.id ?? null;

  const authHeaders = useCallback(async (): Promise<Record<string, string>> => {
    const token = accountId && await shared.getGameToken().catch(() => null);
    return token ? { Authorization: `Bearer ${token}` } : {};
  }, [accountId]);

  return { authHeaders, signedIn: accountId !== null };
}
