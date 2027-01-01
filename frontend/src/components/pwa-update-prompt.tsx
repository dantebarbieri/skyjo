import { useRegisterSW } from 'virtual:pwa-register/react';
import { Button } from '@/components/ui/button';

export default function PwaUpdatePrompt() {
  const {
    needRefresh: [needRefresh, setNeedRefresh],
    updateServiceWorker,
  } = useRegisterSW();

  if (!needRefresh) return null;

  return (
    <div
      role="status"
      className="fixed right-[max(1rem,var(--inset-right))] bottom-[max(1rem,var(--inset-bottom))] left-[max(1rem,var(--inset-left))] z-50 flex flex-wrap items-center justify-end gap-2 rounded-lg border-2 border-input bg-popover p-3 text-popover-foreground shadow-lg sm:left-auto"
    >
      <span className="mr-auto px-1">A new version is available.</span>
      <Button onClick={() => updateServiceWorker(true)}>Update</Button>
      <Button variant="ghost" onClick={() => setNeedRefresh(false)}>Dismiss</Button>
    </div>
  );
}
