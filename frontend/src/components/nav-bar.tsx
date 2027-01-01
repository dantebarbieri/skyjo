import { useState } from 'react';
import { Link, NavLink, useLocation } from 'react-router-dom';
import { Menu } from 'lucide-react';

import { cn } from '@/lib/utils';
import { ThemePicker } from '@/components/theme-picker';
import { ALL_GAMES_URL, BASE, HISTORY_URL } from '@/lib/paths';
import { useSharedAccount } from '@/lib/shared-accounts';
import { Button } from '@/components/ui/button';
import {
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  SheetTrigger,
} from '@/components/ui/sheet';

const links: { to: string; label: string; alsoOpen?: RegExp }[] = [
  { to: '/play', label: 'Play', alsoOpen: /^\/(rooms|party)\// },
  { to: '/rules', label: 'Rules' },
  { to: '/scorecard', label: 'Scorecard' },
  { to: '/simulator', label: 'Simulator' },
];

type LinkVariant = 'desktop' | 'mobile';

/** The open page is underlined as well as tinted, so that color is not the only sign. */
function linkClass(variant: LinkVariant, isActive: boolean) {
  return cn(
    'inline-flex min-h-11 items-center rounded-md px-3 font-medium underline-offset-[6px] decoration-2 hover:bg-accent',
    variant === 'mobile' && 'w-full text-lg',
    isActive && 'bg-accent text-accent-foreground underline',
  );
}

export function NavLinks({
  variant,
  onNavigate,
}: {
  variant: LinkVariant;
  onNavigate?: () => void;
}) {
  const { pathname } = useLocation();
  const { enabled } = useSharedAccount();
  return (
    <>
      {links.map(({ to, label, alsoOpen }) => (
        <NavLink
          key={to}
          to={to}
          onClick={onNavigate}
          className={({ isActive }) => linkClass(variant, isActive || !!alsoOpen?.test(pathname))}
        >
          {label}
        </NavLink>
      ))}
      {enabled && <a href={HISTORY_URL} className={linkClass(variant, false)}>Your games</a>}
      <a href={ALL_GAMES_URL} className={linkClass(variant, false)}>
        All games
      </a>
    </>
  );
}

export default function NavBar() {
  const [mobileOpen, setMobileOpen] = useState(false);

  const closeMobile = () => setMobileOpen(false);

  return (
    <nav aria-label="Main" className="bg-card pt-(--inset-top)">
      <div className="gutter mx-auto flex min-h-14 max-w-7xl flex-wrap items-center gap-x-1 lg:gap-x-4">
        <Link to="/" aria-label="Skyjo, home" className="mr-auto flex min-h-11 items-center gap-2 rounded-md md:mr-2">
          <img src={`${BASE}/favicon.svg`} alt="" className="size-8" />
          <span className="font-display text-[1.75rem] leading-none font-black">Skyjo</span>
        </Link>

        {/* Desktop links */}
        <div className="hidden flex-wrap items-center gap-1 md:flex">
          <NavLinks variant="desktop" />
        </div>

        <div className="md:ml-auto"><ThemePicker /></div>

        {/* Mobile menu */}
        <div className="flex md:hidden">
          <Sheet open={mobileOpen} onOpenChange={setMobileOpen}>
            <SheetTrigger asChild>
              <Button variant="ghost" className="h-11 px-2 text-base" aria-label="Open menu">
                <Menu className="size-5" aria-hidden /> Menu
              </Button>
            </SheetTrigger>
            <SheetContent side="right" className="w-72 max-w-[85vw] p-0" aria-describedby={undefined}>
              <SheetHeader>
                <SheetTitle className="sr-only">Navigation</SheetTitle>
              </SheetHeader>
              <div className="flex flex-col gap-1 px-3 pb-3">
                <NavLinks variant="mobile" onNavigate={closeMobile} />
              </div>
            </SheetContent>
          </Sheet>
        </div>
      </div>
    </nav>
  );
}
