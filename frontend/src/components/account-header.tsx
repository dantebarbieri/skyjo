import { useEffect, useRef } from 'react';
import { registerAccountHeader, type AccountHeaderElement } from '@danteb/accounts-client/header';
import { accountsClient } from '@/lib/shared-accounts';

if (accountsClient) registerAccountHeader();

/**
 * The shared `<accounts-header>` widget (identity, Save account / Sign in,
 * Sign out, Account settings), bound to the app's shared AccountsClient.
 * Renders nothing unless shared accounts are enabled.
 */
export default function AccountHeader() {
  const host = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const container = host.current;
    if (!accountsClient || !container) return;
    const el = document.createElement('accounts-header') as AccountHeaderElement;
    el.client = accountsClient;
    container.append(el);
    return () => {
      el.client = null;
      el.remove();
    };
  }, []);

  if (!accountsClient) return null;
  return (
    <div className="border-b">
      <div ref={host} className="mx-auto max-w-7xl min-w-0 px-3 py-2 sm:px-4" data-testid="account-header" />
    </div>
  );
}
