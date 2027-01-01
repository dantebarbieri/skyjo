import type { ReactNode } from 'react';
import { useDocumentTitle } from '@/hooks/use-document-title';

/** What replaced a page, for who still has its address. */
export function Explanation({ title, actions, children }: { title: string; actions: ReactNode; children: ReactNode }) {
  useDocumentTitle(title);
  return (
    <div className="mx-auto max-w-lg space-y-4">
      <h1 className="text-4xl sm:text-5xl">{title}</h1>
      {children}
      <div className="flex flex-wrap justify-end gap-2">{actions}</div>
    </div>
  );
}
