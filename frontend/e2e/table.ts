// How the tests find their way around a game, all in one place for when the page changes.
import { expect, type Page } from '@playwright/test';
import { move, offers } from '../scripts/table.mjs';

export { move, offers };

export const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
export const gameOver = (page: Page) => page.getByRole('heading', { name: /^Game over/ });
export const roundOver = (page: Page) => page.getByRole('heading', { name: /^Round \d+ is over$/ });
const nextRound = (page: Page) => page.getByRole('button', { name: /^(Next round|Ready for)/, disabled: false });
/** "Ann's turn", "Ann's last turn", or "Your turn" for the one person at a device. */
export const turnOf = (page: Page, name: string | RegExp) =>
  page.getByRole('heading', { name: typeof name === 'string' ? new RegExp(`^(${name}'s|Your) (last )?turn`) : name });
export const deck = (page: Page) => page.getByRole('button', { name: /^(Draw from the deck|Deck), \d+ cards/ });

/** Does what the game asks for until `done`. */
export async function playUntil(page: Page, done: () => Promise<boolean>) {
  await expect(async () => {
    for (let i = 0; i < 10; i++) {
      if (await done()) return;
      if (await nextRound(page).isVisible()) await nextRound(page).click({ timeout: 2000 }).catch(() => {});
      else if (!(await move(page))) await page.waitForTimeout(50);
    }
    expect(await done()).toBe(true);
  }).toPass({ timeout: 45_000, intervals: [0] });
}

/** The button that takes the top card of the discard pile. */
export const take = (page: Page) => page.getByRole('button', { name: /^Take the/ });
/** Turns the drawn card down, to turn over a card instead. */
export const discard = (page: Page) => page.getByRole('button', { name: /^Discard the/ });
/** The list of everyone but the player in front. */
export const others = (page: Page) => page.getByRole('list', { name: /^Other players/ }).getByRole('listitem');

/** Everything the table says about whose turn it is and what is open. */
export const table = (page: Page) => page.locator('body').innerText();

export const moreOptions = (page: Page) => page.getByText('More options', { exact: true });

/** Opens a file on the setup page. `save` may be anything, to see what happens with a damaged file. */
export async function openSave(page: Page, save: unknown) {
  await page.goto('play/local');
  await moreOptions(page).click();
  const chooser = page.waitForEvent('filechooser');
  await button(page, 'Open a saved game file').click();
  const text = typeof save === 'string' ? save : JSON.stringify(save);
  await (await chooser).setFiles({ name: 'save.json', mimeType: 'application/json', buffer: Buffer.from(text) });
}

/** One person and one bot, as the setup page opens. */
export async function startAgainstTheComputer(page: Page) {
  await page.goto('play/local');
  await button(page, 'Start game').click();
}

export const actionsSaved = (page: Page) =>
  page.evaluate(() => (JSON.parse(localStorage.getItem('skyjo-play-save') ?? '{}').actions?.length ?? 0) as number);

export const ROOM = /\/rooms\/([A-Z0-9]{6})$/;

export async function createRoom(page: Page, name: string) {
  await page.goto('play/online');
  await page.getByLabel('Your name').fill(name);
  await button(page, 'Create room').click();
  await page.waitForURL(ROOM);
  return ROOM.exec(page.url())![1];
}

export async function joinRoom(page: Page, code: string, name: string) {
  await page.goto(`rooms/${code}`);
  await page.getByLabel('Your name').fill(name);
  await button(page, 'Join').click();
  await button(page, 'I am ready').click();
}

/** The seat of a game, as the page keeps it for a refresh. */
export const keepSeat = (page: Page, seat: { room_code: string; session_token: string; player_index: number }) =>
  page.addInitScript((kept) => {
    sessionStorage.setItem(`skyjo-online-seat-${kept.room_code}`, JSON.stringify(kept));
    sessionStorage.setItem('skyjo-online-room', kept.room_code);
  }, seat);

/** Whoever's turn it is moves, until `turns` moves were seen. */
export async function playTogether(pages: Page[], turns: number) {
  let seen = 0;
  await expect(async () => {
    for (const page of pages) {
      if (!(await offers(page).count())) continue;
      const before = await table(page);
      if ((await move(page)) && (await expect.poll(() => table(page), { timeout: 3000 }).not.toBe(before).then(() => true, () => false))) seen += 1;
    }
    expect(seen).toBeGreaterThanOrEqual(turns);
  }).toPass({ timeout: 45_000, intervals: [50] });
}
