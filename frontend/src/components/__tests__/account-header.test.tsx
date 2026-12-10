import { describe, expect, it, vi } from 'vitest';
import { render } from '@testing-library/react';

const fakeClient = vi.hoisted(() => ({
  getState: () => ({ status: 'ready', account: { id: 'a', name: 'Ada', kind: 'guest' } }),
  subscribe: () => () => {},
  loginUrl: (mode: string) => `https://accounts.test/login?mode=${mode}`,
  settingsUrl: () => 'https://accounts.test/settings',
  logout: () => Promise.resolve(),
  openPopup: () => null,
}));

vi.mock('@/lib/shared-accounts', () => ({ accountsClient: fakeClient }));

import AccountHeader from '@/components/account-header';

describe('AccountHeader', () => {
  it('binds the shared client to <accounts-header> and detaches on unmount', () => {
    const { container, unmount } = render(<AccountHeader />);
    const el = container.querySelector('accounts-header') as (HTMLElement & { client: unknown }) | null;
    expect(el).not.toBeNull();
    expect(el!.client).toBe(fakeClient);
    expect(el!.shadowRoot?.textContent).toContain('Save account');
    unmount();
    expect(el!.client).toBeNull();
    expect(el!.isConnected).toBe(false);
  });
});
