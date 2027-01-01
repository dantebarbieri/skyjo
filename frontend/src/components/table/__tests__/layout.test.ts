import { describe, expect, it } from 'vitest';
import { layoutTable, miniGap, miniHeight } from '../layout';

// What a table gets in a window under its 45 px bar.
const SCREENS = { small: [320, 523], phone: [390, 799], 'with browser bars': [390, 619], sideways: [844, 345], tablet: [820, 1135], desktop: [1280, 755] } as const;

describe('layoutTable', () => {
  for (const [name, [width, height]] of Object.entries(SCREENS)) {
    it.each([2, 3, 4, 5, 6, 7, 8])(`gives %i players on a ${name} screen cards that fit and can be tapped`, (players) => {
      const layout = layoutTable({ width, height, players, rem: 16 });
      expect(layout.own).toBeGreaterThanOrEqual(44);
      const own = 3 * layout.own * 1.4;
      const lines = Math.ceil((players - 1) / layout.seats);
      const others = lines * (3 * miniHeight(layout.mini) + 2 * miniGap(layout.mini));
      expect(layout.side ? Math.max(own, others) : own + others).toBeLessThan(height);
      expect(layout.seats * layout.seat).toBeLessThanOrEqual(width);
    });
  }

  it('puts the others beside the cards only on a phone on its side', () => {
    const side = (name: keyof typeof SCREENS) => layoutTable({ width: SCREENS[name][0], height: SCREENS[name][1], players: 4, rem: 16 }).side;
    expect(side('sideways')).toBe(true);
    expect(side('phone')).toBe(false);
    expect(side('desktop')).toBe(false);
  });

  it('keeps cards large enough to tap when nothing fits', () => {
    expect(layoutTable({ width: 320, height: 200, players: 8, rem: 32 }).own).toBe(44);
  });
});
