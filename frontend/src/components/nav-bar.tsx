import { useState } from 'react';
import { Link, NavLink, useLocation, useNavigate } from 'react-router-dom';
import { Menu } from 'lucide-react';

import { cn } from '@/lib/utils';
import { useAuth } from '@/contexts/auth-context';
import { ThemePicker } from '@/components/theme-picker';
import { ALL_GAMES_URL, BASE } from '@/lib/paths';
import { useSharedAccount } from '@/lib/shared-accounts';
import { Button } from '@/components/ui/button';
import {
  Sheet,
  SheetClose,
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
  { to: '/leaderboard', label: 'Leaderboard' },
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
      <a href={ALL_GAMES_URL} className={linkClass(variant, false)}>
        All games
      </a>
    </>
  );
}

export default function NavBar() {
  const { user, isAuthenticated, backendAvailable, logout } = useAuth();
  const shared = useSharedAccount();
  const navigate = useNavigate();
  const [mobileOpen, setMobileOpen] = useState(false);

  const closeMobile = () => setMobileOpen(false);

  // With shared accounts on, the account strip under the nav handles sign-in.
  const localAuth = backendAvailable && !shared.enabled;

  const handleSignIn = () => {
    closeMobile();
    navigate('/login');
  };

  const handleSignOut = () => {
    closeMobile();
    logout();
    navigate('/');
  };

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

        {/* Desktop auth section — pushed to the right */}
        <div className="ml-auto hidden items-center gap-2 md:flex">
          {localAuth && isAuthenticated && user && (
            <>
              <NavLink
                to="/settings"
                className="text-sm text-muted-foreground hover:text-foreground transition-colors"
              >
                {user.display_name}
              </NavLink>
              {user.permission === 'admin' && (
                <NavLink
                  to="/admin"
                  className={({ isActive }) =>
                    cn(
                      'px-2 py-1 rounded-md text-sm font-medium transition-colors',
                      isActive
                        ? 'bg-accent text-accent-foreground'
                        : 'text-muted-foreground hover:text-foreground hover:bg-accent/50'
                    )
                  }
                >
                  Admin
                </NavLink>
              )}
              <Button
                variant="ghost"
                size="sm"
                className="text-sm"
                onClick={handleSignOut}
              >
                Sign Out
              </Button>
            </>
          )}
          {localAuth && !isAuthenticated && (
            <Button
              variant="ghost"
              size="sm"
              className="text-sm"
              onClick={handleSignIn}
            >
              Sign In
            </Button>
          )}
        </div>

        <ThemePicker />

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
              {localAuth && (
                <>
                  <div className="mx-3 h-px bg-border" />
                  <div className="flex flex-col gap-1 px-3 py-3">
                    {isAuthenticated && user ? (
                      <>
                        <NavLink
                          to="/settings"
                          onClick={closeMobile}
                          className={({ isActive }) => linkClass('mobile', isActive)}
                        >
                          {user.display_name}
                        </NavLink>
                        {user.permission === 'admin' && (
                          <NavLink
                            to="/admin"
                            onClick={closeMobile}
                            className={({ isActive }) =>
                              linkClass('mobile', isActive)
                            }
                          >
                            Admin
                          </NavLink>
                        )}
                        <SheetClose asChild>
                          <Button
                            variant="ghost"
                            className="justify-start"
                            onClick={handleSignOut}
                          >
                            Sign Out
                          </Button>
                        </SheetClose>
                      </>
                    ) : (
                      <SheetClose asChild>
                        <Button
                          variant="ghost"
                          className="justify-start"
                          onClick={handleSignIn}
                        >
                          Sign In
                        </Button>
                      </SheetClose>
                    )}
                  </div>
                </>
              )}
            </SheetContent>
          </Sheet>
        </div>
      </div>
    </nav>
  );
}
