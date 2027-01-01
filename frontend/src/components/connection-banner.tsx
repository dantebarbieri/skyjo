import { useRef, useState } from 'react';
import { TriangleAlert, WifiOff, type LucideIcon } from 'lucide-react';
import { useConnection, type ConnectivityStatus } from '@/contexts/connection-context';
import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';

const bannerConfig: Record<
  Exclude<ConnectivityStatus, 'online'>,
  { icon: LucideIcon; message: string; detail: string; showRetry: boolean; colorClasses: string }
> = {
  'client-offline': {
    icon: WifiOff,
    message: 'You are offline',
    detail: 'Local play and simulation still work.',
    showRetry: false,
    colorClasses: 'bg-card',
  },
  'server-unreachable': {
    icon: TriangleAlert,
    message: 'Server unreachable',
    detail: 'Online features are unavailable.',
    showRetry: true,
    colorClasses: 'border-last bg-last-soft text-last',
  },
  'database-degraded': {
    icon: TriangleAlert,
    message: 'Server database issue',
    detail: 'Some features may not work.',
    showRetry: true,
    colorClasses: 'border-last bg-last-soft text-last',
  },
};

export default function ConnectionBanner() {
  const { connectivityStatus, retryConnection } = useConnection();
  const [dismissed, setDismissed] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const prevStatusRef = useRef(connectivityStatus);

  // Reset dismissed state when connectivity status changes (so future outages surface)
  if (connectivityStatus !== prevStatusRef.current) {
    prevStatusRef.current = connectivityStatus;
    if (connectivityStatus !== 'online') {
      setDismissed(false);
    }
  }

  // Nothing to show when online or dismissed
  if (connectivityStatus === 'online' || dismissed) return null;

  const config = bannerConfig[connectivityStatus];

  const handleRetry = async () => {
    setRetrying(true);
    retryConnection();
    // Allow a brief delay so the user sees the spinner before the status may update
    setTimeout(() => setRetrying(false), 2000);
  };

  const handleDismiss = () => {
    setDismissed(true);
  };

  return (
    <div
      className={cn(
        'w-full border-b',
        config.colorClasses,
      )}
      role="alert"
    >
      <div className="gutter mx-auto flex max-w-7xl flex-wrap items-center gap-x-2 py-1">
        <config.icon className="size-5 shrink-0" aria-hidden />
        <span className="font-medium">{config.message}</span>
        <span className="hidden sm:inline">—</span>
        <span>{config.detail}</span>
        <div className="ml-auto flex items-center gap-1 shrink-0">
          {config.showRetry && (
            <Button
              variant="outline"
              size="sm"
              className="min-h-11"
              onClick={handleRetry}
              disabled={retrying}
            >
              {retrying ? (
                <span className="flex items-center gap-1">
                  <span className="h-3 w-3 animate-spin rounded-full border-2 border-current border-t-transparent" />
                  Retrying…
                </span>
              ) : (
                'Retry'
              )}
            </Button>
          )}
          <Button
            variant="ghost"
            size="sm"
            className="min-h-11"
            onClick={handleDismiss}
          >
            Dismiss
          </Button>
        </div>
      </div>
    </div>
  );
}
