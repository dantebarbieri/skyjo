import type { ReactNode } from 'react';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { useFeature, type Features } from '@/lib/features';

/** Shows what replaced a page, or the page itself while the server has it turned on again. */
export function Removed({ feature, page, children }: { feature: keyof Features; page: ReactNode; children: ReactNode }) {
  return useFeature(feature) ? page : children;
}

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
