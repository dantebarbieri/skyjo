/**
 * The cards and piles a player may use now: buttons that are on, named after what they show. Every
 * browser check finds them here, so a new look with other names only has to change this.
 */
export const offers = (page) => page.getByRole('button', { name: /^(Draw from the deck|Take the|Face down, row|-?\d+, row)/, disabled: false });

/** Uses one of them. False if nothing can be done now. */
export async function move(page) {
  const quick = { timeout: 2000 };
  try {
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
