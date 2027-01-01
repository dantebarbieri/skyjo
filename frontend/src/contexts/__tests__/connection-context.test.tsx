import { describe, it, expect, vi, afterEach } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import { ConnectionProvider, useConnection } from '@/contexts/connection-context';

function Status() {
  const { connectivityStatus, retryConnection } = useConnection();
  return <button onClick={retryConnection}>{connectivityStatus}</button>;
}

const show = () => render(<ConnectionProvider><Status /></ConnectionProvider>);
const health = (database: string) => () =>
  Promise.resolve({ ok: true, json: () => Promise.resolve({ status: 'ok', database }) });

describe('ConnectionProvider', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('asks only whether the server is well', async () => {
    const asked = vi.fn(health('ok'));
    vi.stubGlobal('fetch', asked);
    await act(async () => show());
    expect(screen.getByRole('button')).toHaveTextContent('online');
    expect(asked.mock.calls).toEqual([['/skyjo/api/health']]);
  });

  it.each([
    ['server-unreachable', () => Promise.reject(new TypeError('Failed to fetch'))],
    ['server-unreachable', () => Promise.resolve({ ok: false })],
    ['database-degraded', health('error')],
  ])('notices %s, and that it is over', async (status, answer) => {
    vi.stubGlobal('fetch', vi.fn(answer));
    show();
    await waitFor(() => expect(screen.getByRole('button')).toHaveTextContent(status));
    vi.stubGlobal('fetch', vi.fn(health('ok')));
    act(() => screen.getByRole('button').click());
    await waitFor(() => expect(screen.getByRole('button')).toHaveTextContent('online'));
  });

  it('notices that the device is offline', async () => {
    vi.stubGlobal('fetch', vi.fn(health('ok')));
    await act(async () => show());
    act(() => void window.dispatchEvent(new Event('offline')));
    expect(screen.getByRole('button')).toHaveTextContent('client-offline');
  });
});
