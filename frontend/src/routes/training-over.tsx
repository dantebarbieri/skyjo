import { Link } from 'react-router-dom';
import { Explanation, Removed } from '@/components/removed';
import { Button } from '@/components/ui/button';
import GeneticManageRoute from '@/routes/genetic-manage';

/** `/rules/strategies/Genetic/manage`, where the bot was trained. */
export default function TrainingOverRoute() {
  return (
    <Removed feature="genetic_training" page={<GeneticManageRoute />}>
      <Explanation
        title="Genetic has finished learning"
        actions={
          <>
            <Button size="lg" variant="outline" asChild><Link to="/rules/strategies/Genetic">About Genetic</Link></Button>
            <Button size="lg" asChild><Link to="/play">Play</Link></Button>
          </>
        }
      >
        <p>This bot used to be trained here. Now it always plays the same way, online and on your own device, also without internet.</p>
      </Explanation>
    </Removed>
  );
}
