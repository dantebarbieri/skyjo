import { useCallback } from 'react';
import { useAuth } from '@/contexts/auth-context';
import { useSharedAccount } from '@/lib/shared-accounts';

/** How requests say who is asking: with the shared account, or else a legacy login. */
export function useAuthHeaders() {
  const { accessToken } = useAuth();
  const shared = useSharedAccount();
  const accountId = shared.enabled ? (shared.account?.id ?? null) : null;

  const authHeaders = useCallback(async (): Promise<Record<string, string>> => {
    const token = accountId
      ? await shared.getGameToken().catch(() => null)
      : accessToken;
    return token ? { Authorization: `Bearer ${token}` } : {};
  }, [accessToken, accountId]);

  return { authHeaders, signedIn: accountId !== null || accessToken !== null };
}
