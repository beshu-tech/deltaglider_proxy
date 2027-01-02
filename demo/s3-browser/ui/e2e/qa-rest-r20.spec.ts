/**
 * QA pass, UX hunt r20 (rest): an item that a second session deleted (next Users, classic Providers and
 * their mapping rules), the classic Upload folder field at 320 px, the classic header without a bucket, and
 * the classic sidebar mark of a bucket whose backend is down. Bootstrap mode (scripts/qa-e2e.sh). Nightly.
 */
import { test, expect, request, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand } from '@aws-sdk/client-s3';
import { deleteUserConfirmingOpenAccess } from './openAccess';

const PASSWORD = 'testpass';
const RUN = Date.now().toString(36);

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
// Serial: the no-access user of R20-11 turns the sign-in page to keys, so it runs last.
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

type Api = Awaited<ReturnType<typeof request.newContext>>;
const opened: Api[] = [];

async function second(): Promise<Api> {
  const ctx = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  expect((await ctx.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  opened.push(ctx);
  return ctx;
}

test.afterEach(async () => {
  for (const ctx of opened.splice(0)) {
    await ctx.post('/_/api/admin/logout').catch(() => undefined);
    await ctx.dispose();
  }
});

/** Sign in through the admin API (the first user turns the sign-in page to keys), then open `url`. */
async function signIn(page: Page, ui: 'classic' | 'next', url: string) {
  await page.goto('/_/browse');
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: proxy.url } });
  expect(login.ok()).toBe(true);
  await page.goto(url);
}

function s3(): S3Client {
  return new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: 'qa-admin-key', secretAccessKey: 'qa-admin-secret-0123456789' } });
}

test('R20-1 next Users: Delete User of a user that a second session deleted closes the dialog and drops the row', async ({ page }) => {
  const b = await second();
  const name = `gone-usr-${RUN}`;
  await signIn(page, 'next', '/_/admin/access/users?ui=next');
  await expect(page.getByRole('heading', { name: 'Users' }).first()).toBeVisible({ timeout: 30_000 });
  const made = await b.post('/_/api/admin/users', { data: { name, enabled: true, permissions: [] } });
  expect(made.ok(), await made.text()).toBe(true);
  const id = (await made.json()).id as number;
  await page.reload();
  await page.getByRole('button', { name: `${name} Menu` }).click();
  expect((await deleteUserConfirmingOpenAccess(b, id)).ok()).toBe(true);
  await page.getByRole('menuitem', { name: 'Delete User…' }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Delete User' }).click();
  await expect(page.getByText('This user no longer exists.')).toBeVisible();
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expect(page.getByRole('button', { name: `${name} Menu` })).toHaveCount(0);
  await page.screenshot({ path: test.info().outputPath('r20-1-users-next.png') });
});

test('R20-2 classic Providers: Delete of a provider that a second session deleted drops it and its mapping rules', async ({ page }) => {
  const b = await second();
  const name = `gone-idp-${RUN}`;
  const group = await b.post('/_/api/admin/groups', { data: { name: `gone-g-${RUN}`, description: '', permissions: [] } });
  expect(group.ok(), await group.text()).toBe(true);
  const idp = await b.post('/_/api/admin/ext-auth/providers', {
    data: { name, provider_type: 'oidc', enabled: false, display_name: name, client_id: 'c', client_secret: 's', issuer_url: 'https://idp.gone.invalid', scopes: 'openid email' },
  });
  expect(idp.ok(), await idp.text()).toBe(true);
  const id = (await idp.json()).id as number;
  const groupName = `gone-g-${RUN}`;
  const rule = await b.post('/_/api/admin/ext-auth/mappings', {
    data: { match_type: 'email_glob', match_field: 'email', match_value: `*@${RUN}.gone.invalid`, group_id: (await group.json()).id, provider_id: id },
  });
  expect(rule.ok(), await rule.text()).toBe(true);
  await signIn(page, 'classic', '/_/admin/access/external-auth');
  await page.getByText(name).first().click();
  await expect(page.getByText('Allowed users and group assignment')).toBeVisible();
  await expect(page.getByText(groupName).first()).toBeVisible();
  expect((await b.delete(`/_/api/admin/ext-auth/providers/${id}`, { headers: { 'If-Match': '*' } })).ok()).toBe(true);
  await page.getByRole('button', { name: /Delete/ }).first().click();
  await page.getByRole('dialog').getByRole('button', { name: 'Delete Provider' }).click();
  await expect(page.getByText('This provider no longer exists.')).toBeVisible();
  await expect(page.getByText(groupName)).toHaveCount(0);
  await expect(page.getByText('Allowed users and group assignment')).toHaveCount(0);
  await page.screenshot({ path: test.info().outputPath('r20-2-provider-classic.png') });
  await b.delete(`/_/api/admin/groups/${(await group.json()).id}`, { headers: { 'If-Match': '*' } });
});

test('R20-13 classic Upload: the folder placeholder is whole at 320 px', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await signIn(page, 'classic', '/_/browse/qa-public/');
  await page.getByRole('button', { name: /^Upload files/ }).first().click();
  const input = page.locator('#upload-destination');
  await expect(input).toBeVisible({ timeout: 30_000 });
  const fit = await input.evaluate((el: HTMLInputElement) => {
    const cs = getComputedStyle(el);
    const ctx = document.createElement('canvas').getContext('2d')!;
    ctx.font = cs.font;
    const text = ctx.measureText(el.placeholder).width;
    const room = el.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    return { text, room, scroll: document.documentElement.scrollWidth, view: window.innerWidth };
  });
  expect(fit.room, JSON.stringify(fit)).toBeGreaterThanOrEqual(fit.text);
  expect(fit.scroll).toBeLessThanOrEqual(fit.view);
  await page.screenshot({ path: test.info().outputPath('r20-13-upload-320.png') });
});

