// Every page that players see on every size of screen: what does not fit, cannot be reached or read, and what axe finds.
import { randomUUID } from 'node:crypto';
import type { Page } from '@playwright/test';
import { expect, test, type Host, type Server } from './fixtures';
import { inspect } from './known';
import { samples, saves, type Save } from './samples';
import { button, createRoom, deck, discard, gameOver, joinRoom, move, moreOptions, offers, openSave, roundOver, take } from './table';

// The smallest phone, a usual one, one on its side, a tablet, and a desktop with a mouse.
const DEVICES = {
  touch: [{ width: 320, height: 568 }, { width: 390, height: 844 }, { width: 667, height: 375 }, { width: 820, height: 1180 }],
  mouse: [{ width: 1440, height: 900 }, { width: 1280, height: 720 }],
};

interface Scene {
  page: Page;
  host: Host;
  server: Server;
  /** Someone else, with a browser of their own. */
  friend: () => Promise<Page>;
}

const newest = saves().at(-1)![1];
const people = (count: number): Save['config'] => ({
  num_players: count,
  player_names: ['Ann', 'Bartholomew Longname', 'Cleo', 'Dan', 'Eve', 'Flo', 'Gus', 'Hal'].slice(0, count),
  player_types: Array(count).fill('Human'),
  rules: 'Standard',
  seed: 7,
});
/** Everyone turns their first two cards. */
const flips = (count: number) => Array.from({ length: count }, () => [0, 1]).flat().map((position) => ({ type: 'InitialFlip', position }));
const firstRound = newest.finished.save.actions.findIndex(({ type }) => type === 'ContinueToNextRound');
const heading = (name: string | RegExp) => async ({ page }: Scene) => expect(page.getByRole('heading', { name }).first()).toBeVisible();
const open = (path: string, ready: (scene: Scene) => Promise<unknown>) => async (scene: Scene) => {
  await scene.page.goto(path);
  await ready(scene);
};
const played = ({ server }: Scene) => server.sample.finished.find(({ kind }) => kind === 'account')!;
const manual = (link: RegExp) => async ({ page }: Scene) => {
  await page.goto('scorecard');
  await page.evaluate((text) => localStorage.setItem('skyjo-manual-games-v1', text), JSON.stringify(samples('scorecards').at(-1)![1]));
  await page.reload();
  await page.getByRole('link', { name: link }).click();
  await expect(button(page, 'All games')).toBeVisible();
};

/** A hand-scored game as Accounts keeps it: eight people, as wide as a sheet usually gets. */
const SHEET = {
  players: people(8).player_names.map((name, i) => ({ seatId: `s${i + 1}`, name })),
  rounds: [[12, 30], [-3, 75]].map(([low, high], round) => ({
    scores: Object.fromEntries(Array.from({ length: 8 }, (_, i) => [`s${i + 1}`, i === round ? high * 2 : low + i])),
    raw: Object.fromEntries(Array.from({ length: 8 }, (_, i) => [`s${i + 1}`, i === round ? high : low + i])),
    wentOut: `s${round + 1}`,
  })),
};

