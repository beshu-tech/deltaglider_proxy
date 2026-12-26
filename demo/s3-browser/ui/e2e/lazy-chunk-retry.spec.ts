/**
 * A lazy chunk (or its CSS) that fails to load reloads the page once, in both interfaces; a chunk that
 * keeps failing ends in a plain error page with a Reload button, never a blank page.
 */
import { test, expect, type Page } from './fixtures';

const PASSWORD = 'testpass';

const SCREENS = [
  // The classic admin page: its CSS is the file the failed first load of the UX hunt lost.
  { name: 'classic', path: '/_/admin/diagnostics/logs?ui=classic', block: '**/_/assets/AdminPage-*.css', mounted: (page: Page) => page.getByLabel('Target (module)') },
  // The new interface: its frame chunk is a rejected import() inside React.lazy.
  { name: 'next', path: '/_/admin/diagnostics/logs?ui=next', block: '**/_/assets/NextFrame-*.js', mounted: (page: Page) => page.locator('.kit-row--switch').first() },
];

async function signIn(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
}

/** Count the page loads (document requests) of a page. */
function countLoads(page: Page) {
  const loads = { n: 0 };
  page.on('request', (request) => {
    if (request.resourceType() === 'document') loads.n += 1;
  });
  return loads;
}

for (const screen of SCREENS) {
  test(`${screen.name}: a chunk file that fails once is loaded again after one reload`, async ({ page, baseURL }) => {
    await signIn(page, baseURL);
    const loads = countLoads(page);
    let blocked = 0;
    await page.route(screen.block, (route) => (blocked++ === 0 ? route.abort('failed') : route.continue()));
    await page.goto(screen.path);
    await expect(screen.mounted(page)).toBeVisible({ timeout: 30_000 });
    expect(blocked).toBeGreaterThanOrEqual(2);
    expect(loads.n).toBe(2);
    // The reload is forgotten after the mounted page shows no chunk error for 10 s.
    await expect.poll(() => page.evaluate(() => window.sessionStorage.getItem('dgp.chunkReloadSpent')), { timeout: 20_000 }).toBeNull();
  });

  test(`${screen.name}: a chunk file that always fails ends in an error page after one reload`, async ({ page, baseURL }) => {
    await signIn(page, baseURL);
    const loads = countLoads(page);
    await page.route(screen.block, (route) => route.abort('failed'));
    await page.goto(screen.path);
    await expect(page.getByRole('alert')).toContainText('The page did not load', { timeout: 30_000 });
    await expect(page.getByRole('button', { name: 'Reload' })).toBeVisible();
    expect(loads.n).toBe(2);
  });
}
