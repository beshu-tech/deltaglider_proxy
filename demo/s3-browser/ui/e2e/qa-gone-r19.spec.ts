/**
 * QA pass, an item that another session deleted (UX hunt r19), against a real proxy (scripts/qa-e2e.sh, bootstrap mode).
 * The page loads its list, a second session deletes the item, and the first session acts on the stale row: both
 * interfaces say "This <item> no longer exists.", close the dialog, drop the row, and show no server or backend text.
 * Nightly; it skips itself without QA_REGRESSION=1.
 */
import type { APIRequestContext } from '@playwright/test';
import { test, expect, request, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand, DeleteBucketCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const RUN = Date.now().toString(36);
const NEXT = '?ui=next';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

const opened: APIRequestContext[] = [];

/** The second session: its own cookie jar, signed in with the admin password; it signs out after the test. */
async function second(): Promise<APIRequestContext> {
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

async function signIn(page: Page, ui: 'classic' | 'next', url: string) {
  await page.goto('/_/browse');
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

/** Nothing of the server or of a backend reaches the page. */
async function noRawText(page: Page) {
  await expect(page.locator('body')).not.toContainText(/Not found:|No such session|The specified bucket|request-id|NoSuchBucket|Auth provider ID/);
}

// First: the proxy holds no other browser session yet, so the one of the second client is the only other one.
test('classic: Sign Out of a session that ended in the meantime', async ({ page }) => {
  const b = await second();
  await signIn(page, 'classic', '/_/admin/access/sessions');
  await expect(page.getByText(/^\d+ live sessions?/)).toBeVisible({ timeout: 30_000 });
  const others = page.getByRole('button', { name: /Sign out 1 other|Sign out all 1/ });
  await expect(others).toBeVisible();
  expect((await b.post('/_/api/admin/logout')).ok()).toBe(true);
  await others.click();
  await page.getByRole('dialog').getByRole('button', { name: 'Sign out' }).click();
  // A bulk sign-out counts a session that ended elsewhere as signed out.
  await expect(page.getByText('The session is signed out.')).toBeVisible();
  await noRawText(page);
  await page.screenshot({ path: test.info().outputPath('gone-session-classic.png') });
});

test('next: Delete Provider of a provider that a second session deleted', async ({ page }) => {
  const b = await second();
  const name = `gone-idp-${RUN}`;
  const made = await b.post('/_/api/admin/ext-auth/providers', {
    data: { name, provider_type: 'oidc', enabled: false, display_name: name, client_id: 'c', client_secret: 's', issuer_url: 'https://idp.gone.invalid', scopes: 'openid email' },
  });
  expect(made.ok(), await made.text()).toBe(true);
  const id = (await made.json()).id as number;
  await signIn(page, 'next', `/_/admin/access/external-auth${NEXT}`);
  await page.getByRole('button', { name: `${name} Menu` }).click();
  expect((await b.delete(`/_/api/admin/ext-auth/providers/${id}`, { headers: { 'If-Match': '*' } })).ok()).toBe(true);
  await page.getByRole('menuitem', { name: 'Delete Provider…' }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Delete Provider' }).click();
  await expect(page.getByText('This provider no longer exists.')).toBeVisible();
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expect(page.getByRole('button', { name: `${name} Menu` })).toHaveCount(0);
  await noRawText(page);
  await page.screenshot({ path: test.info().outputPath('gone-provider-next.png') });
});

test('next: Sign Out of a session that ended in the meantime', async ({ page }) => {
  const b = await second();
  await signIn(page, 'next', `/_/admin/access/sessions${NEXT}`);
  // Earlier tests left their browser sessions: the button of the second session is found by its id.
  const mine = ((await (await b.get('/_/api/admin/sessions')).json()).sessions as Array<{ id: string; current: boolean }>).find((x) => x.current);
  const out = page.getByRole('button', { name: `Sign Out… Session ${mine!.id.slice(0, 6)}` });
  await expect(out).toHaveCount(1);
  expect((await b.post('/_/api/admin/logout')).ok()).toBe(true);
  await out.click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Sign Out' }).click();
  await expect(page.getByText('This session no longer exists.')).toBeVisible();
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expect(out).toHaveCount(0);
  await noRawText(page);
  await page.screenshot({ path: test.info().outputPath('gone-session-next.png') });
});

test('classic: Delete bucket of a bucket that a second client deleted', async ({ page }) => {
  const bucket = `gone-${RUN}`;
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: 'qa-admin-key', secretAccessKey: 'qa-admin-secret-0123456789' } });
  await s3.send(new CreateBucketCommand({ Bucket: bucket }));
  await signIn(page, 'classic', `/_/browse/${bucket}/`);
  const actions = page.getByRole('button', { name: `Actions for bucket ${bucket}` });
  await actions.click();
  await s3.send(new DeleteBucketCommand({ Bucket: bucket }));
  await page.getByText(/Delete bucket/).click();
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(page.getByText('This bucket no longer exists.')).toBeVisible();
  await expect(actions).toHaveCount(0);
  await noRawText(page);
  await expect(page.locator('body')).not.toContainText('Failed to delete bucket');
  await page.screenshot({ path: test.info().outputPath('gone-bucket-classic.png') });
});

test('next: Delete Group of a group that a second session deleted', async ({ page }) => {
  const b = await second();
  const name = `gone-grp-${RUN}`;
  const made = await b.post('/_/api/admin/groups', { data: { name, description: '', permissions: [] } });
  expect(made.ok(), await made.text()).toBe(true);
  const id = (await made.json()).id as number;
  await signIn(page, 'next', `/_/admin/access/groups${NEXT}`);
  await page.getByRole('button', { name: `${name} Menu` }).click();
  expect((await b.delete(`/_/api/admin/groups/${id}`, { headers: { 'If-Match': '*' } })).ok()).toBe(true);
  await page.getByRole('menuitem', { name: 'Delete Group…' }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Delete Group' }).click();
  await expect(page.getByText('This group no longer exists.')).toBeVisible();
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expect(page.getByRole('link', { name })).toHaveCount(0);
  await noRawText(page);
  await page.screenshot({ path: test.info().outputPath('gone-group-next.png') });
});
