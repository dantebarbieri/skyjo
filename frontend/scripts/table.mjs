/**
 * The cards and piles a player may use now: buttons that are on, named after what they show. Every
 * browser check finds them here, so a new look with other names only has to change this.
 */
export const offers = (page) => page.getByRole('button', { name: /^(Deck \(|Discard \(|SKYJO|-?\d+(\s*-?\d+){2}$)/, disabled: false });

/** Uses one of them, or closes the note about who starts. False if nothing can be done now. */
export async function move(page) {
  const start = page.getByRole('button', { name: 'Start Playing' });
  const quick = { timeout: 2000 };
  try {
    if (await start.isVisible()) {
      await start.click(quick);
      return true;
    }
    const count = await offers(page).count();
    if (!count) return false;
    await offers(page).nth(Math.floor(Math.random() * count)).click(quick);
    return true;
  } catch (error) {
    // The table changed in between, as when a column is cleared. Look again.
    if (!/Timeout|detached|not attached/.test(String(error))) throw error;
    return false;
  }
}
