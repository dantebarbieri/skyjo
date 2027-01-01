import { useState, type ReactNode } from 'react';
import { ListOrdered, Menu } from 'lucide-react';
import AccountHeader from '@/components/account-header';
import { NavLinks } from '@/components/nav-bar';
import { ThemePicker } from '@/components/theme-picker';
import { Button } from '@/components/ui/button';
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Sheet, SheetContent, SheetHeader, SheetTitle, SheetTrigger } from '@/components/ui/sheet';

/** The one line above a game. Everything that is not the game itself is behind "Menu". */
export function GameBar({ title, status, scores, children }: {
  title: string;
  /** Between the title and the buttons. */
  status?: ReactNode;
  /** The score sheet. */
  scores: ReactNode;
  /** The menu's part about this game. */
  children: ReactNode;
}) {
  const [menu, setMenu] = useState(false);
  const [sheet, setSheet] = useState(false);
  return (
    <div className="@container border-b bg-card pt-(--inset-top)">
      <div className="mx-auto flex min-h-11 max-w-[90rem] flex-wrap items-center gap-x-1 pr-[max(0.25rem,var(--inset-right))] pl-[max(0.75rem,var(--inset-left))]">
        <h1 className="mr-auto text-[1.6rem] @max-[11rem]:text-xl">{title}</h1>
        {status}
        <Button variant="ghost" className="min-h-11 px-2 @max-[11rem]:px-1" onClick={() => setSheet(true)}>
          <ListOrdered className="size-5" aria-hidden /> <span className="@max-[17rem]:sr-only">Scores</span>
        </Button>
        <Dialog open={sheet} onOpenChange={setSheet}>
          <DialogContent aria-describedby={undefined} className="px-3 sm:max-w-3xl sm:px-6">
            <DialogHeader>
              <DialogTitle>Scores</DialogTitle>
            </DialogHeader>
            {scores}
          </DialogContent>
        </Dialog>
        <Sheet open={menu} onOpenChange={setMenu}>
          <SheetTrigger asChild>
            <Button variant="ghost" className="min-h-11 px-2 @max-[11rem]:px-1">
              <Menu className="size-5" aria-hidden /> <span className="@max-[17rem]:sr-only">Menu</span>
            </Button>
          </SheetTrigger>
          <SheetContent side="right" className="w-80 max-w-[90vw] gap-0 p-0" aria-describedby={undefined}>
            <SheetHeader>
              <SheetTitle className="text-3xl">Menu</SheetTitle>
            </SheetHeader>
            <section aria-label="This game" className="grid gap-2 px-4 pb-4">{children}</section>
            <nav aria-label="Main" className="grid gap-1 border-t px-1 py-2">
              <NavLinks variant="mobile" onNavigate={() => setMenu(false)} />
            </nav>
            <div className="flex items-center justify-between border-t px-4 py-1">
              Light or dark <ThemePicker />
            </div>
            <AccountHeader />
          </SheetContent>
        </Sheet>
      </div>
    </div>
  );
}

/** A way out of the game that asks first. */
export function LeaveGame({ label, title, children, stay = 'Keep playing', confirm, onLeave }: {
  label: string;
  title: string;
  children: ReactNode;
  stay?: string;
  confirm: string;
  onLeave: () => void;
}) {
  const [asking, setAsking] = useState(false);
  return (
    <>
      <Button variant="outline" className="w-full" onClick={() => setAsking(true)}>{label}</Button>
      <Dialog open={asking} onOpenChange={setAsking}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{title}</DialogTitle>
            <DialogDescription>{children}</DialogDescription>
          </DialogHeader>
          <div className="flex flex-wrap justify-end gap-2">
            <DialogClose asChild><Button variant="outline">{stay}</Button></DialogClose>
            <Button variant="destructive" onClick={onLeave}>{confirm}</Button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}
