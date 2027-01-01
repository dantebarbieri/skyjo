import { defineConfig, devices } from '@playwright/test';

// Real browsers against the built app and the real server. Each worker starts a server of its own
// on a free port, with a database made from `samples/databases`. See e2e/README.md.
export default defineConfig({
  testDir: 'e2e',
  timeout: 60_000,
  // Only a failing check waits this long. The CI runner can take seconds over one step.
  expect: { timeout: 15_000 },
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  workers: process.env.CI ? 3 : 4,
  reporter: process.env.CI ? [['list'], ['github']] : 'list',
  use: {
    actionTimeout: 15_000,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    serviceWorkers: 'block',
  },
  projects: [
    { name: 'chromium', use: { ...devices['Desktop Chrome'] } },
    { name: 'webkit', use: { ...devices['Desktop Safari'] } },
  ],
});
