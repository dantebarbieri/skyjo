import { expect, test } from './fixtures';

test('a player finds an old game, its score sheet and its replay', async ({ page, host, server }) => {
  const game = server.sample.finished.find(({ kind }) => kind === 'account')!;
  host.signIn(game.account!, game.names[0]);
  await page.goto('leaderboard');
  const row = page.getByRole('row', { name: new RegExp(game.names[1]) });
  for (const score of game.final_scores) await expect(row).toContainText(String(score));
  await row.getByRole('button', { name: 'View' }).click();
  await expect(page.getByRole('heading', { name: 'Score sheet' })).toBeVisible();
  const total = page.getByRole('row', { name: /^Total/ });
  for (const [seat, score] of game.final_scores.entries()) await expect(total.getByRole('cell').nth(seat + 1)).toContainText(String(score));

  await page.goto(`replay/${game.local_ref}`);
  const label = page.getByTestId('step-label');
  await page.getByRole('button', { name: 'First', exact: true }).click();
  await expect(label).toContainText('Deal');
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(label).toContainText(game.names[0]);
});

test('a stranger sees scores but no names', async ({ page, server }) => {
  await page.goto('leaderboard');
  await expect(page.getByRole('button', { name: 'View' }).first()).toBeVisible();
  const text = await page.locator('body').innerText();
  for (const name of server.sample.finished.flatMap(({ names }) => names.filter((n) => n.startsWith('Sample')))) expect(text).not.toContain(name);
});

test('a replay shared with an older version still opens', async ({ page, server }) => {
  const game = server.sample.finished.find(({ kind }) => kind === 'account')!;
  await page.goto(server.sample.share!.url.slice(1));
  await expect(page.getByRole('heading', { name: `A game shared by ${game.names[0]}` })).toBeVisible();
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(page.locator('body')).not.toContainText(game.names[1]);
});
