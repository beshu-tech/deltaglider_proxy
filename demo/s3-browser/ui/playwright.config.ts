import * as fs from 'node:fs';
import { defineConfig, devices, firefox } from '@playwright/test';

const baseURL = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:19077';

// The render check matrix (`…: <theme>, <width>px` tests): three cells cover each theme and width once;
// RENDER_CHECK_MATRIX=full (nightly) runs all six.
const REDUCED_MATRIX_SKIP = /: (light, 730|dark, 390|dark, 1280)px$/;
const MATRIX = process.env.RENDER_CHECK_MATRIX ?? 'reduced';
if (MATRIX !== 'reduced' && MATRIX !== 'full') throw new Error(`RENDER_CHECK_MATRIX=${MATRIX}: use reduced or full`);

// Firefox runs the one cross-browser spec, when its browser is installed (the nightly run installs it).
// E2E_FIREFOX=0 turns it off; E2E_FIREFOX=1 makes a missing browser an error.
const FIREFOX = process.env.E2E_FIREFOX === '1' || (process.env.E2E_FIREFOX !== '0' && fs.existsSync(firefox.executablePath()));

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
    baseURL,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  projects: [
    { name: 'chromium', use: { ...devices['Desktop Chrome'] } },
    ...(FIREFOX ? [{ name: 'firefox', testMatch: /cross-browser\.spec\.ts$/, use: { ...devices['Desktop Firefox'] } }] : []),
  ],
});
