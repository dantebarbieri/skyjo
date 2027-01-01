import { useEffect, useRef, type CSSProperties } from 'react';
import { Outlet, useLocation, useNavigate, useNavigationType } from 'react-router-dom';
import { Toaster } from 'sonner';
import { TooltipProvider } from '@/components/ui/tooltip';
import NavBar from '@/components/nav-bar';
import AccountHeader from '@/components/account-header';
import ConnectionBanner from '@/components/connection-banner';
import PwaUpdatePrompt from '@/components/pwa-update-prompt';
import { cn } from '@/lib/utils';
import { useAuth } from '@/contexts/auth-context';
import { initApiClient } from '@/lib/api';
import { useGameOnScreen } from '@/lib/game-screen';
import { isSharedReplay } from '@/lib/paths';

function focusContent() {
  const main = document.getElementById('content');
  if (!main) return;
  main.tabIndex = -1;
  main.style.outline = 'none';
  main.focus({ preventScroll: true });
}

/** Starts each page the visitor goes to at its top, for the eyes and for a screen reader. */
function useFreshPages() {
  const { pathname } = useLocation();
  const how = useNavigationType();
  const last = useRef(pathname);
  useEffect(() => {
    if (last.current === pathname) return;
    last.current = pathname;
    // A replaced address is the same page with more to say, such as a room that was joined.
    if (how === 'REPLACE') return;
    if (how === 'PUSH') window.scrollTo({ top: 0, behavior: 'instant' });
    focusContent();
  }, [pathname, how]);
}

function SiteFooter() {
  return (
    <footer className="gutter mx-auto w-full max-w-7xl pt-4 pb-[max(1.5rem,var(--inset-bottom))] text-sm text-muted-foreground">
      An unofficial fan project, not affiliated with the makers of Skyjo.
    </footer>
  );
}

export default function App() {
  useFreshPages();
  const auth = useAuth();
  const location = useLocation();
  const navigate = useNavigate();
  const playing = useGameOnScreen();

  // Initialize the API client with auth callbacks
  useEffect(() => {
    initApiClient(
      () => auth.accessToken,
      () => auth.refresh(),
      () => {
        // Auth failure — do nothing (user will see login button in navbar)
      },
    );
  }, [auth.accessToken, auth.refresh]);

  // Redirect to setup when needed (only if backend is reachable)
  useEffect(() => {
    if (!auth.isLoading && auth.backendAvailable && auth.needsSetup && location.pathname !== '/setup') {
      navigate('/setup', { replace: true });
    }
  }, [auth.isLoading, auth.backendAvailable, auth.needsSetup, location.pathname, navigate]);

  return (
    <TooltipProvider>
      <div className="flex min-h-dvh flex-col overflow-x-clip bg-background text-foreground">
        <a
          href="#content"
          className="sr-only z-50 rounded-md bg-card px-4 py-3 font-medium focus:not-sr-only focus:absolute focus:top-[max(0.5rem,var(--inset-top))] focus:left-[max(0.5rem,var(--inset-left))]"
          onClick={(event) => {
            event.preventDefault();
            focusContent();
          }}
        >
          Skip to the content
        </a>
        {!playing && (
          <>
            <header className="border-b">
              <NavBar />
              {!isSharedReplay(location.pathname) && <AccountHeader />}
            </header>
            <ConnectionBanner />
          </>
        )}
        <main id="content" className={cn('w-full flex-1', playing ? 'flex flex-col' : 'gutter mx-auto max-w-7xl py-5 sm:py-8')}>
          <Outlet />
        </main>
        {!playing && <SiteFooter />}
        <PwaUpdatePrompt />
        <Toaster
          // Away from the player's own cards.
          position={playing ? 'top-center' : 'bottom-right'}
          closeButton
          style={{ '--normal-bg': 'var(--popover)', '--normal-text': 'var(--popover-foreground)', '--normal-border': 'var(--input)' } as CSSProperties}
          toastOptions={{ classNames: { title: 'text-base', description: 'text-sm' } }}
        />
      </div>
    </TooltipProvider>
  );
}
