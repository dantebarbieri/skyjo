import { expect, test } from './fixtures';
import { saves } from './samples';
import { actionsSaved, button, deck, discard, gameOver, move, offers, openSave, playUntil, roundOver, startAgainstTheComputer, take, turnOf } from './table';

test('a game against the computer, closed and taken up again', async ({ page }) => {
  await startAgainstTheComputer(page);
  // Two flips each, then at least one whole turn each.
  await playUntil(page, async () => (await actionsSaved(page)) >= 9);
  const before = await actionsSaved(page);
  await page.reload();
  await button(page, 'Resume Saved Game').click();
  await playUntil(page, async () => (await actionsSaved(page)) >= before + 4);
});

test('a whole game played with the keyboard alone', async ({ page, browserName }) => {
  test.slow();
  await page.goto('play/local');
  await page.evaluate(() => localStorage.setItem('skyjo-bot-speed', 'instant'));
  await startAgainstTheComputer(page);
  await expect(offers(page).first()).toBeVisible();
  const focused = () => page.evaluate(() => document.activeElement?.textContent ?? '');
  const press = (key: string) => page.keyboard.press(key);
  // From wherever the page put the focus to a card. Safari's Tab key passes over buttons unless someone turns that on.
  expect(await focused()).toMatch(/turn$/);
  if (browserName === 'webkit') await offers(page).first().focus();
  else await press('Tab');
  await expect.poll(focused).toMatch(/^Face down/);
  let moves = 0;
  const begun = Date.now();
  await expect(async () => {
    while (!(await gameOver(page).isVisible())) {
      if (await roundOver(page).isVisible()) {
        // The heading has the focus, and the way on is found by its name.
        const next = button(page, 'Next round');
        if (browserName === 'webkit') await next.focus();
        else for (let i = 0; i < 30 && (await focused()) !== 'Next round'; i++) await press('Tab');
        await press('Enter');
        await expect(offers(page).first()).toBeVisible();
        if (browserName === 'webkit') await offers(page).first().focus();
        else for (let i = 0; i < 12 && !/^(Face down|-?\d+), row/.test(await focused()); i++) await press('Tab');
        continue;
      }
      const at = await focused();
      if (!(await offers(page).count())) await page.waitForTimeout(20);
      else if (/^(Draw|Take)/.test(at)) await press('Enter');
      else if (/^Face down/.test(at)) { await press(moves % 2 ? 'Enter' : 'Space'); moves += 1; }
      // On to a face-down card: along the row, then down a row.
      else if (/^-?\d+, row/.test(at)) {
        for (const key of ['ArrowRight', 'ArrowRight', 'ArrowRight', 'ArrowDown', 'ArrowLeft', 'ArrowLeft', 'ArrowLeft', 'ArrowDown', 'ArrowRight', 'ArrowRight', 'ArrowRight', 'ArrowUp', 'ArrowUp', 'ArrowLeft', 'ArrowLeft', 'ArrowLeft']) {
          await press(key);
          if (/^Face down/.test(await focused())) break;
        }
      } else if (await offers(page).count()) expect(at, 'the focus stays at the table').toMatch(/, row|^(Draw|Take|Deck|Discard)/);
      expect(Date.now() - begun).toBeLessThan(80_000);
    }
  }).toPass({ timeout: 85_000 });
  expect(moves).toBeGreaterThan(9);
  expect(await focused()).toBe('Game over');
});

test('a drawn card is discarded for a flip, and a taken one put back', async ({ page }) => {
  await openSave(page, saves().at(-1)![1].unfinished.save);
  await deck(page).click();
  await discard(page).click();
  await expect(page.getByText('Tap a face-down card to turn it over.').first()).toBeVisible();
  await page.getByRole('button', { name: /^Undo: keep/ }).click();
  await discard(page).click();
  const before = await actionsSaved(page);
  await offers(page).first().click();
  await expect.poll(() => actionsSaved(page)).toBe(before + 1);
  await take(page).click();
  await page.getByRole('button', { name: /^Undo: put back/ }).click();
  await expect(deck(page)).toBeEnabled();
  await expect(take(page)).toBeEnabled();
});

