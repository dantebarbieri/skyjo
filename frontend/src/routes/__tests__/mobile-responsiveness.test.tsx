import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';

// --- Mock WASM dependencies ---

vi.mock('@/contexts/wasm-context', () => ({
  useWasmContext: () => ({ ready: true }),
}));

vi.mock('@/hooks/use-document-title', () => ({
  useDocumentTitle: vi.fn(),
}));

import StrategiesRoute from '../strategies';
import RulesRoute from '../rules';
import NavBar from '@/components/nav-bar';

function renderWithRouter(ui: React.ReactElement, initialEntries = ['/']) {
  return render(<MemoryRouter initialEntries={initialEntries}>{ui}</MemoryRouter>);
}

describe('Mobile responsiveness regression tests', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  describe('Rules page', () => {
    it('uses flex-col on mobile and flex-row on desktop for main layout', () => {
      const { container } = renderWithRouter(<RulesRoute />);
      const layoutDiv = container.querySelector('.flex.flex-col.lg\\:flex-row');
      expect(layoutDiv).not.toBeNull();
    });

    it('nav uses lg:self-start instead of self-start for proper mobile width', () => {
      const { container } = renderWithRouter(<RulesRoute />);
      const nav = container.querySelector('nav.sticky');
      expect(nav).not.toBeNull();
      // Should have lg:self-start but NOT bare self-start (which prevents stretching on mobile)
      expect(nav!.className).toContain('lg:self-start');
      // Split into individual classes and check none is exactly "self-start"
      const classes = nav!.className.split(/\s+/);
      expect(classes).not.toContain('self-start');
    });
  });

  describe('Nav bar', () => {
    it('renders a hamburger trigger visible only on mobile', () => {
      const { container } = renderWithRouter(<NavBar />);
      const trigger = screen.getByRole('button', { name: /open menu/i });
      expect(trigger).toBeInTheDocument();
      // Trigger lives inside the md:hidden container
      const mobileWrapper = container.querySelector('.md\\:hidden');
      expect(mobileWrapper).not.toBeNull();
      expect(mobileWrapper!.contains(trigger)).toBe(true);
    });

    it('desktop links container is hidden below md', () => {
      const { container } = renderWithRouter(<NavBar />);
      const desktopLinks = container.querySelector('.hidden.md\\:flex');
      expect(desktopLinks).not.toBeNull();
    });

    it('does not show main nav links in the document until the drawer is opened', () => {
      renderWithRouter(<NavBar />);
      // Desktop links container is `hidden` on mobile viewports, but JSDOM does not
      // evaluate media queries — so we assert that the drawer's portal hasn't
      // rendered a duplicate set of links yet by counting occurrences.
      // With the drawer closed there should be exactly one "Rules" link (desktop).
      expect(screen.getAllByRole('link', { name: 'Rules' })).toHaveLength(1);
    });

    it('opens the drawer and shows vertical links when hamburger is clicked', async () => {
      const user = userEvent.setup();
      renderWithRouter(<NavBar />);
      await user.click(screen.getByRole('button', { name: /open menu/i }));
      const dialog = await screen.findByRole('dialog');
      // All main links should appear inside the drawer
      expect(within(dialog).getByRole('link', { name: 'Rules' })).toBeInTheDocument();
      expect(within(dialog).getByRole('link', { name: 'Play' })).toBeInTheDocument();
      expect(within(dialog).getByRole('link', { name: 'Simulator' })).toBeInTheDocument();
      expect(within(dialog).queryByRole('link', { name: /Leaderboard|Sign/ })).not.toBeInTheDocument();
    });

    it('links to all games in the same tab, on desktop and in the drawer', async () => {
      const user = userEvent.setup();
      renderWithRouter(<NavBar />);
      const link = screen.getByRole('link', { name: 'All games' });
      expect(link).toHaveAttribute('href', '/');
      expect(link).not.toHaveAttribute('target');
      await user.click(screen.getByRole('button', { name: /open menu/i }));
      const dialog = await screen.findByRole('dialog');
      expect(within(dialog).getByRole('link', { name: 'All games' })).toBeInTheDocument();
    });

    it('closes the drawer when a link inside it is clicked', async () => {
      const user = userEvent.setup();
      renderWithRouter(<NavBar />);
      await user.click(screen.getByRole('button', { name: /open menu/i }));
      const dialog = await screen.findByRole('dialog');
      await user.click(within(dialog).getByRole('link', { name: 'Rules' }));
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
  });
});
