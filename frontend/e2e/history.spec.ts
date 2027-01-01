import { expect, test } from './fixtures';

for (const width of [320, 1280]) {
  test(`Grandmaster compares both seats in a saved local replay at ${width}px`, async ({ page, host, server }) => {
    const game = server.sample.finished.find(({ kind }) => kind === 'on one device')!;
    host.signIn(game.account!, game.names[0]);
    await page.setViewportSize({ width, height: 800 });
    await page.goto(`replay/${game.local_ref}`);
    const review = page.getByRole('region', { name: 'Game review' });
    for (const seat of ['0', '1']) {
      await review.getByRole('combobox', { name: 'Review player' }).selectOption(seat);
      await expect(review).toContainText(/Grandmaster agreement: \d+% \(\d+ of \d+ eligible decisions matched\)/);
      await review.getByRole('button', { name: /See all .* decisions/ }).click();
      const decisions = review.getByRole('listitem');
      expect(await decisions.count()).toBeGreaterThan(2);
      await expect(decisions.filter({ hasText: 'Grandmaster would play:' })).toHaveCount(await decisions.count());
      expect(await review.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    }
  });
}

test('a player finds an old game, its score sheet and its replay', async ({ page, host, server }) => {
  const game = server.sample.finished.find(({ kind }) => kind === 'account')!;
  host.signIn(game.account!, game.names[0]);
  await page.goto('leaderboard');
  await expect(page.getByRole('link', { name: 'Open your history' })).toHaveAttribute('href', '/accounts/history?game=skyjo');
  await page.getByRole('link', { name: new RegExp(`${game.names[1]}.*${game.final_scores[0]} points`) }).click();
  await expect(page.getByRole('heading', { name: 'Score sheet' })).toBeVisible();
  const total = page.getByRole('row', { name: /^Total/ });
  for (const [seat, score] of game.final_scores.entries()) await expect(total.getByRole('cell').nth(seat + 1)).toContainText(String(score));

  await page.getByRole('button', { name: 'Watch the game again' }).click();
  await expect(page.getByRole('region', { name: 'Game review' })).toContainText('Draw luck');
  await page.goto(`replay/${game.local_ref}`);
  await expect(page.getByRole('region', { name: 'Game review' })).toContainText('Draw luck');
  const label = page.getByTestId('step-label');
  await page.getByRole('button', { name: 'First', exact: true }).click();
  await expect(label).toContainText('Deal');
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(label).toContainText(game.names[0]);
});

test('a stranger with the link of a score sheet sees scores but no names', async ({ page, host, server }) => {
  const game = server.sample.finished.find(({ kind }) => kind === 'account')!;
  host.signIn(game.account!, game.names[0]);
  await page.goto('leaderboard');
  await page.getByRole('link', { name: /points/ }).first().click();
  await expect(page.getByRole('heading', { name: 'Score sheet' })).toBeVisible();
  const sheet = page.url();

  host.signOut();
  await page.goto('leaderboard');
  await expect(page.getByRole('heading', { name: 'Your games' })).toBeVisible();
  await expect(page.getByRole('link', { name: /points/ })).toHaveCount(0);
  await page.goto(sheet);
  await expect(page.getByRole('row', { name: /^Total/ })).toBeVisible();
  const text = await page.locator('body').innerText();
  for (const name of server.sample.finished.flatMap(({ names }) => names.filter((n) => n.startsWith('Sample')))) expect(text).not.toContain(name);
});

test('a replay shared with an older version still opens', async ({ page, server }) => {
  const game = server.sample.finished.find(({ kind }) => kind === 'account')!;
  await page.goto(server.sample.share!.url.slice(1));
  await expect(page.getByRole('region', { name: 'Game review' })).toContainText('Draw luck');
  await expect(page.getByRole('heading', { name: `A game shared by ${game.names[0]}` })).toBeVisible();
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(page.locator('body')).not.toContainText(game.names[1]);
});

for (const [path, heading] of [
  ['login', 'One account for all games'], ['register', 'One account for all games'], ['setup', 'One account for all games'],
  ['settings', 'One account for all games'], ['admin', 'One account for all games'],
  ['leaderboard', 'Your games'], ['rules/strategies/Genetic/manage', 'Genetic has finished learning'],
]) {
  test(`${path} says what replaced it`, async ({ page }) => {
    await page.goto(path);
    await expect(page.getByRole('heading', { name: heading })).toBeVisible();
    await expect(page.locator('header').getByRole('link', { name: /Leaderboard|Admin/ })).toHaveCount(0);
  });
}
