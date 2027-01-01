// How quickly someone who never saw the page gets into a game, and that the page tells them what it did.
import type { Locator, Page } from '@playwright/test';
import { expect, test } from './fixtures';
import { button, createRoom, offers, ROOM } from './table';

test.use({ hasTouch: true, isMobile: true, viewport: { width: 390, height: 664 }, reducedMotion: 'reduce' });

/** Taps and counts. (Of the large glass tiles, the words must be on screen.) What has to be tapped must be on screen already: nobody should have to look for it. */
function finger(page: Page) {
  const taps: string[] = [];
  return Object.assign(async (target: Locator) => {
    await expect(target).toBeVisible();
    const words = target.locator('.pane-words');
    await expect(await words.count() ? words : target).toBeInViewport({ ratio: 0.99 });
    taps.push(await target.innerText());
    await target.tap();
  }, { taps, page });
}

test('a game against the computer is two taps from the home page', async ({ page }) => {
  await page.goto('.');
  const tap = finger(page);
  await tap(page.getByRole('link', { name: /^Play now/ }));
  await tap(button(page, 'Start game'));
  await expect(offers(page).first()).toBeVisible();
  expect(tap.taps).toHaveLength(2);
});

test('an online game is a few taps from the home page, for both', async ({ page, browser, baseURL }) => {
  await page.goto('.');
  const tap = finger(page);
  await tap(page.getByRole('link', { name: /^Play with friends/ }));
  await tap(page.getByLabel('Your name'));
  await page.keyboard.type('Ann');
  await tap(button(page, 'Create room'));
  await page.waitForURL(ROOM);

  const friend = await (await browser.newContext({ baseURL, serviceWorkers: 'block', hasTouch: true, viewport: { width: 390, height: 664 } })).newPage();
  await friend.goto(page.url());
  const join = finger(friend);
  await join(friend.getByLabel('Your name'));
  await friend.keyboard.type('Ben');
  await join(button(friend, 'Join'));
  await button(friend, 'I am ready').tap();

  await expect(page.getByText('Everyone is ready.')).toBeVisible();
  await button(page, 'Start game').tap();
  await expect(page.locator('[data-near]')).toBeVisible();
  await expect(friend.locator('[data-near]')).toBeVisible();
  expect([tap.taps.length + 1, join.taps.length + 1]).toEqual([4, 3]);
  await friend.context().close();
});

test('a code can be typed, and a name is asked for where it is missing', async ({ page, browser, baseURL }) => {
  const friend = await (await browser.newContext({ baseURL, serviceWorkers: 'block' })).newPage();
  const code = await createRoom(friend, 'Ann');
  await page.goto('play/online');
  await page.getByLabel('Room code').fill(code.toLowerCase());
  await button(page, 'Join room').click();
  await expect(page.getByRole('alert')).toHaveText(/type a name/);
  await expect(page.getByLabel('Your name')).toBeFocused();
  await page.keyboard.type('Ben');
  await button(page, 'Join room').click();
  await expect(button(page, 'I am ready')).toBeVisible();
  await friend.context().close();
});

test('the invitation is copied or sent, in the lobby and in the game', async ({ page }) => {
  await page.addInitScript(() => {
    const seen = window as unknown as { copied: string[]; sent: unknown };
    seen.copied = [];
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (text: string) => { seen.copied.push(text); } } });
    Object.defineProperty(navigator, 'share', { value: async (data: unknown) => { seen.sent = data; } });
  });
  const code = await createRoom(page, 'Ann');
  const copied = () => page.evaluate(() => (window as unknown as { copied: string[] }).copied);
  await button(page, 'Send an invite').click();
  expect(await page.evaluate(() => (window as unknown as { sent: unknown }).sent)).toEqual({ title: 'Play Skyjo with me', url: page.url() });
  await button(page, 'Copy code').click();
  await expect(button(page, 'Copied')).toBeVisible();
  await button(page, 'Add a bot to seat 2').click();
  await button(page, 'Start game').click();
  await button(page, 'Menu').click();
  await button(page, 'Copy link').click();
  await expect(button(page, 'Copied')).toBeVisible();
  await expect(page.getByText('The link is copied.')).toBeAttached();
  expect(await copied()).toEqual([code, page.url()]);
});

test('an online game can be started with the keyboard alone', async ({ page, browserName }) => {
  test.skip(browserName === 'webkit', "Safari's Tab key passes over buttons unless someone turns that on");
  await page.goto('play/online');
  await page.getByLabel('Your name').focus();
  await page.keyboard.type('Ann');
  const on = async (name: RegExp) => {
    for (let i = 0; i < 30; i++) {
      await page.keyboard.press('Tab');
      if (name.test(await page.evaluate(() => document.activeElement?.getAttribute('aria-label') ?? document.activeElement?.textContent ?? ''))) return page.keyboard.press('Enter');
    }
    throw new Error(`${name} cannot be reached`);
  };
  await on(/^Create room$/);
  await page.waitForURL(ROOM);
  await expect(button(page, 'Add a bot to seat 2')).toBeVisible();
  await on(/^Add a bot to seat 2$/);
  await expect(button(page, 'Start game')).toBeEnabled();
  await on(/^Start game$/);
  await expect(page.locator('[data-near]')).toBeVisible();
});

test('the hands in the rules can be played', async ({ page }) => {
  await page.goto('rules');
  const hand = (id: string) => page.locator(`#${id}`);
  const card = (id: string, name: RegExp) => hand(id).getByRole('button', { name });
  await card('setup', /^Face down, row 1, column 1/).click();
  await card('setup', /^Face down, row 1, column 2/).click();
  await expect(hand('setup').getByRole('status')).toHaveText('You show 14 points. The highest starts.');
  await card('columns', /^Face down, row 3, column 2/).click();
  await expect(hand('columns').getByRole('status')).toHaveText(/the column is cleared, and its 15 points are gone/);
  await expect(hand('columns').locator('button[data-card]')).toHaveCount(9);
  await hand('columns').getByRole('button', { name: 'Try again' }).click();
  await expect(hand('columns').locator('button[data-card]')).toHaveCount(12);
  await card('going-out', /^Draw from the deck/).click();
  await card('going-out', /^Face down/).click();
  await expect(hand('going-out').getByRole('status')).toHaveText(/you are out with 16\. .*count double: 32/);
});

// Twice the text size, as in the settings of a phone or browser.
for (const path of ['.', 'play', 'play/local', 'play/online', 'rules', 'rules/strategies', 'rules/strategies/Greedy', 'simulator', 'scorecard', 'scorecard?new', 'leaderboard', 'login', 'rules/strategies/Genetic/manage', 'nowhere']) {
  test(`${path} can be read with large text`, async ({ page }) => {
    await page.goto(path);
    await expect(page.getByRole('heading').first()).toBeVisible();
    await page.addStyleTag({ content: 'html { font-size: 200% }' });
    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 664 });
      await expect.soft.poll(() => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), { message: `${width}` }).toBe(0);
    }
  });
}

test('a lobby can be read with large text', async ({ page }) => {
  await createRoom(page, 'Bartholomew Longname');
  await button(page, 'Add a bot to seat 2').click();
  await page.addStyleTag({ content: 'html { font-size: 200% }' });
  await page.setViewportSize({ width: 320, height: 664 });
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBe(0);
});
