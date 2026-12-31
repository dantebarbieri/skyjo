import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import { MemoryRouter, Routes, Route } from 'react-router-dom';
import { AccountsClient } from '@danteb/accounts-client';
import { AccountsProvider } from '@danteb/accounts-react';
import ScorecardRoute from '@/routes/scorecard';
import { STORAGE_KEY } from '@/lib/manual-scorecard';

describe('ScorecardRoute while signed out', () => {
  const requests: string[] = [];

  beforeEach(() => {
    localStorage.removeItem(STORAGE_KEY);
    requests.length = 0;
    vi.stubGlobal('navigator', Object.assign(Object.create(navigator), {
      locks: { request: (_name: string, ...args: unknown[]) => (args[args.length - 1] as () => unknown)() },
    }));
    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      requests.push(`${init?.method ?? 'GET'} ${new URL(url, window.location.href).pathname}`);
      const body = url.includes('/session/ensure') ? { account: null } : {};
      return new Response(JSON.stringify(body), { status: url.includes('/session/') ? 200 : 404, headers: { 'Content-Type': 'application/json' } });
    }));
  });

  afterEach(() => vi.unstubAllGlobals());

  it('opens without creating a guest or asking to sign in', async () => {
    const client = new AccountsClient({ game: 'skyjo', events: false });
    render(
      <AccountsProvider client={client}>
        <MemoryRouter initialEntries={['/scorecard']}>
          <Routes><Route path="/scorecard" element={<ScorecardRoute />} /></Routes>
        </MemoryRouter>
      </AccountsProvider>,
    );
    expect(await screen.findByRole('button', { name: /New game/ })).toBeTruthy();
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(requests).toContain('POST /accounts/v1/session/ensure');
    expect(requests.some((r) => r.includes('/session/guest'))).toBe(false);
    expect(screen.queryByText(/sign in/i)).toBeNull();
    client.destroy();
  });
});
