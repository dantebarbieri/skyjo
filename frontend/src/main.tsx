import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { BrowserRouter, Routes, Route } from 'react-router-dom';
import { WasmProvider } from '@/contexts/wasm-context';
import { ConnectionProvider } from '@/contexts/connection-context';
import { SharedAccountsProvider } from '@/lib/shared-accounts';
import App from './App';
import HomeRoute from '@/routes/home';
import NotFoundRoute from '@/routes/not-found';
import SimulatorRoute from '@/routes/simulator';
import PlayRoute from '@/routes/play';
import PlayOnlineRoute, { OldRoomRoute } from '@/routes/play-online';
import PartyRoute from '@/routes/party';
import RulesRoute from '@/routes/rules';
import StrategiesRoute from '@/routes/strategies';
import TrainingOverRoute from '@/routes/training-over';
import PlayMenuRoute from '@/routes/play-menu';
import OldLoginRoute from '@/routes/old-login';
import YourGamesRoute from '@/routes/your-games';
import GameDetailRoute from '@/routes/game-detail';
import ReplayRoute from '@/routes/replay';
import SharedReplayRoute from '@/routes/shared-replay';
import ScorecardRoute from '@/routes/scorecard';
import { SavedScorecardRoute, SharedScorecardRoute } from '@/routes/saved-scorecard';
import { startTheme } from '@/lib/theme';
import './index.css';

startTheme();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <BrowserRouter basename={import.meta.env.BASE_URL}>
      <SharedAccountsProvider>
      <ConnectionProvider>
        <WasmProvider>
          <Routes>
            <Route element={<App />}>
              <Route index element={<HomeRoute />} />
              <Route path="simulator" element={<SimulatorRoute />} />
              <Route path="play" element={<PlayMenuRoute />} />
              <Route path="play/local" element={<PlayRoute />} />
              <Route path="play/online" element={<PlayOnlineRoute />} />
              <Route path="play/online/:roomCode" element={<OldRoomRoute />} />
              <Route path="rooms/:roomCode" element={<PlayOnlineRoute />} />
              <Route path="party/:partyId" element={<PartyRoute />} />
              <Route path="scorecard" element={<ScorecardRoute />} />
              <Route path="scorecard/history/:id" element={<SavedScorecardRoute />} />
              <Route path="scorecard/shared" element={<SharedScorecardRoute />} />
              <Route path="rules" element={<RulesRoute />} />
              <Route path="rules/strategies" element={<StrategiesRoute />} />
              <Route path="rules/strategies/Genetic/manage" element={<TrainingOverRoute />} />
              <Route path="rules/strategies/:strategyName" element={<StrategiesRoute />} />
              <Route path="login" element={<OldLoginRoute />} />
              <Route path="register" element={<OldLoginRoute />} />
              <Route path="setup" element={<OldLoginRoute />} />
              <Route path="admin" element={<OldLoginRoute />} />
              <Route path="settings" element={<OldLoginRoute />} />
              <Route path="leaderboard" element={<YourGamesRoute />} />
              <Route path="leaderboard/:gameId" element={<GameDetailRoute />} />
              <Route path="replay/:id" element={<ReplayRoute />} />
              <Route path="shared/:token" element={<SharedReplayRoute />} />
              <Route path="*" element={<NotFoundRoute />} />
            </Route>
          </Routes>
        </WasmProvider>
      </ConnectionProvider>
      </SharedAccountsProvider>
    </BrowserRouter>
  </StrictMode>
);