const SCENES: Record<string, (scene: Scene) => Promise<unknown>> = {
  home: open('.', heading('Trade high cards for low ones')),
  'home-saved-game': async ({ page }) => {
    await openSave(page, newest.unfinished.save);
    await expect(deck(page)).toBeEnabled();
    await page.goto('.');
    await expect(page.getByRole('link', { name: /^Continue your game/ })).toBeVisible();
  },
  'not-found': open('nowhere', heading('There is no page here')),
  rules: open('rules', heading('How to play Skyjo')),
  strategies: open('rules/strategies', heading('The bots')),
  'strategy-greedy': open('rules/strategies/Greedy', heading('Greedy')),
  'strategy-genetic': open('rules/strategies/Genetic', heading('Genetic')),
  'play-menu': open('play', heading('How do you want to play?')),
  'strategy-decisions': async ({ page }) => {
    await page.goto('rules/strategies/Statistician#common-concepts');
    await expect(page.getByRole('heading', { name: 'How bots think' })).toBeInViewport();
    await page.getByText('Exactly how it decides').click();
    await expect(page.getByRole('heading', { name: 'Which pile to draw from' })).toBeVisible();
  },
  setup: open('play/local', ({ page }) => expect(button(page, 'Start game')).toBeVisible()),
  'setup-more': async ({ page }) => {
    await openSave(page, saves()[0][1].unfinished.save);
    for (let i = 0; i < 3; i++) await button(page, 'Add a bot').click();
    await button(page, 'Add a person').click();
    await expect(page.getByLabel('Deal number')).toBeVisible();
    await expect(page.getByRole('alert')).toBeVisible();
  },
  'table-first-flips': async ({ page }) => {
    await openSave(page, { config: people(2), actions: [] });
    await expect(offers(page).first()).toBeVisible();
  },
  'who-starts': async ({ page }) => {
    await openSave(page, { config: people(2), actions: flips(2).slice(0, -1) });
    await expect(offers(page).first()).toBeVisible();
    await move(page);
    await expect(page.getByTestId('last-move')).toContainText(/ starts?: /);
  },
  table: async ({ page }) => {
    await openSave(page, newest.unfinished.save);
    await expect(deck(page)).toBeEnabled();
  },
  'table-drawn-card': async ({ page }) => {
    await openSave(page, newest.unfinished.save);
    await deck(page).click();
    await expect(discard(page)).toBeEnabled();
  },
  'table-four-players': async ({ page }) => {
    await openSave(page, { config: people(4), actions: flips(4) });
    await expect(deck(page)).toBeEnabled();
  },
  'table-menu': async ({ page }) => {
    await openSave(page, newest.unfinished.save);
    await button(page, 'Menu').click();
    await expect(button(page, 'End this game')).toBeVisible();
  },
  'table-scores': async ({ page }) => {
    await openSave(page, { ...newest.finished.save, actions: newest.finished.save.actions.slice(0, firstRound + 1) });
    await button(page, 'Scores').click();
    await expect(page.getByRole('row', { name: /^Total/ })).toBeVisible();
  },
  'table-look-closer': async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openSave(page, { config: people(8), actions: flips(8) });
    await page.getByRole('button', { name: /Look closer/ }).first().click();
    await expect(page.getByRole('dialog')).toBeVisible();
  },
  'table-eight-players': async ({ page }) => {
    await openSave(page, { config: people(8), actions: flips(8) });
    await expect(deck(page)).toBeEnabled();
  },
  'round-over': async ({ page }) => {
    await openSave(page, { ...newest.finished.save, actions: newest.finished.save.actions.slice(0, firstRound) });
    await expect(roundOver(page)).toBeVisible();
  },
  'game-over': async ({ page }) => {
    await openSave(page, newest.finished.save);
    await expect(gameOver(page)).toBeVisible();
  },
  online: open('play/online', ({ page }) => expect(button(page, 'Create room')).toBeVisible()),
  'online-signed-in': async ({ page, host }) => {
    host.signIn(randomUUID(), 'Ada');
    await page.goto('play/online');
    await expect(page.getByText('Playing as Ada')).toBeVisible();
  },
  party: open(`party/${randomUUID()}`, ({ page }) => expect(page.getByRole('textbox', { name: /name/i })).toBeVisible()),
  invited: async ({ page, friend }) => {
    await page.goto(`rooms/${await createRoom(await friend(), 'Ann')}`);
    await expect(button(page, 'Join')).toBeVisible();
  },
  'lobby-waiting': async ({ page }) => {
    await createRoom(page, 'Ann');
    await button(page, 'Add a seat').click();
    await button(page, 'Add a bot to seat 2').click();
    await expect(button(page, 'Remove this seat')).toBeVisible();
    await moreOptions(page).click();
    await expect(page.getByLabel(/^How .* plays$/)).toBeVisible();
  },
  'lobby-guest': async ({ page, friend }) => {
    await joinRoom(page, await createRoom(await friend(), 'Ann'), 'Bartholomew Longname');
    await expect(button(page, 'Not ready after all')).toBeVisible();
  },
  'lobby-options': async ({ page, friend }) => {
    await joinRoom(await friend(), await createRoom(page, 'Ann'), 'Bartholomew Longname');
    await button(page, 'Options for Bartholomew Longname').click();
    await expect(page.getByRole('dialog')).toBeVisible();
  },
  lobby: async ({ page, friend }) => {
    await joinRoom(await friend(), await createRoom(page, 'Ann'), 'Bartholomew Longname');
    await expect(button(page, 'Start game')).toBeEnabled();
  },
  'online-table': async ({ page, friend }) => {
    const other = await friend();
    await joinRoom(other, await createRoom(page, 'Ann'), 'Bartholomew Longname');
    await button(page, 'Start game').click();
    await expect(async () => {
      // Until it is the turn of the one who looks.
      for (const person of [page, other]) if (!(await take(page).isVisible())) await move(person);
      await expect(take(page)).toBeVisible({ timeout: 200 });
    }).toPass();
    await expect(deck(page)).toBeEnabled();
  },
  scorecards: async (scene) => {
    await manual(/Won by/)(scene);
    await button(scene.page, 'All games').click();
    await expect(button(scene.page, 'New game')).toBeVisible();
  },
  'scorecard-new': async ({ page }) => {
    await page.goto('scorecard');
    await button(page, 'New game').click();
    await expect(page.getByLabel('Player 1 name')).toBeVisible();
  },
  'scorecard-unfinished': manual(/Sample Cleo/),
  'scorecard-finished': manual(/Won by/),
  'saved-scorecard': async ({ page, host }) => {
    host.signIn(randomUUID(), 'Ann');
    await page.route('**/accounts/v1/me/history/h1', (route) => route.fulfill({ json: { id: 'h1', manual: SHEET, ended_at: '2026-12-31T22:00:00Z', recorded_by: { id: 'b', name: 'Bartholomew' } } }));
    await page.goto('scorecard/history/h1');
    await expect(page.getByRole('row', { name: /^Total/ })).toBeVisible();
    await expect(button(page, 'Share')).toBeVisible();
  },
  'shared-scorecard': async ({ page, host }) => {
    await page.route('**/accounts/v1/manual-shares/open', (route) => route.fulfill({ json: {
      game: 'skyjo', game_name: 'Skyjo', ended_at: '2026-12-31T22:00:00Z', score_order: 'asc', shared_by: { name: 'Ann', seat_id: 's1' },
      manual: { ...SHEET, players: SHEET.players.map((player, i) => (i ? { ...player, name: `Player ${i + 1}` } : player)) },
    } }));
    await page.goto('scorecard/shared#secret');
    await expect(page.getByRole('heading', { name: 'A game shared by Ann' })).toBeVisible();
    expect((host.requests as string[]).filter((path) => path.startsWith('/accounts/'))).toEqual([]);
  },
  'scorecard-not-shared': async ({ page }) => {
    await page.route('**/accounts/v1/manual-shares/open', (route) => route.fulfill({ status: 404, json: { error: 'share_link_invalid' } }));
    await page.goto('scorecard/shared#old');
    await expect(page.getByRole('heading', { name: /does not work/ })).toBeVisible();
  },
  simulator: open('simulator', heading('Bots against bots')),
  'simulator-results': async ({ page }) => {
    await page.goto('simulator');
    await button(page, 'Let them play').click();
    await expect(page.getByText('100 of 100 games played')).toBeVisible();
  },
  leaderboard: open('leaderboard', heading('Your games')),
  'own-games': async (scene) => {
    scene.host.signIn(played(scene).account!, played(scene).names[0]);
    await scene.page.goto('leaderboard');
    await expect(scene.page.getByRole('link', { name: /points/ }).first()).toBeVisible();
  },
  'score-sheet': async (scene) => {
    scene.host.signIn(played(scene).account!, played(scene).names[0]);
    await scene.page.goto('leaderboard');
    await scene.page.getByRole('link', { name: /points/ }).first().click();
    await expect(scene.page.getByRole('row', { name: /^Total/ })).toBeVisible();
  },
  replay: async (scene) => {
    scene.host.signIn(played(scene).account!, played(scene).names[0]);
    await scene.page.goto(`replay/${played(scene).local_ref}`);
    await expect(scene.page.getByTestId('step-label')).toBeVisible();
  },
  'shared-replay': async ({ page, server }) => {
    await page.goto(server.sample.share!.url.slice(1));
    await expect(page.getByRole('heading', { name: /^A game shared by/ })).toBeVisible();
  },
  'not-shared': async ({ page }) => {
    await page.goto(`shared/${'0'.repeat(40)}`);
    await expect(page.getByRole('heading', { name: /does not work/ })).toBeVisible();
  },
  login: open('login', heading('One account for all games')),
  'training-over': open('rules/strategies/Genetic/manage', heading('Genetic has finished learning')),
};

for (const [device, sizes] of Object.entries(DEVICES)) {
  test.describe(device, () => {
    test.use(device === 'touch' ? { hasTouch: true, isMobile: true, viewport: sizes[1], reducedMotion: 'reduce' } : { viewport: sizes[0], reducedMotion: 'reduce' });
    for (const [state, arrange] of Object.entries(SCENES)) {
      test(`${state} fits and can be used`, async ({ page, host, server, browser, baseURL }) => {
        test.slow();
        const others: { close(): Promise<void> }[] = [];
        const friend = async () => {
          const context = await browser.newContext({ baseURL, serviceWorkers: 'block' });
          others.push(context);
          return context.newPage();
        };
        await arrange({ page, host, server, friend });
        await inspect(page, state, sizes);
        for (const context of others) await context.close();
      });
    }
  });
}
