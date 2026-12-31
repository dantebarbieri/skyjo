import { describe, it, expect } from 'vitest';
import { assignNames, botNote, typedNames } from '../bot-names';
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

it('notes the strategy in history once', () => {
  expect(botNote('Mia', 'Greedy')).toBe('Greedy bot');
  expect(botNote('Bot (Greedy)', 'Greedy')).toBe('bot');
  expect(botNote('Mia')).toBe('bot');
});
