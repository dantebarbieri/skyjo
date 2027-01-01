import { useState, useEffect } from 'react';
import { z } from 'zod';
import { StrategyDescriptionsDataSchema } from '@/schemas';

// Module-level cache so WASM functions are accessible after init
let wasmModule: typeof import('../../pkg/skyjo_wasm.js') | null = null;

/** The engine, once `useWasm` has loaded it. */
export const loadedWasm = () => wasmModule;

export interface WasmState {
  ready: boolean;
  strategies: string[];
  rules: string[];
  error: string | null;
}

export function useWasm(): WasmState {
  const [state, setState] = useState<WasmState>({
    ready: false,
    strategies: [],
    rules: [],
    error: null,
  });

  useEffect(() => {
    let canceled = false;

    async function load() {
      try {
        const mod = await import('../../pkg/skyjo_wasm.js');
        await mod.default();
        wasmModule = mod;
        if (canceled) return;

        const strategies: string[] = z.array(z.string()).parse(JSON.parse(mod.get_available_strategies()));
        const rules: string[] = z.array(z.string()).parse(JSON.parse(mod.get_available_rules()));

        setState({ ready: true, strategies, rules, error: null });
      } catch (err) {
        if (!canceled) {
          setState((s) => ({ ...s, error: String(err) }));
        }
      }
    }

    load();
    return () => { canceled = true; };
  }, []);

  return state;
}

export function getRulesInfo(rulesName: string): Record<string, string> | null {
  if (!wasmModule) return null;
  try {
    return JSON.parse(wasmModule.get_rules_info(rulesName));
  } catch {
    return null;
  }
}

export function getStrategyDescriptions(): import('@/types').StrategyDescriptionsData | null {
  if (!wasmModule) return null;
  try {
    return StrategyDescriptionsDataSchema.parse(JSON.parse(wasmModule.get_strategy_descriptions()));
  } catch {
    return null;
  }
}

export function setGeneticGenome(genome: number[], gamesTrained: number): boolean {
  if (!wasmModule) return false;
  try {
    const result = JSON.parse(
      wasmModule.set_genetic_genome(JSON.stringify({ genome, games_trained: gamesTrained }))
    );
    return !!result.ok;
  } catch {
    return false;
  }
}

export function isGeneticLoaded(): boolean {
  if (!wasmModule) return false;
  try {
    return wasmModule.is_genetic_loaded();
  } catch {
    return false;
  }
}
