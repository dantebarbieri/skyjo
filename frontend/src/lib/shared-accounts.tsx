import type { ReactNode } from 'react';
import { useLocation } from 'react-router-dom';
import { AccountsClient, type Account } from '@danteb/accounts-client';
import { AccountsProvider, useAccount } from '@danteb/accounts-react';
import { isSharedReplay } from '@/lib/paths';

/**
 * Shared accounts, which the shared host serves beside this game. Entirely
 * inert unless the build sets `VITE_ACCOUNTS=1`.
 */
export const accountsClient: AccountsClient | null = import.meta.env.VITE_ACCOUNTS === '1'
  ? new AccountsClient({ game: 'skyjo' })
  : null;

/**
 * Stored in place of a room session token for seats bound to a shared account:
 * the server mints no session token for them and they authenticate the
 * WebSocket with a first-frame `Hello` instead.
 */
export const ACCOUNT_SESSION = 'account';

/** Close code the server uses when an account session is revoked. */
export const WS_CLOSE_ACCOUNT_REVOKED = 4401;

export interface SharedAccount {
  enabled: boolean;
  /** Whether the accounts service has answered, or is known to be unavailable. */
  settled: boolean;
  /** Known to have no account, which is not an outage: people play by name. */
  signedOut: boolean;
  account: Account | null;
  /** Short-lived game-scoped bearer token for the signed-in account. */
  getGameToken: (force?: boolean) => Promise<string>;
  /** The sign-in page, which comes back to the current one. */
  loginUrl: (mode?: 'login' | 'signup' | 'upgrade') => string;
  /** The client itself, for account API calls; null when accounts are disabled. */
  client: AccountsClient | null;
}

const disabled: SharedAccount = {
  enabled: false,
  settled: true,
  signedOut: false,
  account: null,
  getGameToken: () => Promise.reject(new Error('Shared accounts are not enabled')),
  loginUrl: () => '',
  client: null,
};

export function SharedAccountsProvider({ children }: { children: ReactNode }) {
  if (!accountsClient) return children;
  return <StartedAccounts client={accountsClient}>{children}</StartedAccounts>;
}

/** Someone who follows a link to a replay is not looked up until they go on to the game. */
function StartedAccounts({ client, children }: { client: AccountsClient; children: ReactNode }) {
  const watching = isSharedReplay(useLocation().pathname);
  return <AccountsProvider client={client} autoStart={!watching}>{children}</AccountsProvider>;
}

// Chosen once at module load, so hook order is stable across renders.
export const useSharedAccount: () => SharedAccount = accountsClient
  ? function useEnabledSharedAccount() {
      const { account, client, status } = useAccount();
      return {
        enabled: true,
        settled: status === 'ready' || status === 'unavailable',
        signedOut: status === 'ready' && !account,
        account,
        getGameToken: (force?: boolean) => client.getToken('game', force),
        loginUrl: (mode?: 'login' | 'signup' | 'upgrade') => client.loginUrl(mode),
        client,
      };
    }
  : () => disabled;
