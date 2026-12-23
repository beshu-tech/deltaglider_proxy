/**
 * R11-9: the Enabled switch of the signed-in user (classic Users) is disabled and looks so. The session is the admin
 * password, so the answer of whoami names the user: the page then reads it as the signed-in one.
 *
 * Run with the other QA specs: `npm run e2e:qa` (scripts/qa-e2e.sh). Without QA_REGRESSION=1 it skips.
 */
import { test, expect } from './fixtures';

const PASSWORD = process.env.QA_PASSWORD ?? 'testpass';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with `npm run e2e:qa`');

test('the own user switch is dimmed, not as bright as an enabled one', async ({ page, baseURL }) => {
  const api = page.context().request;
  const headers = { Origin: baseURL ?? '' };
  expect((await api.post('/_/api/admin/login', { data: { password: PASSWORD }, headers })).ok()).toBe(true);
  const name = 'own-user-r11';
  const made = await api.post('/_/api/admin/users', {
    data: { name, access_key_id: 'ownr11key0000001', secret_access_key: 'ownr11-secret-0123456789', enabled: true, permissions: [{ id: 1, effect: 'Allow', actions: ['*'], resources: ['*'] }] },
    headers,
  });
  expect(made.ok()).toBe(true);
  const who = (await (await api.get('/_/api/whoami')).json()) as object;
  await page.route('**/_/api/whoami', (r) => r.fulfill({ json: { ...who, auth_method: 'iam', user: { name, access_key_id: 'ownr11key0000001', is_admin: true } } }));
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto('/_/admin/access/users?ui=classic');
  await page.getByText(name, { exact: true }).first().click();
  const sw = page.getByRole('switch', { name: 'Enabled' });
  await expect(sw).toBeDisabled();
  await expect(sw).toBeChecked();
  const opacity = await sw.evaluate((e) => Number(getComputedStyle(e).opacity));
  expect(opacity).toBeLessThan(0.7);
});
