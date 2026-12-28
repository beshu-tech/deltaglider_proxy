/**
 * QA pass, Request Rule Tester on the new interface (?ui=next) under open access (scripts/qa-e2e.sh, open
 * mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * Open access passes a request before any allow-without-authentication rule makes it the anonymous user: real
 * requests the anonymous user may not run pass, and the page shows the server's outcome (reaches the operation, or
 * cannot verify a signature), never a refusal. An allow rule still filters a listing.
 */
import { test, expect, request, type Page, proxy } from './fixtures';
import { putConfirmingOpenAccess } from './openAccess';
import { S3Client, CreateBucketCommand, GetObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const SUFFIX = Date.now().toString(36);
const BUCKET = `qa-trace-open-${SUFFIX}`;
const TESTER = '/_/admin/diagnostics/trace?ui=next';
// Open access checks a signature with the access key as its secret.
const SIGNER = 'qa-open-signer';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

const client = (secret = SIGNER) => new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: SIGNER, secretAccessKey: secret } });
// The admission section before this spec, put back after it.
let savedAdmission: unknown = {};

/** The HTTP status of an unsigned request. */
async function unsigned(method: string, path: string, data?: string): Promise<number> {
  const ctx = await request.newContext();
  const r = await ctx.fetch(`${proxy.url}${path}`, { method, data });
  const status = r.status();
  await ctx.dispose();
  return status;
}

/** The status and body of an unsigned GET. */
async function unsignedBody(path: string): Promise<{ status: number; body: string }> {
  const ctx = await request.newContext();
  const r = await ctx.get(`${proxy.url}${path}`);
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

/** The `outcome` of the server's trace answer; `status: null` means the trace cannot know the real status. */
interface Outcome { stage: string; status: number | null; reason: string }

/** Asks the tester page; returns the answer region's text and the server's `outcome` for it. */
async function ask(page: Page, q: { method: string; key: string; sender: string; query?: string }): Promise<{ text: string; outcome: Outcome }> {
  await page.getByRole('combobox', { name: 'Method' }).selectOption(q.method);
  await page.getByRole('textbox', { name: 'Bucket' }).fill(BUCKET);
  await page.getByRole('textbox', { name: 'Key' }).fill(q.key);
  await page.getByRole('textbox', { name: 'Query String' }).fill(q.query ?? '');
  await page.getByRole('combobox', { name: 'Sent as' }).selectOption({ label: q.sender });
  await page.getByRole('textbox', { name: 'Client IP Address' }).fill('127.0.0.1');
  const traced = page.waitForResponse((r) => r.url().includes('/api/admin/config/trace') && r.request().method() === 'POST');
  await page.getByRole('button', { name: 'Test Request' }).click();
  const outcome = ((await (await traced).json()) as { outcome: Outcome }).outcome;
  const answer = page.getByRole('status', { name: 'Test answer' });
  await expect(answer.getByRole('heading', { name: 'Answer' })).toBeVisible({ timeout: 15_000 });
  return { text: (await answer.textContent()) ?? '', outcome };
}

/** The trace never contradicts the real request: a status it names is the real one; `null` is "cannot know". */
function expectAgrees(name: string, real: number, outcome: Outcome) {
  expect(outcome.status === null || outcome.status === real, `${name}: trace status ${outcome.status} against the real ${real}`).toBe(true);
}

test.beforeAll(async () => {
  await client().send(new CreateBucketCommand({ Bucket: BUCKET }));
  expect(await unsigned('PUT', `/${BUCKET}/shared/c.txt`, 'body of shared/c.txt')).toBe(200);
  expect(await unsigned('PUT', `/${BUCKET}/open/a.txt`, 'body of open/a.txt')).toBe(200);
  const admin = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  savedAdmission = await (await admin.get('/_/api/admin/config/section/admission')).json();
  const rules = await putConfirmingOpenAccess(admin, '/_/api/admin/config/section/admission', {
    data: {
      blocks: [
        { name: 'qa-open-anon', match: { bucket: BUCKET, path_glob: 'open/*' }, action: 'allow-anonymous' },
      ],
    },
  });
  expect(rules.ok(), await rules.text()).toBe(true);
  await admin.dispose();
});

test.afterAll(async () => {
  const admin = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  const blocks = (savedAdmission as { blocks?: unknown[] }).blocks ?? [];
  const res = await putConfirmingOpenAccess(admin, '/_/api/admin/config/section/admission', { data: { blocks } });
  expect(res.ok(), await res.text()).toBe(true);
  await admin.dispose();
});

test('under open access the tester agrees with real requests', async ({ page }) => {
  await signIn(page);
  const cases: Array<{ name: string; real: () => Promise<number>; status: number; q: { method: string; key: string; sender: string }; has: string[]; hasNot: string[] }> = [
    // The anonymous user may not write; open access never makes one.
    { name: 'an unsigned write an allow rule matches', real: () => unsigned('PUT', `/${BUCKET}/open/w.txt`, 'w'), status: 200, q: { method: 'PUT', key: 'open/w.txt', sender: 'Without a signature' }, has: ['qa-open-anon', 'Reaches the operation', 'PutObject'], hasNot: ['Answers 4'] },
    { name: 'an unsigned write no rule matches', real: () => unsigned('PUT', `/${BUCKET}/other/w.txt`, 'w'), status: 200, q: { method: 'PUT', key: 'other/w.txt', sender: 'Without a signature' }, has: ['Reaches the operation'], hasNot: ['Answers 4'] },
    // Under open access s3s checks a signature (key = secret): the trace cannot, and says so with no status.
    { name: 'a signed read with the test pair', real: () => signedGet('shared/c.txt'), status: 200, q: { method: 'GET', key: 'shared/c.txt', sender: 'With a signature (no user chosen)' }, has: ['The test cannot verify a signature'], hasNot: ['Answers 4', 'Reaches the operation'] },
    { name: 'a signed read with a secret that is not the access key', real: () => signedGet('shared/c.txt', 'qa-open-other-secret'), status: 403, q: { method: 'GET', key: 'shared/c.txt', sender: 'With a signature (no user chosen)' }, has: ['The test cannot verify a signature'], hasNot: ['Answers 2', 'Reaches the operation'] },
  ];
  for (const c of cases) {
    const real = await c.real();
    expect(real, `${c.name}: real status`).toBe(c.status);
    const { text, outcome } = await ask(page, c.q);
    expectAgrees(c.name, real, outcome);
    // Under open access the trace never names a status: the page says "cannot know" instead of a refusal.
    expect(outcome.status, `${c.name}: trace status`).toBeNull();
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
  const { text, outcome } = await ask(page, { method: 'GET', key: '', sender: 'Without a signature', query: 'list-type=2' });
  expectAgrees('listing', real.status, outcome);
  expect(text).toContain('qa-open-anon');
  expect(text).toContain('shows only the keys that an allow-without-authentication rule admits');
});
