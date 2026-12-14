import { defineConfig, devices } from '@playwright/test';

const baseURL = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:19077';

// The render check matrix (`…: <theme>, <width>px` tests): three cells cover each theme and width once;
// RENDER_CHECK_MATRIX=full (nightly) runs all six.
const REDUCED_MATRIX_SKIP = /: (light, 730|dark, 390|dark, 1280)px$/;
const MATRIX = process.env.RENDER_CHECK_MATRIX ?? 'reduced';
if (MATRIX !== 'reduced' && MATRIX !== 'full') throw new Error(`RENDER_CHECK_MATRIX=${MATRIX}: use reduced or full`);

export default defineConfig({
  testDir: './e2e',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  // No retries, CI included: a retry that passes hid flaky tests. A flake
  // fails the run; the trace of the failed attempt is kept.
  retries: 0,
  workers: 1,
  timeout: 30_000,
  ...(MATRIX === 'full' ? {} : { grepInvert: REDUCED_MATRIX_SKIP }),
  // CI uploads playwright-report/ on failure.
  reporter: process.env.CI ? [['list'], ['html', { open: 'never' }]] : 'list',
  use: {
    ...devices['Desktop Chrome'],
    baseURL,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
});