test('R20-10 classic Objects during an outage: the sidebar marks the bucket the page shows', async ({ page }) => {
  const down = `rel-${RUN}`;
  const live = `abc-${RUN}`;
  await s3().send(new CreateBucketCommand({ Bucket: live }));
  await s3().send(new CreateBucketCommand({ Bucket: down }));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.route('**/_/api/admin/buckets', async (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    const res = await route.fetch();
    const body = await res.json();
    for (const x of body.buckets) if (x.name === down) x.unavailable = 'connect refused';
    await route.fulfill({ response: res, json: body });
  });
  await page.route((u) => u.pathname === `/${down}` || u.pathname === `/${down}/`, (r) => r.fulfill({ status: 503, contentType: 'application/xml', body: '<Error><Code>ServiceUnavailable</Code></Error>' }));
  await signIn(page, 'classic', `/_/browse/${down}/`);
  const nav = page.getByRole('navigation', { name: 'Bucket list' });
  await expect(nav).toBeVisible({ timeout: 30_000 });
  await expect(nav.getByRole('button', { name: new RegExp(`^${down}`) })).toHaveAttribute('aria-current', 'true');
  await expect(nav.getByRole('button', { name: new RegExp(`^${live}`) })).not.toHaveAttribute('aria-current', 'true');
  await page.screenshot({ path: test.info().outputPath('r20-10-outage-sidebar.png') });
});

test('R20-11 classic header: no lone separator when no bucket is open', async ({ page }) => {
  const b = await second();
  const key = `NA${RUN.toUpperCase()}KEY00000`;
  const made = await b.post('/_/api/admin/users', { data: { name: `noaccess-${RUN}`, enabled: true, access_key_id: key, secret_access_key: `na-secret-${RUN}-0123456789`, permissions: [] } });
  expect(made.ok(), await made.text()).toBe(true);
  await page.goto('/_/browse');
  await page.evaluate(() => localStorage.setItem('dg-ui', 'classic'));
  await page.goto('/_/browse');
  await page.getByRole('textbox', { name: 'Access Key ID' }).fill(key);
  await page.getByRole('textbox', { name: 'Secret Access Key' }).fill(`na-secret-${RUN}-0123456789`);
  await page.getByRole('button', { name: 'Sign In' }).click();
  const crumbs = page.getByRole('navigation', { name: 'Breadcrumb' });
  await expect(crumbs).toBeVisible({ timeout: 30_000 });
  const texts = (await crumbs.locator('li').allTextContents()).map((t) => t.trim());
  expect(texts.filter((t) => t === '›' || t === '/'), JSON.stringify(texts)).toEqual([]);
  await page.screenshot({ path: test.info().outputPath('r20-11-header.png') });
});
