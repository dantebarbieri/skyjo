import { expect, test } from './fixtures';
import { samples } from './samples';
import { button } from './table';

const KEY = 'skyjo-manual-games-v1';

test('a grid and a quick score can share a round', async ({ page }) => {
  await page.goto('scorecard');
  await button(page, 'New game').click();
  await page.getByLabel('Player 1 name').fill('Ann');
  await page.getByLabel('Player 2 name').fill('Ben');
  await button(page, 'Start').click();
  await page.getByText('Enter grid').first().click();
  await page.getByLabel('Grid cards').fill('3 3 3 -2 0 1 x x x 12 10 1');
  await page.getByLabel('Grid cards').press('Enter');
  await expect(page.getByLabel('Round 1, Ben')).toBeFocused();
  await page.keyboard.type('5');
  await page.keyboard.press('Enter');
  await page.reload();
  await expect(page.getByLabel('Round 1, Ann')).toHaveValue('22');
  await page.getByLabel('Round 1, Ann').click();
  await expect(page.getByLabel('Grid cards')).toHaveValue('3 3 3 -2 0 1 x x x 12 10 1');
});

test('a game with real cards is kept until someone wins', async ({ page }) => {
  await page.goto('scorecard');
  await button(page, 'New game').click();
  await page.getByLabel('Player 1 name').fill('Sample Ann');
  await page.getByLabel('Player 2 name').fill('Sample Ben');
  await button(page, 'Start').click();
  await page.getByLabel('Round 1, Sample Ann').fill('7');
  await page.getByLabel('Round 1, Sample Ann').press('Enter');
  await expect(page.getByLabel('Round 1, Sample Ben')).toBeFocused();
  await page.keyboard.type('60');
  await page.keyboard.press('Enter');
  await expect(page.getByLabel('Round 1: who went out')).toBeFocused();
  await page.getByLabel('Round 1: who went out').selectOption('Sample Ben');
  // Going out without the lowest score doubles it.
  await expect(page.getByText('Sample Ann wins!')).toBeVisible();
  await expect(page.getByText('×2 = 120')).toBeVisible();
  await button(page, 'Undo').click();
  await expect(page.getByText('Sample Ann wins!')).toBeHidden();
  await button(page, 'All games').click();
  await expect(page.getByRole('link', { name: /Not finished, round 1/ })).toBeVisible();
});

for (const [name, games] of samples<{ players: { name: string }[] }[]>('scorecards')) {
  test(`scorecards from ${name} open`, async ({ page }) => {
    await page.goto('scorecard');
    await page.evaluate(([key, text]) => localStorage.setItem(key, text), [KEY, JSON.stringify(games)]);
    await page.reload();
    await expect(page.getByRole('link', { name: /Not finished|Won by/ })).toHaveCount(3);

    await page.getByRole('link', { name: /Won by Sample Ann/ }).click();
    await expect(page.getByLabel('Round 2, Sample Ann')).toHaveValue('30');
    await expect(page.getByText('Sample Ann wins!')).toBeVisible();
    await button(page, 'All games').click();

    await page.getByRole('link', { name: /Sample Cleo/ }).click();
    for (const [score, label] of [['20', 'Round 1, Sample Cleo'], ['9', 'Round 1, Sample Dan'], ['-2', 'Round 1, Sample Eve'], ['5', 'Round 2, Sample Cleo'], ['', 'Round 2, Sample Dan']]) {
      await expect(page.getByLabel(label)).toHaveValue(score);
    }
    await expect(page.getByLabel('Round 1: who went out')).toHaveValue('s1');
    await expect(page.getByText('×2 = 40')).toBeVisible();
    await page.getByLabel('Round 2, Sample Dan').fill('11');
    await page.keyboard.press('Tab');
    await button(page, 'Next round').click();
    await expect(page.getByLabel('Round 3, Sample Cleo')).toBeFocused();
    await page.reload();
    await expect(page.getByLabel('Round 2, Sample Dan')).toHaveValue('11');
  });
}
