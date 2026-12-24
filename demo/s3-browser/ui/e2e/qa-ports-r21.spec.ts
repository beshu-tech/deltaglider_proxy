/**
 * QA pass, UX hunt r21 against a real proxy (scripts/qa-e2e.sh, bootstrap mode): the import of a YAML that turns
 * encryption off (plain sentences, one tick for each subject, the confirm sends exactly the ticked ones) in both
 * interfaces, and Duplicate User / Duplicate Group in the new interface. Nightly; it skips itself without QA_REGRESSION=1.
 */
import { parse, stringify } from 'yaml';
import { test, expect, request, type Locator, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const RUN = Date.now().toString(36);
// One key per bucket: the proxy refuses one key under two ids on a backend.
const keyOf = (i: number) => String(i + 1).repeat(64).slice(0, 64);

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

type Api = Awaited<ReturnType<typeof request.newContext>>;
let api: Api;

test.beforeAll(async () => {
  api = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  expect((await api.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
});
test.afterAll(async () => {
  await api.post('/_/api/admin/logout').catch(() => undefined);
  await api.dispose();
});

async function signIn(page: Page, ui: 'classic' | 'next', url: string) {
  await page.goto('/_/browse');
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

/** Two buckets that encrypt, and the settings YAML that turns both off (the keys stay as legacy keys). */
async function downgradeYaml(tag: string): Promise<{ yaml: string; buckets: string[] }> {
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: 'qa-admin-key', secretAccessKey: 'qa-admin-secret-0123456789' } });
  const buckets = [`r21-${tag}-a-${RUN}`, `r21-${tag}-b-${RUN}`];
  for (const [i, b] of buckets.entries()) {
    await s3.send(new CreateBucketCommand({ Bucket: b }));
    const set = await api.put('/_/api/admin/config/section/storage', { data: { buckets: { [b]: { encryption: { mode: 'aes256-gcm-proxy', key: keyOf(i), key_id: `r21-${i}` } } } } });
    expect(set.ok(), await set.text()).toBe(true);
  }
  const doc = parse(await (await api.get('/_/api/admin/config/export')).text());
  for (const [i, b] of buckets.entries()) doc.storage.buckets[b].encryption = { mode: 'none', legacy_key: keyOf(i), legacy_key_id: `r21-${i}` };
  return { yaml: stringify(doc), buckets };
}

/** The kit hides its checkbox input: a press on the row ticks it. */
async function tick(dialog: Locator, bucket: string) {
  await dialog.locator('label.kit-row').filter({ hasText: `bucket ${bucket} will` }).click();
  await expect(dialog.getByRole('checkbox', { name: new RegExp(`bucket ${bucket}\\b`) })).toBeChecked();
}

test('next: Import Settings YAML names each bucket in a sentence, and only the ticked ones are confirmed', async ({ page }) => {
  const { yaml, buckets } = await downgradeYaml('n');
  await signIn(page, 'next', '/_/admin/system?ui=next');
  await page.getByRole('button', { name: 'Import Settings YAML…', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Import Settings YAML' });
  await dialog.getByRole('textbox', { name: 'Settings YAML' }).fill(yaml);
  await dialog.getByRole('button', { name: 'Check YAML' }).click();
  for (const b of buckets) await expect(dialog.getByText(`New objects in bucket ${b} will be stored without encryption`)).toBeVisible();
  await expect(dialog).not.toContainText(/X-DGP|--confirm-encryption/);
  await page.screenshot({ path: test.info().outputPath('import-refused-next.png') });
  const confirm = dialog.getByRole('button', { name: 'Confirm and Check Again' });
  await expect(confirm).toBeDisabled();
  await tick(dialog, buckets[0]);
  const sent: string[] = [];
  page.on('request', (r) => {
    if (r.url().endsWith('/api/admin/config/validate')) sent.push(r.headers()['x-dgp-confirm-encryption-downgrade'] ?? '');
  });
  await confirm.click();
  // The server judges again: the second bucket is still refused, and its row stays unticked.
  await expect(dialog.getByRole('checkbox', { name: new RegExp(`bucket ${buckets[1]}\\b`) })).not.toBeChecked();
  expect(sent).toEqual([buckets[0]]);
  await page.screenshot({ path: test.info().outputPath('import-second-refusal-next.png') });
  await tick(dialog, buckets[1]);
  await confirm.click();
  await expect(dialog.getByRole('button', { name: 'Apply and Save' })).toBeVisible();
  expect(sent).toEqual([buckets[0], `${buckets[0]},${buckets[1]}`]);
  await expect(dialog.getByText(`New objects in bucket ${buckets[1]} will be stored without encryption`)).toBeVisible();
  await page.screenshot({ path: test.info().outputPath('import-confirmed-next.png') });
  await dialog.getByRole('button', { name: 'Apply and Save' }).click();
  await expect(dialog).toHaveCount(0);
  const section = (await (await api.get('/_/api/admin/config/section/storage')).json()) as { buckets: Record<string, { encryption?: { mode?: string } }> };
  for (const b of buckets) expect(section.buckets[b].encryption?.mode ?? 'none').toBe('none');
});

test('classic: Import configuration shows the same sentences, and the confirm sends the ticked bucket', async ({ page }) => {
  const { yaml, buckets } = await downgradeYaml('c');
  await signIn(page, 'classic', '/_/admin/access/users?modal=yaml');
  const box = page.getByRole('textbox', { name: 'YAML to import' });
  await box.fill(yaml);
  await page.getByRole('button', { name: 'Validate' }).click();
  for (const b of buckets) await expect(page.getByText(`New objects in bucket ${b} will be stored without encryption.`)).toBeVisible();
  await expect(page.locator('body')).not.toContainText(/X-DGP|--confirm-encryption/);
  await page.screenshot({ path: test.info().outputPath('import-refused-classic.png') });
  const confirm = page.getByRole('button', { name: 'Confirm and Validate Again' });
  await expect(confirm).toBeDisabled();
  for (const b of buckets) await page.getByRole('checkbox', { name: new RegExp(`bucket ${b}\\b`) }).check();
  await confirm.click();
  await expect(page.getByText('YAML is valid')).toBeVisible();
  await page.screenshot({ path: test.info().outputPath('import-confirmed-classic.png') });
});

for (const ui of ['next', 'classic'] as const) {
  test(`${ui}: the refusal and the confirm control fit a phone`, async ({ page }) => {
    const { yaml, buckets } = await downgradeYaml(`p${ui[0]}`);
    await page.setViewportSize({ width: 390, height: 800 });
    if (ui === 'next') {
      await signIn(page, 'next', '/_/admin/system?ui=next');
      await page.getByRole('button', { name: 'Import Settings YAML…', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Import Settings YAML' });
      await dialog.getByRole('textbox', { name: 'Settings YAML' }).fill(yaml);
      await dialog.getByRole('button', { name: 'Check YAML' }).click();
      await expect(dialog.getByText(`New objects in bucket ${buckets[0]} will be stored without encryption`)).toBeVisible();
      await tick(dialog, buckets[0]);
      await expect(dialog.getByRole('button', { name: 'Confirm and Check Again' })).toBeInViewport();
    } else {
      await signIn(page, 'classic', '/_/admin/access/users?modal=yaml');
      await page.getByRole('textbox', { name: 'YAML to import' }).fill(yaml);
      await page.getByRole('button', { name: 'Validate' }).click();
      await expect(page.getByText(`New objects in bucket ${buckets[0]} will be stored without encryption.`)).toBeInViewport();
      await expect(page.getByRole('button', { name: 'Confirm and Validate Again' })).toBeAttached();
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    await page.screenshot({ path: test.info().outputPath(`import-refused-${ui}-390.png`) });
  });
}

test('next: Duplicate User with Fresh Credentials and Duplicate Group', async ({ page }) => {
  const user = `r21u-${RUN}`;
  const group = `r21g-${RUN}`;
  // The first user switches the sign-in to access keys: sign in with the password before it exists.
  await signIn(page, 'next', '/_/admin/system?ui=next');
  await expect(page.getByRole('heading', { level: 1, name: 'System' })).toBeVisible({ timeout: 30_000 });
  const made = await api.post('/_/api/admin/users', { data: { name: user, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] } });
  expect(made.ok(), await made.text()).toBe(true);
  const grp = await api.post('/_/api/admin/groups', { data: { name: group, description: '', permissions: [] } });
  expect(grp.ok(), await grp.text()).toBe(true);
  await page.goto('/_/admin/access/users?ui=next');
  await page.getByRole('button', { name: `${user} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Duplicate User With Fresh Credentials…' }).click();
  const dialog = page.getByRole('dialog', { name: `Duplicate User ${user}` });
  await expect(dialog.getByRole('textbox', { name: /Name of the Copy/ })).toHaveValue(`${user}-copy`);
  await page.screenshot({ path: test.info().outputPath('duplicate-user-dialog-next.png') });
  await dialog.getByRole('button', { name: 'Duplicate User' }).click();
  const keys = page.getByRole('dialog', { name: 'User Duplicated' });
  await expect(keys.getByText(`Keys for ${user}-copy`)).toBeVisible();
  await page.screenshot({ path: test.info().outputPath('duplicate-user-keys-next.png') });
  await keys.getByRole('button', { name: 'Copy Access Key ID' }).click();
  await keys.getByRole('button', { name: 'Close' }).click();
  await expect(page.getByRole('link', { name: `${user}-copy` })).toBeVisible();

  await page.goto('/_/admin/access/groups?ui=next');
  await page.getByRole('button', { name: `${group} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Duplicate Group…' }).click();
  const gd = page.getByRole('dialog', { name: `Duplicate Group ${group}` });
  await expect(gd.getByRole('textbox', { name: /Name of the Copy/ })).toHaveValue(`${group}-copy`);
  await page.screenshot({ path: test.info().outputPath('duplicate-group-dialog-next.png') });
  await gd.getByRole('button', { name: 'Duplicate Group' }).click();
  await expect(page.getByRole('heading', { level: 1, name: `${group}-copy` })).toBeVisible();
});
