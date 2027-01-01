import { Link } from 'react-router-dom';
import { Button } from '@/components/ui/button';
import { useDocumentTitle } from '@/hooks/use-document-title';

export default function NotFoundRoute() {
  useDocumentTitle('Page not found');

  return (
    <div className="mx-auto max-w-lg space-y-4">
      <h1 className="text-4xl sm:text-5xl">There is no page here</h1>
      <p>The link may be old, or part of it may be missing. To join a friend, you can also type the code of their room.</p>
      <div className="flex flex-wrap justify-end gap-2">
        <Button size="lg" variant="outline" asChild>
          <Link to="/play/online">Type a code</Link>
        </Button>
        <Button size="lg" asChild>
          <Link to="/">Go to the start</Link>
        </Button>
      </div>
    </div>
  );
}
