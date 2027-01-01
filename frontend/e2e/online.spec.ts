import { expect, openHost, startServer, test } from './fixtures';
import { button, createRoom, joinRoom, keepSeat, offers, playTogether } from './table';

const connected = (page: import('@playwright/test').Page) => page.getByText('Connected', { exact: true });

test('two people play, and one refreshes', async ({ page, browser, host }) => {
  const code = await createRoom(page, 'Ann');
  const other = await browser.newContext({ baseURL: `${host.site}/`, serviceWorkers: 'block' });
  const bo = await other.newPage();
  await joinRoom(bo, code, 'Bo');
  await button(page, 'Start Game').click();
  await playTogether([page, bo], 5);
  await bo.reload();
  await expect(connected(bo)).toBeVisible();
  await playTogether([page, bo], 3);
  await other.close();
});

test('games from the version before go on after a deploy, and after the next one', async ({ page, browser }) => {
  // A server of its own, because this one stops in the middle.
  const server = await startServer();
  const host = await openHost(server);
  const [game, betweenRounds] = server.sample.running;
  const people = [];
  for (const [seat, token] of game.tokens.entries()) {
    const person = seat ? await (await browser.newContext({ serviceWorkers: 'block' })).newPage() : page;
    await keepSeat(person, { room_code: game.room_code, session_token: token, player_index: seat });
    await person.goto(`${host.site}/rooms/${game.room_code}`);
    await expect(connected(person)).toBeVisible();
    people.push(person);
  }
  await expect(page.getByRole('heading', { name: new RegExp(`^${game.names[0]}`) }).first()).toBeVisible();
  await expect(offers(page).first()).toBeVisible();
  await playTogether(people, 3);

  await server.stop();
  await expect(connected(page)).toBeHidden();
  await server.start();
  for (const person of people) await expect(connected(person)).toBeVisible({ timeout: 40_000 });
  await playTogether(people, 3);

  const late = await (await browser.newContext({ serviceWorkers: 'block' })).newPage();
  await keepSeat(late, { room_code: betweenRounds.room_code, session_token: betweenRounds.tokens[0], player_index: 0 });
  await late.goto(`${host.site}/rooms/${betweenRounds.room_code}`);
  await expect(late.getByRole('heading', { name: 'Round 1 Complete' })).toBeVisible();
  for (const [seat, name] of betweenRounds.names.entries()) {
    await expect(late.getByRole('row', { name: new RegExp(`^${name}.* ${betweenRounds.scores[seat]}$`) }).first()).toBeVisible();
  }
  host.close();
  await server.close();
});
