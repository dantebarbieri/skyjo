import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from 'react';
import { API } from '@/lib/paths';

export type ConnectivityStatus =
  | 'online'
  | 'client-offline'
  | 'server-unreachable'
  | 'database-degraded';

interface ConnectionState {
  connectivityStatus: ConnectivityStatus;
  /** Immediately re-check server connectivity. */
  retryConnection: () => void;
}

const ConnectionContext = createContext<ConnectionState | null>(null);

const HEALTH_POLL_INTERVAL_MS = 20_000;

/** Whether the server and its database can be reached. */
export function ConnectionProvider({ children }: { children: ReactNode }) {
  const [connectivityStatus, setConnectivityStatus] = useState<ConnectivityStatus>('online');

  const checkConnectivity = useCallback(async () => {
    // If the browser reports offline, short-circuit
    if (!navigator.onLine) {
      setConnectivityStatus('client-offline');
      return;
    }
    try {
      const response = await fetch(`${API}/health`);
      if (!response.ok) {
        setConnectivityStatus('server-unreachable');
        return;
      }
      const health = await response.json();
      setConnectivityStatus(health.database === 'ok' ? 'online' : 'database-degraded');
    } catch (err) {
      // Network error — server unreachable or client offline
      if (err instanceof TypeError) {
        setConnectivityStatus(navigator.onLine ? 'server-unreachable' : 'client-offline');
      }
    }
  }, []);

  useEffect(() => {
    void checkConnectivity();
    const handleOffline = () => setConnectivityStatus('client-offline');
    window.addEventListener('online', checkConnectivity);
    window.addEventListener('offline', handleOffline);
    return () => {
      window.removeEventListener('online', checkConnectivity);
      window.removeEventListener('offline', handleOffline);
    };
  }, [checkConnectivity]);

  // Poll while not fully online
  useEffect(() => {
    if (connectivityStatus === 'online') return;
    const poll = setInterval(checkConnectivity, HEALTH_POLL_INTERVAL_MS);
    return () => clearInterval(poll);
  }, [connectivityStatus, checkConnectivity]);

  return (
    <ConnectionContext.Provider value={{ connectivityStatus, retryConnection: checkConnectivity }}>
      {children}
    </ConnectionContext.Provider>
  );
}

export function useConnection(): ConnectionState {
  const ctx = useContext(ConnectionContext);
  if (!ctx) throw new Error('useConnection must be used within ConnectionProvider');
  return ctx;
}
