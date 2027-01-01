import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import { ROOT } from '../scripts/host.mjs';
import { audit, type Problem } from './audit';

const AXE = readFileSync(createRequire(import.meta.url).resolve('axe-core/axe.min.js'), 'utf8');
/** Page, then problem, then where it is allowed: "chromium 320 390; webkit 320". */
const KNOWN: Record<string, Record<string, string>> = JSON.parse(readFileSync(join(ROOT, 'frontend/e2e/known-problems.json'), 'utf8'));
const FOUND = join(ROOT, 'frontend/test-found');

/** Scores, dates and room codes differ between runs, and a card's number is not what is wrong with it. */
export const normal = (text: string) =>
  text.replace(/\b(?=[A-Z0-9]*\d)[A-Z0-9]{6}\b|(Room:? )[A-Z0-9]{6}\b/g, '$1#').replace(/-?\d+([\s.,:/→-]*-?\d+)*/g, '#').replace(/\s+/g, ' ');
/** A card is a card, open or not. */
const short = ({ kind, what }: Problem) => {
  const text = normal(what).replace(/"(SKYJO|#)"/, '"(a card)"');
  return `${kind}: ${text.length > 70 ? `${text.slice(0, 67)}..."` : text}`;
};

/** The header is the same on every page, so its problems are listed where it is looked at on purpose. */
const WITH_HEADER = ['rules', 'online-signed-in'];

/** Waits until everything that moves has come to rest. */
async function settled(page: Page) {
  // Counted anew each time, or a page that is about to change its theme passes as settled.
  await page.evaluate(() => { (window as unknown as { still?: number }).still = 0; });
  await page.waitForFunction(() => {
    const still = document.getAnimations().every((a) => a.playState !== 'running' || a.effect?.getComputedTiming().iterations === Infinity);
    const w = window as unknown as { still?: number };
    w.still = still ? (w.still ?? 0) + 1 : 0;
    return w.still > 2;
  });
}

async function measure(page: Page, header: boolean): Promise<string[]> {
  let last = '';
  for (let i = 0; ; i++) {
    await settled(page);
    const found = [...new Set((await page.evaluate(audit, header)).map(short))].sort();
    // The same twice, since a page may still be loading something.
    if (last === found.join() || i === 8) return found;
    last = found.join();
    await page.waitForTimeout(150);
  }
}

async function axe(page: Page, header: boolean): Promise<string[]> {
  await settled(page);
  await page.evaluate(AXE);
  const found = await page.evaluate(async (header) => {
    const { violations } = await (window as unknown as { axe: typeof import('axe-core') }).axe.run(document, {
      runOnly: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa', 'best-practice'],
    });
    const find = (target: unknown[]) =>
      target.flat().reduce<Element | null>((at, part) => (at?.shadowRoot ?? at ?? document).querySelector(String(part)), null);
    return violations.flatMap(({ id, nodes }) =>
      nodes.flatMap(({ target }) => {
        const el = find(target);
        if (!header && (el?.closest('header') || target.length > 1)) return [];
        // One cause, however much text there is: the page has no landmark around its content.
        if (id === 'region' || !el || el === document.documentElement) return [{ kind: id, what: 'the page' }];
        const name = el.getAttribute('aria-label') ?? (el.textContent?.trim() || el.getAttribute('placeholder')) ?? '';
        return [{ kind: id, what: `${el.getAttribute('role') ?? el.tagName.toLowerCase()} "${name}"` }];
      }),
    );
  }, header);
  return [...new Set(found.map(short))].sort();
}

/** Checks a page at every size of this device, and that only known problems are left. */
export async function inspect(page: Page, state: string, sizes: { width: number; height: number }[]) {
  const engine = test.info().project.name;
  const header = WITH_HEADER.includes(state);
  const found: Record<string, string[]> = {};
  const measured: string[] = [];
  const note = (where: string, problems: string[]) => {
    measured.push(where);
    for (const problem of problems) (found[problem] ??= []).push(where);
  };
  for (const size of sizes) {
    await page.setViewportSize(size);
    note(String(size.width), await measure(page, header));
    if (size.width !== 390 && size.width !== 1440) continue;
    note(`${size.width}-axe`, await axe(page, header));
    if (size.width === 390) {
      await page.emulateMedia({ colorScheme: 'dark' });
      note('390-dark', await axe(page, header));
      await page.emulateMedia({ colorScheme: 'light' });
    }
  }
  mkdirSync(FOUND, { recursive: true });
  writeFileSync(join(FOUND, `${state}-${engine}-${measured[0]}.json`), JSON.stringify({ state, engine, measured, found }));

  const allowed = (problem: string) =>
    KNOWN[state]?.[problem]?.split('; ').map((part) => part.split(' ')).find(([name]) => name === engine)?.slice(1) ?? [];
  const fresh = Object.entries(found).flatMap(([problem, places]) => places.filter((p) => !allowed(problem).includes(p)).map((p) => `${p}: ${problem}`));
  expect.soft(fresh, `${state}: new problems. Fix them, or see e2e/README.md`).toEqual([]);
  // Fonts differ between systems, and the list is for the one that CI runs on.
  if (!process.env.CI) return;
  const gone = Object.keys(KNOWN[state] ?? {}).flatMap((problem) => allowed(problem).filter((p) => measured.includes(p) && !found[problem]?.includes(p)).map((p) => `${p}: ${problem}`));
  expect.soft(gone, `${state}: fixed. Take them off the list, see e2e/README.md`).toEqual([]);
}
