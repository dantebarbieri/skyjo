import { useEffect, useRef } from 'react';
import { Link } from 'react-router-dom';
import { Notice } from '@/components/ui/notice';
import { useWasmContext } from '@/contexts/wasm-context';
import { useSimulation } from '@/hooks/use-simulation';
import { useDocumentTitle } from '@/hooks/use-document-title';
import ConfigPanel from '@/components/config-panel';
import ProgressSection from '@/components/progress-section';
import StatsTable from '@/components/stats-table';

export default function SimulatorRoute() {
  useDocumentTitle('Simulator');
  const wasm = useWasmContext();
  const sim = useSimulation();
  const results = useRef<HTMLElement>(null);
  const running = sim.status === 'running';

  useEffect(() => {
    if (running) results.current?.scrollIntoView({ block: 'nearest' });
  }, [running]);

  return (
    <div className="mx-auto max-w-xl space-y-5">
      <h1 className="text-4xl sm:text-5xl">Bots against bots</h1>
      <p className="text-lg">
        Let the computer play many games against itself and see who wins.{' '}
        <Link to="/rules/strategies" className="link">Meet the bots</Link>
      </p>
      <ConfigPanel strategies={wasm.strategies} rules={wasm.rules} onStart={sim.start} running={running} />
      {sim.error && <Notice kind="problem">{sim.error}</Notice>}
      {sim.status !== 'idle' && (
        <section ref={results} aria-label="Results" className="min-h-72 scroll-mb-4 space-y-3">
          <h2 className="text-3xl">Results</h2>
          <ProgressSection running={running} gamesCompleted={sim.gamesCompleted} totalGames={sim.totalGames} onStop={sim.stop} />
          {sim.stats && <StatsTable stats={sim.stats} strategyNames={sim.config?.strategies ?? []} />}
        </section>
      )}
    </div>
  );
}
