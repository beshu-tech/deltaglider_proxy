/**
 * QA pass, Request Rule Tester on the new interface (?ui=next) under open access (scripts/qa-e2e.sh, open
 * mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * Open access passes a request before any allow-without-authentication rule makes it the anonymous user: real
 * requests the anonymous user may not run pass, and the page must say so, not "Refused". It still checks a signature
 * (the secret must be the access key), and an allow rule still filters a listing.
 */
import { test, expect, request, type Page } from '@playwright/test';
import { S3Client, CreateBucketCommand, GetObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const BASE = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:18600';
const SUFFIX = Date.now().toString(36);
const BUCKET = `qa-trace-open-${SUFFIX}`;
const TESTER = '/_/admin/diagnostics/trace?ui=next';
// Open access checks a signature with the access key as its secret.
const SIGNER = 'qa-open-signer';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

const client = (secret = SIGNER) => new S3Client({ endpoint: BASE, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: SIGNER, secretAccessKey: secret } });
// The admission section before this spec, put back after it.
let savedAdmission: unknown = {};

/** The HTTP status of an unsigned request. */
async function unsigned(method: string, path: string, data?: string): Promise<number> {
  const ctx = await request.newContext();
  const r = await ctx.fetch(`${BASE}${path}`, { method, data });
  const status = r.status();
  await ctx.dispose();
  return status;
}

/** The status and body of an unsigned GET. */
async function unsignedBody(path: string): Promise<{ status: number; body: string }> {
  const ctx = await request.newContext();
  const r = await ctx.get(`${BASE}${path}`);
  const out = { status: r.status(), body: await r.text() };
  await ctx.dispose();
  return out;
}

/** The HTTP status of a signed GET. */
async function signedGet(key: string, secret = SIGNER): Promise<number> {
  try {
    const r = await client(secret).send(new GetObjectCommand({ Bucket: BUCKET, Key: key }));
    await r.Body?.transformToString();
    return r.$metadata.httpStatusCode ?? 0;
  } catch (e) {
    return (e as { $metadata?: { httpStatusCode?: number } }).$metadata?.httpStatusCode ?? -1;
  }
}

async function signIn(page: Page) {
  await page.goto(TESTER);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Request Rule Tester' })).toBeVisible({ timeout: 30_000 });
}

/** Asks the tester page; returns the answer region's text. */
async function ask(page: Page, q: { method: string; key: string; sender: string; query?: string }): Promise<string> {
  await page.getByRole('combobox', { name: 'Method' }).selectOption(q.method);
  await page.getByRole('textbox', { name: 'Bucket' }).fill(BUCKET);
  await page.getByRole('textbox', { name: 'Key' }).fill(q.key);
  await page.getByRole('textbox', { name: 'Query String' }).fill(q.query ?? '');
  await page.getByRole('combobox', { name: 'Sent as' }).selectOption({ label: q.sender });
  await page.getByRole('textbox', { name: 'Client IP Address' }).fill('127.0.0.1');
  await page.getByRole('button', { name: 'Test Request' }).click();
  const answer = page.getByRole('status', { name: 'Test answer' });
  await expect(answer.getByRole('heading', { name: 'Answer' })).toBeVisible({ timeout: 15_000 });
  return (await answer.textContent()) ?? '';
}

test.beforeAll(async () => {
  await client().send(new CreateBucketCommand({ Bucket: BUCKET }));
  expect(await unsigned('PUT', `/${BUCKET}/shared/c.txt`, 'body of shared/c.txt')).toBe(200);
  expect(await unsigned('PUT', `/${BUCKET}/open/a.txt`, 'body of open/a.txt')).toBe(200);
  const admin = await request.newContext({ baseURL: BASE, extraHTTPHeaders: { Origin: BASE } });
  expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  savedAdmission = await (await admin.get('/_/api/admin/config/section/admission')).json();
  const rules = await admin.put('/_/api/admin/config/section/admission', {
    data: {
      blocks: [
        { name: 'qa-open-anon', match: { bucket: BUCKET, path_glob: 'open/*' }, action: 'allow-anonymous' },
        { name: 'qa-open-signed', match: { bucket: BUCKET, path_glob: 'shared/*', authenticated: true }, action: 'allow-anonymous' },
      ],
    },
  });
  expect(rules.ok(), await rules.text()).toBe(true);
  await admin.dispose();
});

test.afterAll(async () => {
  const admin = await request.newContext({ baseURL: BASE, extraHTTPHeaders: { Origin: BASE } });
  expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  const blocks = (savedAdmission as { blocks?: unknown[] }).blocks ?? [];
  const res = await admin.put('/_/api/admin/config/section/admission', { data: { blocks } });
  expect(res.ok(), await res.text()).toBe(true);
  await admin.dispose();
});

test('under open access the tester agrees with real requests', async ({ page }) => {
  await signIn(page);
  const cases: Array<{ name: string; real: () => Promise<number>; status: number; q: { method: string; key: string; sender: string }; has: string[]; hasNot: string[] }> = [
    // The anonymous user may not write; open access never makes one.
    { name: 'an unsigned write an allow rule matches', real: () => unsigned('PUT', `/${BUCKET}/open/w.txt`, 'w'), status: 200, q: { method: 'PUT', key: 'open/w.txt', sender: 'Without a signature' }, has: ['qa-open-anon', 'Goes on', 'Open access is on', 'No signature check'], hasNot: ['Refused', 'Admitted as the anonymous user'] },
    { name: 'an unsigned write no rule matches', real: () => unsigned('PUT', `/${BUCKET}/other/w.txt`, 'w'), status: 200, q: { method: 'PUT', key: 'other/w.txt', sender: 'Without a signature' }, has: ['No signature check'], hasNot: ['Refused'] },
    { name: 'a signed read an allow rule matches', real: () => signedGet('shared/c.txt'), status: 200, q: { method: 'GET', key: 'shared/c.txt', sender: 'With a signature (no user chosen)' }, has: ['qa-open-signed', 'Open access is on', 'Signature: test pair only'], hasNot: ['Refused', 'runs as the anonymous user', 'checks no signature'] },
    { name: 'a signed read with a secret that is not the access key', real: () => signedGet('shared/c.txt', 'qa-open-other-secret'), status: 403, q: { method: 'GET', key: 'shared/c.txt', sender: 'With a signature (no user chosen)' }, has: ['Signature: test pair only', 'SignatureDoesNotMatch'], hasNot: ['checks no signature'] },
  ];
  for (const c of cases) {
    expect(await c.real(), `${c.name}: real status`).toBe(c.status);
    const text = await ask(page, c.q);
    for (const h of c.has) expect(text, `${c.name}: page`).toContain(h);
    for (const h of c.hasNot) expect(text, `${c.name}: page`).not.toContain(h);
  }
});

test('under open access an allow rule still filters a listing', async ({ page }) => {
  await signIn(page);
  // qa-open-anon (open/*) admits the listing, which then shows only the keys it admits.
  const real = await unsignedBody(`/${BUCKET}?list-type=2`);
  expect(real.status).toBe(200);
  expect(real.body).toContain('<Key>open/a.txt</Key>');
  expect(real.body).not.toContain('shared/c.txt');
  const text = await ask(page, { method: 'GET', key: '', sender: 'Without a signature', query: 'list-type=2' });
  expect(text).toContain('qa-open-anon');
  expect(text).toContain('shows only the keys that an allow-without-authentication rule admits');
});
