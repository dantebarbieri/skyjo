import { PaneTile } from '@/components/pane';
import { useDocumentTitle } from '@/hooks/use-document-title';

export default function PlayMenuRoute() {
  useDocumentTitle('Play');

  return (
    <div className="mx-auto max-w-2xl space-y-5">
      <h1 className="text-4xl sm:text-5xl">How do you want to play?</h1>
      <nav aria-label="Ways to play" className="pane play-pane">
        <PaneTile to="/play/local" color="back" title="On this device">
          Against the computer, or pass it around the table. Works without internet.
        </PaneTile>
        <PaneTile to="/play/online" color="negative" title="Online">
          With friends on their own phones, from anywhere. Empty seats can go to bots.
        </PaneTile>
        <PaneTile to="/scorecard" color="low" title="With real cards">
          You play at the table. This keeps the score.
        </PaneTile>
      </nav>
    </div>
  );
}
