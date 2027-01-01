// The rule for a game on a phone: your cards, the piles, whose turn it is and what to do are on screen together.
import type { Page } from '@playwright/test';
import { expect, test } from './fixtures';
import { saves, type Save } from './samples';
import { button, createRoom, deck, discard, joinRoom, move, openSave, others, take } from './table';

const PHONES = [
  { width: 390, height: 844 },
  // The same with the bars of a browser, and turned on its side.
  { width: 390, height: 664 },
  { width: 844, height: 390 },
  { width: 667, height: 375 },
  { width: 320, height: 568 },
];
const NAMES = ['Ann', 'Bartholomew Longname', 'Cleo', 'Dan', 'Eve', 'Flo', 'Gus', 'Hal'];
const game = (players: number): Save => ({
  config: { num_players: players, player_names: NAMES.slice(0, players), player_types: Array(players).fill('Human'), rules: 'Standard', seed: 7 },
  actions: Array.from({ length: players }, () => [0, 1]).flat().map((position) => ({ type: 'InitialFlip', position })),
});

/** Nothing scrolls, and everything a turn needs is inside the window and not covered. */
async function fits(page: Page, where: string, players: number) {
  const look = () => page.evaluate(() => {
    const found: string[] = [];
    const down = document.documentElement.scrollHeight - window.innerHeight;
    if (down > 0) found.push(`the page scrolls ${down}px`);
    const near = document.querySelector('[data-near]')!;
    const parts = [...near.querySelectorAll('button'), ...document.querySelectorAll('main h2, main h2 + p, main ol > li')];
    for (const el of parts) {
      const box = el.getBoundingClientRect();
      const name = el.textContent;
      if (box.top < 0 || box.left < 0 || box.bottom > window.innerHeight || box.right > window.innerWidth) found.push(`${name} is outside`);
      const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
      if (!top || !(el.contains(top) || top.contains(el))) found.push(`${name} is covered`);
    }
    return found;
  });
  // The table is laid out anew after the window changed.
  await expect.soft.poll(look, { message: where, timeout: 2000 }).toEqual([]);
  await expect(page.locator('[data-near] button[data-card]')).toHaveCount(12);
  await expect(others(page)).toHaveCount(players - 1);
}

test.use({ hasTouch: true, isMobile: true, reducedMotion: 'reduce' });

for (const players of [2, 3, 4, 5, 6, 7, 8]) {
  test(`a turn with ${players} players fits a phone without scrolling`, async ({ page }) => {
    await openSave(page, game(players));
    await expect(deck(page)).toBeEnabled();
    const everywhere = async (step: string) => {
      for (const size of PHONES) {
        await page.setViewportSize(size);
        await fits(page, `${step}, ${size.width} by ${size.height}`, players);
      }
    };
    await everywhere('before drawing');
    await deck(page).click();
    await everywhere('with a drawn card');
    await discard(page).click();
    await everywhere('choosing a card to turn over');
    await page.getByRole('button', { name: /^Undo: keep/ }).click();
    await page.getByRole('button', { name: /^Face down/ }).first().click();
    await expect(take(page)).toBeEnabled();
    await everywhere('after a move');
  });
}

test('the last turns of a round fit a phone, too', async ({ page }) => {
  const { save } = saves().at(-1)![1].finished;
  const end = save.actions.findIndex(({ type }) => type === 'ContinueToNextRound');
  await openSave(page, { ...save, config: { ...save.config, player_types: save.config.player_names.map(() => 'Human') }, actions: save.actions.slice(0, end - 2) });
  await expect(page.getByRole('heading', { name: /last turn$/ })).toBeVisible();
  for (const size of PHONES) {
    await page.setViewportSize(size);
    await expect.soft.poll(() => page.evaluate(() => document.documentElement.scrollHeight - window.innerHeight), { message: `${size.width}`, timeout: 2000 }).toBe(0);
  }
});

test('an online turn fits a phone, with a clock', async ({ page, browser, host }) => {
  const code = await createRoom(page, 'Ann');
  const other = await browser.newContext({ baseURL: `${host.site}/`, serviceWorkers: 'block' });
  const bo = await other.newPage();
  await joinRoom(bo, code, 'Bo');
  await button(page, 'Start Game').click();
  await expect(async () => {
    for (const person of [page, bo]) if (!(await take(page).isVisible())) await move(person);
    await expect(take(page)).toBeEnabled({ timeout: 200 });
  }).toPass();
  await expect(page.getByText('Time left:')).toBeVisible();
  for (const size of PHONES) {
    await page.setViewportSize(size);
    await fits(page, `${size.width} by ${size.height}`, 2);
  }
  await other.close();
});
