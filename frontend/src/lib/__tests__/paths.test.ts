import { describe, expect, it } from 'vitest';
import { ALL_GAMES_URL, API, BASE } from '@/lib/paths';

const files = import.meta.glob<string>(
  ['/src/**/*.{ts,tsx,css}', '!**/__tests__/**', '!**/__fixtures__/**'],
  { query: '?raw', import: 'default', eager: true },
);
const sources = Object.keys(files);

const withoutComments = (text: string) => text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|\s)\/\/.*$/gm, '$1');
const read = (file: string) => withoutComments(files[file]);

/**
 * Paths that ignore the base path: a quoted `/…`, an origin or host followed by
 * `/…`, or a CSS `url(/…)`. The router adds the base to its own, and the
 * accounts client its own prefix.
 */
function rootAbsolute(source: string): string[] {
  const text = withoutComments(source);
  const found: string[] = [];
  for (const match of text.matchAll(/(["'`])\/(?![/*>])[^"'`\n]*|\b(?:origin|host)\}\/[^"'`\s]*|url\(["']?\/(?!\/)[^)]*\)/g)) {
    if (/(?:\bto(?:=\{?|: )|\bnavigate\(\s*|(?<!window\.)\blocation\.pathname [!=]== |\bclient\.api\(\s*)$/.test(text.slice(0, match.index))) continue;
    found.push(match[0].replace(/^["'`]/, ''));
  }
  return found;
}

describe('base path', () => {
  it('is where the shared host serves this game', () => {
    expect(BASE).toBe('/skyjo');
    expect(API).toBe('/skyjo/api');
    expect(ALL_GAMES_URL).toBe('/');
  });

  it('finds root-absolute paths however they are written', () => {
    for (const bad of [
      '<a href="/play">',
      "fetch('/api/health')",
      'fetch(`/api/rooms/${code}`)',
      "const API_BASE = '/api';",
      '`${window.location.origin}/play/online/${code}`',
      '`${protocol}//${window.location.host}/api/rooms`',
      "window.location.pathname === '/play'",
      "window.location.assign('/')",
      'background: url(/favicon.svg);',
      'background: url("/favicon.svg");',
    ]) {
      expect(rootAbsolute(bad), bad).toHaveLength(1);
    }
    for (const good of ['<Link to="/play">', '<Link to={`/play/${id}`}>', "navigate('/play')", '// see `/play`', '`${API}/health`']) {
      expect(rootAbsolute(good), good).toEqual([]);
    }
  });

  it('is in every request and address the app builds', () => {
    expect(sources.length).toBeGreaterThan(50);
    expect(sources.flatMap(file => rootAbsolute(read(file)).map(path => `${file}: ${path}`)).sort()).toEqual([
      // The links that leave the game.
      '/src/lib/paths.ts: /',
      '/src/lib/paths.ts: /accounts/history?game=skyjo',
      // Base64, not a path.
      '/src/contexts/auth-context.tsx: /',
      // The rest go to the router.
      '/src/lib/paths.ts: /rooms/${roomCode}',
      '/src/lib/paths.ts: /scorecard/shared',
      '/src/lib/paths.ts: /shared/',
      '/src/routes/genetic-manage.tsx: /rules/strategies/Genetic/manage',
      '/src/routes/login.tsx: /',
    ].sort());
  });
});

describe('browser storage', () => {
  it('uses only names that start with the game, because every game on the host shares it', () => {
    const names = sources.flatMap(file => [
      ...read(file).matchAll(/\b(?:[A-Z_]*KEY|[A-Z]+_PREFIX|CURRENT_ROOM) = ["'`]([^"'`]*)/g),
      ...read(file).matchAll(/\b(?:getItem|setItem|removeItem|caches\.open|BroadcastChannel|locks\.request|indexedDB\.open)\(\s*(?:sessionStorage, |localStorage, )?["'`]([^"'`]*)/g),
      ...read(file).matchAll(/trySetItem\(\w+, ["'`]([^"'`]*)/g),
      ...read(file).matchAll(/Key = \(\w+: string\) => `([^`$]*)/g),
    ].map(match => match[1]));
    expect(names.length).toBeGreaterThan(8);
    for (const name of names) expect(name).toMatch(/^skyjo[-_]/);
  });

  it('never clears what the other games keep', () => {
    for (const file of sources) expect(read(file), file).not.toMatch(/(?:local|session)Storage\.clear\(/);
  });
});
