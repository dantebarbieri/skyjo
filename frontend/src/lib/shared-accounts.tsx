import type { ReactNode } from 'react';
import { AccountsClient, type Account } from '@danteb/accounts-client';
import { AccountsProvider, useAccount } from '@danteb/accounts-react';

/**
 * Shared accounts (accounts.danteb.com). Entirely inert unless the build sets
 * `VITE_ACCOUNTS_URL`; without it the app behaves exactly as before.
 */
const ACCOUNTS_URL = import.meta.env.VITE_ACCOUNTS_URL as string | undefined;

export const accountsClient: AccountsClient | null = ACCOUNTS_URL
  ? new AccountsClient({ origin: ACCOUNTS_URL })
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
  account: Account | null;
  /** Short-lived game-scoped bearer token for the signed-in account. */
  getGameToken: () => Promise<string>;
  /** Opens the accounts sign-in popup; call directly from a click handler. */
  signIn: () => void;
  signOut: () => Promise<void>;
  settingsUrl: string | null;
}

const disabled: SharedAccount = {
  enabled: false,
  account: null,
  getGameToken: () => Promise.reject(new Error('Shared accounts are not enabled')),
  signIn: () => {},
  signOut: () => Promise.resolve(),
  settingsUrl: null,
};

export function SharedAccountsProvider({ children }: { children: ReactNode }) {
  if (!accountsClient) return children;
  return <AccountsProvider client={accountsClient}>{children}</AccountsProvider>;
}

// Chosen once at module load, so hook order is stable across renders.
export const useSharedAccount: () => SharedAccount = accountsClient
  ? function useEnabledSharedAccount() {
      const { account, client } = useAccount();
      return {
        enabled: true,
        account,
        getGameToken: () => client.getToken('game'),
        signIn: () => { client.openPopup(); },
        signOut: () => client.logout(),
        settingsUrl: client.settingsUrl(),
      };
    }
  : () => disabled;
