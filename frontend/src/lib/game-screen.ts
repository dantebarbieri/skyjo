import { useLayoutEffect, useSyncExternalStore } from 'react';

let open = 0;
const listeners = new Set<() => void>();

function change(by: number) {
  open += by;
  listeners.forEach((listener) => listener());
}

/** While a game is on screen it has the whole window: the site's header and footer make room. */
export function useGameScreen(on: boolean) {
  useLayoutEffect(() => {
    if (!on) return;
    change(1);
    return () => change(-1);
  }, [on]);
}

export const useGameOnScreen = () =>
  useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => open > 0,
  );
