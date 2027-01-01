import { useState, useRef, useCallback } from 'react';
import type { ProgressStats, SimConfig, WorkerResponse } from '../types';

type SimStatus = 'idle' | 'running' | 'complete';

export function useSimulation() {
  const [status, setStatus] = useState<SimStatus>('idle');
  const [stats, setStats] = useState<ProgressStats | null>(null);
  const [gamesCompleted, setGamesCompleted] = useState(0);
  const [totalGames, setTotalGames] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [config, setConfig] = useState<SimConfig | null>(null);

  const workerRef = useRef<Worker | null>(null);

  const cleanup = useCallback(() => {
    workerRef.current?.terminate();
    workerRef.current = null;
  }, []);

  const start = useCallback((cfg: SimConfig) => {
    cleanup();
    setError(null);
    setStats(null);
    setGamesCompleted(0);
    setTotalGames(cfg.num_games);
    setConfig(cfg);
    setStatus('running');

    const worker = new Worker(new URL('../worker.ts', import.meta.url), { type: 'module' });
    workerRef.current = worker;

    worker.onmessage = ({ data: msg }: MessageEvent<WorkerResponse>) => {
      switch (msg.type) {
        case 'ready':
          worker.postMessage({ type: 'start', config: cfg });
          break;
        case 'progress':
        case 'complete':
          setStats(msg.stats);
          setGamesCompleted(msg.gamesCompleted);
          setTotalGames(msg.totalGames);
          if (msg.type === 'complete') {
            setStatus('complete');
            cleanup();
          }
          break;
        case 'error':
          setError(msg.message);
          setStatus('idle');
          cleanup();
          break;
      }
    };

    worker.onerror = (e) => {
      setError(`Worker error: ${e.message}`);
      setStatus('idle');
      cleanup();
    };
  }, [cleanup]);

  const stop = useCallback(() => {
    workerRef.current?.postMessage({ type: 'stop' });
  }, []);

  return { status, stats, gamesCompleted, totalGames, error, config, start, stop };
}