test('a game is played to its end', async ({ page }) => {
  const { save } = saves().at(-1)![1].finished;
  await openSave(page, { ...save, actions: save.actions.slice(0, -6) });
  await expect(button(page, 'Menu')).toBeVisible();
  await expect(async () => {
    await playUntil(page, () => gameOver(page).isVisible());
  }).toPass();
  await expect(page.getByText(/^(Sample .*|You) wins? with/)).toBeVisible();
  await expect(page.getByRole('row', { name: /Sample/ }).first()).toBeVisible();
  await button(page, 'Play again').click();
  await expect(button(page, 'Start New Game')).toBeVisible();
});

/**
 * A save holds a seed and every move, so it opens right only while the same seed deals the same cards.
 * Two old changes broke that: around April 14, 2026 the cards were shuffled differently, and since
 * December 9 the computer no longer takes its choices from the random numbers of the deck. Saves from
 * before open as another game, or not at all. Listed here so that nothing newer can join them.
 */
const LOST = ['2026-04-13-13babde', '2026-04-13-4b20f27', '2026-04-14-6acc3e7', '2026-04-15-a61cb1d', '2026-12-09-1457e67'];

for (const [name, { unfinished, finished }] of saves()) {
  test(`a save from ${name} opens where it was left`, async ({ page }) => {
    test.fail(LOST.includes(name), 'known: see LOST');
    const patience = { timeout: LOST.includes(name) ? 3000 : 15_000 };
    const { save, ends } = unfinished;
    // What the browser kept by itself, and then the same as a file.
    await page.goto('play/local');
    await page.evaluate((text) => localStorage.setItem('skyjo-play-save', text), JSON.stringify(save));
    await page.reload();
    await button(page, 'Resume Saved Game').click();
    const asLeft = async () => {
      await expect(turnOf(page, save.config.player_names[ends.current_player])).toBeVisible(patience);
      await expect(deck(page)).toHaveAccessibleName(new RegExp(`, ${ends.deck_remaining} cards`), patience);
      await expect(page.getByRole('button', { name: new RegExp(`^(Take the ${ends.discard_tops[0]} |Discard pile, ${ends.discard_sizes[0]} cards, ${ends.discard_tops[0]} on top)`) })).toBeVisible(patience);
      await expect(page.getByRole('heading', { name: `Round ${ends.round_number + 1}`, exact: true })).toBeVisible(patience);
      const open = ends.boards.map((board) => board.reduce((sum, slot) => sum + (typeof slot === 'object' ? slot.Revealed : 0), 0));
      const shown = (await page.locator('main').getByText(/^(Shows|, shows) -?\d*/).locator('xpath=..').allTextContents()).map((text) => Number(/[Ss]hows (-?\d+)/.exec(text)![1]));
      expect(shown.sort()).toEqual(open.sort());
    };
    await asLeft();
    await button(page, 'Menu').click();
    await button(page, 'End this game').click();
    await button(page, 'End the game').click();
    await openSave(page, save);
    await asLeft();
    await move(page);
    await expect.poll(() => actionsSaved(page)).toBe(save.actions.length + 1);
  });

  test(`a finished game from ${name} shows its result`, async ({ page }) => {
    test.fail(LOST.includes(name), 'known: see LOST');
    await openSave(page, finished.save);
    await expect(gameOver(page)).toBeVisible({ timeout: LOST.includes(name) ? 3000 : undefined });
    for (const [seat, player] of finished.save.config.player_names.entries()) {
      await expect(page.getByRole('row', { name: new RegExp(`\\d ${player}.* ${finished.ends.cumulative_scores[seat]}$`) })).toBeVisible();
    }
  });
}
