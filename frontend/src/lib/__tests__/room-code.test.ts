import { describe, expect, it } from 'vitest';
import { roomCodeIn } from '@/lib/online-session';

describe('room code field', () => {
  it('reads a code however it is typed or pasted', () => {
    for (const text of ['ABC234', 'abc234', ' abc 234 ', 'ABC-234', 'https://games.danteb.com/skyjo/rooms/ABC234', 'Join me: https://games.danteb.com/skyjo/rooms/abc234?x=1']) {
      expect(roomCodeIn(text), text).toBe('ABC234');
    }
  });

  it('keeps an unfinished code and drops what is too much', () => {
    expect(roomCodeIn('ab')).toBe('AB');
    expect(roomCodeIn('ABC2345')).toBe('ABC234');
    expect(roomCodeIn('')).toBe('');
  });
});
