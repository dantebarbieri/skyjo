import { useSyncExternalStore } from 'react';

/** `null` follows the device. */
export type ThemeChoice = 'light' | 'dark' | null;

// index.html reads this too, before the first paint.
const THEME_KEY = 'skyjo-theme';
/** What browsers paint around the page: the header's color. */
const BAR = { light: '#fbfdfc', dark: '#14252a' };

const device = () => window.matchMedia('(prefers-color-scheme: dark)');
const listeners = new Set<() => void>();

function load(): ThemeChoice {
  try {
    const saved = localStorage.getItem(THEME_KEY);
    return saved === 'light' || saved === 'dark' ? saved : null;
  } catch {
    return null;
  }
}

let choice = load();

function apply() {
  const dark = choice ? choice === 'dark' : device().matches;
  document.documentElement.classList.toggle('dark', dark);
  document.querySelector('meta[name=theme-color]')?.setAttribute('content', dark ? BAR.dark : BAR.light);
  listeners.forEach((listener) => listener());
}

export function chooseTheme(next: ThemeChoice) {
  choice = next;
  try {
    if (next) localStorage.setItem(THEME_KEY, next);
    else localStorage.removeItem(THEME_KEY);
  } catch { /* A full storage only forgets this after a reload. */ }
  apply();
}

/** Keeps the page in step with the device and with other open tabs. */
export function startTheme() {
  device().addEventListener('change', apply);
  window.addEventListener('storage', (event) => {
    if (event.key !== THEME_KEY) return;
    choice = load();
    apply();
  });
  apply();
}

export function useThemeChoice(): ThemeChoice {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => choice,
  );
}
