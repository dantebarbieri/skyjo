import { describe, it, expect } from 'vitest';
import { BOT_DESCRIPTIONS, assignNames, botDescription, botTypeLabel, typedNames } from '../bot-names';
import type { PlayerType } from '@/types';

const types: PlayerType[] = ['Human', 'Bot:Greedy', 'Bot:Greedy'];

describe('assignNames', () => {
  it('gives bots with the same strategy different names', () => {
    expect(assignNames(['', '', ''], types)).toEqual(['Player 1', 'Mia', 'Leo']);
  });

  it('skips names people use, in any case', () => {
    expect(assignNames([' mia ', '', ''], types)).toEqual(['mia', 'Leo', 'Zoe']);
  });

  it('keeps typed bot names and avoids them elsewhere', () => {
    expect(assignNames(['Ada', '', 'Mia'], types)).toEqual(['Ada', 'Leo', 'Mia']);
  });
});

describe('typedNames', () => {
  it.each([
    [['Player 1', 'Mia', 'Leo'], ['', '', '']],
    [['Ada', 'Leo', 'Mia'], ['Ada', 'Leo', '']],
    [['Ada', 'Kai', 'Mia'], ['Ada', 'Kai', '']],
    [['Ada', 'Mia', 'Rex'], ['Ada', '', 'Rex']],
  ])('restores a rematch from %j', (names, typed) => {
    expect(typedNames(names, types)).toEqual(typed);
    expect(assignNames(typed, types)).toEqual(names);
  });

  it('reads names from older games', () => {
    expect(typedNames(['Player 1', 'Bot (Greedy)', 'Rex (Greedy)'], types)).toEqual(['', '', 'Rex']);
  });
});

it('labels bot types', () => {
  expect(botTypeLabel('Greedy', 5)).toBe('Greedy');
  expect(botTypeLabel('Genetic')).toBe('Genetic');
  expect(botTypeLabel('Genetic', 5)).toBe('Genetic (Gen 5)');
  expect(botTypeLabel('Genetic:gen-42')).toBe('Genetic (gen-42)');
});

it('describes every bot with the text in bots.json', () => {
  // The Docker build type-checks without the repository root, so no plain import.
  const files = import.meta.glob<{ bots: { strategy: string; description: string }[] }>(
    '../../../../bots.json',
    { eager: true, import: 'default' },
  );
  const [manifest] = Object.values(files);
  const fromManifest = manifest.bots.map((b) => [b.strategy, b.description]);
  expect(BOT_DESCRIPTIONS).toEqual(Object.fromEntries(fromManifest));
  expect(botDescription('Genetic:gen-42')).toBe(BOT_DESCRIPTIONS.Genetic);
  expect(botDescription('Unknown')).toBeNull();
});
