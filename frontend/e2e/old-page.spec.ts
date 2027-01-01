// A page that was open when a new server came. Needs the site of an older version, which CI builds
// from the commit in `live-commit` (see .github/workflows/browser.yml):
//
//   OLD_PAGE=path/to/that/version/frontend/dist pnpm test:e2e old-page
import type { Page } from '@playwright/test';
import { expect, openHost, startServer, test } from './fixtures';
import { saves } from './samples';
import { keepSeat } from './table';

// The older page keeps its own names for things, so these stay as they are when `table.ts` changes.
const offers = (page: Page) => page.getByRole('button', { name: /^(Draw from the deck|Take the|Face down, row|-?\d+, row)/, disabled: false });
const connected = (page: Page) => page.getByText('Connected', { exact: true });
const body = (page: Page) => page.locator('body').innerText();

async function play(pages: Page[], turns: number) {
  let seen = 0;
  await expect(async () => {
    for (const page of pages) {
      if (!(await offers(page).count())) continue;
      const before = await body(page);
      await offers(page).first().click({ timeout: 2000 }).catch(() => {});
      if (await expect.poll(() => body(page), { timeout: 3000 }).not.toBe(before).then(() => true, () => false)) seen += 1;
    }
    expect(seen).toBeGreaterThanOrEqual(turns);
  }).toPass({ timeout: 45_000, intervals: [50] });
}

test('an old page goes on with its game when a new server starts', async ({ page, browser }) => {
  test.skip(!process.env.OLD_PAGE, 'OLD_PAGE is not set');
  const server = await startServer();
  const host = await openHost(server, process.env.OLD_PAGE);
  const [game] = server.sample.running;
  const people: Page[] = [];
  for (const [seat, token] of game.tokens.entries()) {
    const person = seat ? await (await browser.newContext({ serviceWorkers: 'block' })).newPage() : page;
    await keepSeat(person, { room_code: game.room_code, session_token: token, player_index: seat });
    await person.goto(`${host.site}/rooms/${game.room_code}`);
    await expect(connected(person)).toBeVisible();
    people.push(person);
  }
  await play(people, 3);
  await server.stop();
  await server.start();
  for (const person of people) await expect(connected(person)).toBeVisible({ timeout: 40_000 });
  await play(people, 3);
  host.close();
  await server.close();
});

test('an old page still opens what the new server has turned off', async ({ page }) => {
  test.skip(!process.env.OLD_PAGE, 'OLD_PAGE is not set');
  const server = await startServer();
  const host = await openHost(server, process.env.OLD_PAGE);
  const shown = (path: string) => page.goto(`${host.site}${path}`).then(() => expect(page.getByRole('heading').first()).toBeVisible());
  for (const path of ['/', '/login', '/register', '/settings', '/admin', '/rules/strategies/Genetic', '/rules/strategies/Genetic/manage']) {
    await page.goto(`${host.site}${path}`);
    await expect(page.locator('header')).toBeVisible();
    expect(new URL(page.url()).pathname).not.toContain('setup');
  }
  await shown('/leaderboard');
  await expect(page.getByRole('heading', { name: 'Your games' })).toBeVisible();
  const game = server.sample.finished.find(({ kind }) => kind === 'account')!;
  host.signIn(game.account!, game.names[0]);
  await page.reload();
  await expect(page.getByRole('link', { name: new RegExp(game.names[1]) }).first()).toBeVisible();

  // It loads the network before a game with Genetic, and may name an older one.
  const { save } = saves().at(-1)![1].unfinished;
  for (const version of ['Bot:Genetic', 'Bot:Genetic:Gen 50']) {
    const types = save.config.player_types!.map((type) => (type === 'Human' ? type : version));
    await page.evaluate((text) => localStorage.setItem('skyjo-play-save', text), JSON.stringify({ ...save, config: { ...save.config, player_types: types } }));
    await page.goto(`${host.site}/play/local`);
    await page.getByRole('button', { name: 'Continue your game' }).click();
    await expect(offers(page).first()).toBeVisible();
    await play([page], 4);
  }
  host.close();
  await server.close();
});
