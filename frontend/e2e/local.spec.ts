import { expect, test } from './fixtures';
import { saves } from './samples';
import { actionsSaved, button, deck, gameOver, move, offers, openSave, playUntil, startAgainstTheComputer, turnOf } from './table';

test('a game against the computer, closed and taken up again', async ({ page }) => {
  await startAgainstTheComputer(page);
  // Two flips each, then at least one whole turn each.
  await playUntil(page, async () => (await actionsSaved(page)) >= 9);
  const before = await actionsSaved(page);
  await page.reload();
  await button(page, 'Resume Saved Game').click();
  await playUntil(page, async () => (await actionsSaved(page)) >= before + 4);
});

test('a game played with the keyboard alone', async ({ page, browserName }) => {
  await startAgainstTheComputer(page);
  await expect(offers(page).first()).toBeVisible();
  const start = button(page, 'Start Playing');
  for (let i = 0; i < 60 && (await actionsSaved(page)) < 9; i++) {
    const before = await actionsSaved(page);
    if (await start.isVisible()) {
      await page.keyboard.press('Enter');
      await expect(start).toBeHidden();
      continue;
    }
    if (!(await offers(page).count())) {
      await page.waitForTimeout(50);
      continue;
    }
    const target = offers(page).first();
    // Safari's Tab key passes over buttons unless someone turns that on.
    if (browserName === 'webkit') await target.focus();
    else {
      for (let presses = 0; presses < 80 && !(await target.evaluate((el: Element) => el === document.activeElement)); presses++) await page.keyboard.press('Tab');
    }
    await expect(target).toBeFocused();
    await page.keyboard.press(i % 2 ? 'Enter' : 'Space');
    await expect.poll(() => actionsSaved(page)).toBeGreaterThan(before);
  }
  expect(await actionsSaved(page)).toBeGreaterThanOrEqual(9);
});

test('a drawn card is discarded for a flip, and a taken one put back', async ({ page }) => {
  await openSave(page, saves().at(-1)![1].unfinished.save);
  await deck(page).click();
  await button(page, 'Discard & Flip').click();
  await expect(button(page, 'Back to Place Mode')).toHaveAttribute('aria-pressed', 'true');
  const before = await actionsSaved(page);
  await offers(page).first().click();
  await expect.poll(() => actionsSaved(page)).toBe(before + 1);
  await page.getByRole('button', { name: /^Discard \(/ }).click();
  await button(page, 'Undo Draw').click();
  await expect(page.getByText('Draw from the deck or discard pile')).toBeVisible();
});

test('a game is played to its end', async ({ page }) => {
  const { save } = saves().at(-1)![1].finished;
  await openSave(page, { ...save, actions: save.actions.slice(0, -6) });
  await expect(button(page, 'Quit Game')).toBeVisible();
  await expect(async () => {
    await playUntil(page, () => gameOver(page).isVisible());
  }).toPass();
  await expect(page.getByText(/^Winners?: Sample/)).toBeVisible();
  await expect(page.getByRole('row', { name: /Sample/ }).first()).toBeVisible();
  await button(page, 'Play Again').click();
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
      await expect(deck(page)).toHaveAccessibleName(new RegExp(`^Deck \\(${ends.deck_remaining}\\)`), patience);
      const top = ends.discard_tops[0];
      await expect(page.getByRole('button', { name: new RegExp(`^Discard \\(${ends.discard_sizes[0]}\\)\\s*(${top}\\s*)+$`) })).toBeVisible(patience);
      await expect(page.getByText(`Round ${ends.round_number + 1}`, { exact: true }).first()).toBeVisible(patience);
      const open = ends.boards.map((board) => board.reduce((sum, slot) => sum + (typeof slot === 'object' ? slot.Revealed : 0), 0));
      await expect(page.getByText(/^Visible: /)).toHaveText(open.map((sum) => `Visible: ${sum}`), patience);
    };
    await asLeft();
    await button(page, 'Quit Game').click();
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
