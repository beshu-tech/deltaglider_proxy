/**
 * QA pass, Request Rule Tester on the new interface (?ui=next), against a real proxy (scripts/qa-e2e.sh,
 * bootstrap mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * For each case the spec sends the real S3 request and asks the tester page the same question: the page must
 * agree with the real answer: the page shows the server's `outcome` (stage, status, reason), and its status must
 * equal the real status. `status: null` means the trace cannot know (the request reaches the operation, or it
 * carries a signature the trace cannot verify); the page says so and never guesses.
 */
import { createHmac } from 'node:crypto';
import { test, expect, request, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand, GetObjectCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SUFFIX = Date.now().toString(36);
const BUCKET = `qa-trace-${SUFFIX}`;
// A rule admits every request on it without authentication.
const ANON_BUCKET = `qa-trace2-${SUFFIX}`;
const PUBLIC_BUCKET = process.env.QA_PUBLIC_BUCKET ?? 'qa-public';
// `public: true`: the whole bucket is one public prefix, the empty one.
const WHOLE_BUCKET = `qa-trace3-${SUFFIX}`;
const TESTER = '/_/admin/diagnostics/trace?ui=next';
const READER = { name: `qa-tr-reader-${SUFFIX}`, key: `AKQATRREAD${SUFFIX}`.toUpperCase(), secret: 'qa-trace-reader-secret-0123456789' };
// Signs in to the admin interface: once an IAM user exists, the password no longer does.
const ADMIN = { name: `qa-tr-admin-${SUFFIX}`, key: `AKQATRADMN${SUFFIX}`.toUpperCase(), secret: 'qa-trace-admin-secret-0123456789' };
const NOBODY = { name: `qa-tr-nobody-${SUFFIX}`, key: `AKQATRNONE${SUFFIX}`.toUpperCase(), secret: 'qa-trace-nobody-secret-0123456789' };

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

// The admission section before this spec, put back after it.
let savedAdmission: unknown = {};

const client = (key: string, secret: string) => new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: key, secretAccessKey: secret } });

/** The HTTP status of a signed GET. */
async function signedGet(who: { key: string; secret: string }, key: string): Promise<number> {
  try {
    const r = await client(who.key, who.secret).send(new GetObjectCommand({ Bucket: BUCKET, Key: key }));
    await r.Body?.transformToString();
    return r.$metadata.httpStatusCode ?? 0;
  } catch (e) {
    return (e as { $metadata?: { httpStatusCode?: number } }).$metadata?.httpStatusCode ?? -1;
  }
}

/** The HTTP status of an unsigned GET. */
async function unsignedGet(key: string): Promise<number> {
  const ctx = await request.newContext();
  const r = await ctx.get(`${proxy.url}/${BUCKET}/${key}`);
  const status = r.status();
  await ctx.dispose();
  return status;
}

/** The HTTP status of an unsigned request. */
async function unsigned(method: string, path: string, data?: string): Promise<number> {
  const ctx = await request.newContext();
  const r = await ctx.fetch(`${proxy.url}${path}`, { method, data });
  const status = r.status();
  await ctx.dispose();
  return status;
}

const hmac = (key: Buffer | string, data: string) => createHmac('sha256', key).update(data).digest();

/** The HTTP status of a browser form upload, signed with a SigV4 POST policy for one key. */
async function formUpload(who: { key: string; secret: string }, bucket: string, key: string): Promise<number> {
  const amzDate = new Date().toISOString().replace(/[-:]/g, '').replace(/\.\d{3}/, '');
  const day = amzDate.slice(0, 8);
  const credential = `${who.key}/${day}/us-east-1/s3/aws4_request`;
  const policy = Buffer.from(JSON.stringify({
    expiration: new Date(Date.now() + 600_000).toISOString(),
    conditions: [{ bucket }, { key }, { 'x-amz-algorithm': 'AWS4-HMAC-SHA256' }, { 'x-amz-credential': credential }, { 'x-amz-date': amzDate }],
  })).toString('base64');
  const signingKey = hmac(hmac(hmac(hmac(`AWS4${who.secret}`, day), 'us-east-1'), 's3'), 'aws4_request');
  const ctx = await request.newContext();
  const r = await ctx.post(`${proxy.url}/${bucket}`, {
    multipart: {
      key,
      'x-amz-algorithm': 'AWS4-HMAC-SHA256',
      'x-amz-credential': credential,
      'x-amz-date': amzDate,
      policy,
      'x-amz-signature': hmac(signingKey, policy).toString('hex'),
      file: { name: 'f.txt', mimeType: 'text/plain', buffer: Buffer.from('form body') },
    },
  });
  const status = r.status();
  await ctx.dispose();
  return status;
}

async function signIn(page: Page) {
  await page.goto(TESTER);
  await page.getByLabel('Access key ID', { exact: true }).fill(ADMIN.key);
  await page.getByLabel('Secret access key', { exact: true }).fill(ADMIN.secret);
  await page.getByRole('button', { name: /^Sign in$/i }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Request Rule Tester' })).toBeVisible({ timeout: 30_000 });
}

/** The `outcome` of the server's trace answer; `status: null` means the trace cannot know the real status. */
interface Outcome { stage: string; status: number | null; reason: string }

/** Asks the tester page; returns the answer region's text and the server's `outcome` for it. */
async function ask(page: Page, q: { key: string; sender: string; ip: string; method?: string; bucket?: string; query?: string }): Promise<{ text: string; outcome: Outcome }> {
  await page.getByRole('combobox', { name: 'Method' }).selectOption(q.method ?? 'GET');
  await page.getByRole('textbox', { name: 'Bucket' }).fill(q.bucket ?? BUCKET);
  await page.getByRole('textbox', { name: 'Key' }).fill(q.key);
  await page.getByRole('textbox', { name: 'Query String' }).fill(q.query ?? '');
  await page.getByRole('combobox', { name: 'Sent as' }).selectOption({ label: q.sender });
  await page.getByRole('textbox', { name: 'Client IP Address' }).fill(q.ip);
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
  // Objects first: once an IAM user exists, the bootstrap key no longer signs S3 requests.
  const boot = client(ACCESS_KEY, SECRET_KEY);
  await boot.send(new CreateBucketCommand({ Bucket: BUCKET }));
  for (const key of ['open/a.txt', 'secret/b.txt', 'shared/c.txt', 'blocked/d.txt']) await boot.send(new PutObjectCommand({ Bucket: BUCKET, Key: key, Body: `body of ${key}` }));
  await boot.send(new CreateBucketCommand({ Bucket: ANON_BUCKET }));
  await boot.send(new PutObjectCommand({ Bucket: ANON_BUCKET, Key: 'x.txt', Body: 'body of x.txt' }));
  await boot.send(new CreateBucketCommand({ Bucket: PUBLIC_BUCKET })).catch((e: { name?: string }) => {
    if (e.name !== 'BucketAlreadyOwnedByYou' && e.name !== 'BucketAlreadyExists') throw e;
  });
  await boot.send(new PutObjectCommand({ Bucket: PUBLIC_BUCKET, Key: 'pub/p.txt', Body: 'public body' }));
  await boot.send(new CreateBucketCommand({ Bucket: WHOLE_BUCKET }));
  await boot.send(new PutObjectCommand({ Bucket: WHOLE_BUCKET, Key: 'w.txt', Body: 'whole body' }));
  const admin = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  savedAdmission = await (await admin.get('/_/api/admin/config/section/admission')).json();
  const rules = await admin.put('/_/api/admin/config/section/admission', {
    data: {
      blocks: [
        // A real request from this host comes from loopback.
        { name: 'qa-deny-loopback', match: { bucket: BUCKET, path_glob: 'blocked/*', source_ip_list: ['127.0.0.0/8', '::1/128'] }, action: 'deny' },
        { name: 'qa-open-read', match: { bucket: BUCKET, path_glob: 'open/*' }, action: 'allow-anonymous' },
        { name: 'qa-anon-bucket', match: { bucket: ANON_BUCKET }, action: 'allow-anonymous' },
      ],
    },
  });
  expect(rules.ok(), await rules.text()).toBe(true);
  const whole = await admin.put('/_/api/admin/config/section/storage', { data: { buckets: { [WHOLE_BUCKET]: { public: true } } } });
  expect(whole.ok(), await whole.text()).toBe(true);
  for (const u of [
    { ...READER, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: [`${BUCKET}/*`] }] },
    { ...NOBODY, permissions: [] },
    { ...ADMIN, permissions: [{ id: 0, effect: 'Allow', actions: ['*'], resources: ['*'] }] },
  ]) {
    const res = await admin.post('/_/api/admin/users', { data: { name: u.name, enabled: true, access_key_id: u.key, secret_access_key: u.secret, permissions: u.permissions } });
    expect(res.ok(), await res.text()).toBe(true);
  }
  await admin.dispose();
  // The users sign once the IAM index is rebuilt.
  await expect.poll(() => signedGet(READER, 'secret/b.txt'), { timeout: 30_000 }).toBe(200);
});

// Puts back what the spec changed outside its own buckets, also after a failed test: the admission
// rules, the public policy of its bucket and its three users. Every step runs; the failures are reported at the end.
test.afterAll(async () => {
  const failures: string[] = [];
  const step = async (what: string, run: () => Promise<{ ok(): boolean; text(): Promise<string> }>) => {
    try {
      const res = await run();
      if (!res.ok()) failures.push(`${what}: ${await res.text()}`);
    } catch (e) {
      failures.push(`${what}: ${(e as Error).message}`);
    }
  };
  const admin = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  // Once a user exists the password no longer signs in: the admin user of the spec does.
  const asUser = await admin.post('/_/api/admin/login-as', { data: { access_key_id: ADMIN.key, secret_access_key: ADMIN.secret } });
  if (!asUser.ok()) await step('sign in with the password', () => admin.post('/_/api/admin/login', { data: { password: PASSWORD } }));
  const blocks = (savedAdmission as { blocks?: unknown[] }).blocks ?? [];
  await step('put back the admission rules', () => admin.put('/_/api/admin/config/section/admission', { data: { blocks } }));
  await step('remove the public policy of the bucket', () => admin.put('/_/api/admin/config/section/storage', { data: { buckets: { [WHOLE_BUCKET]: null } } }));
  const listed = await admin.get('/_/api/admin/users');
  const users = listed.ok() ? ((await listed.json()) as Array<{ id: number; name: string }>) : [];
  if (!listed.ok()) failures.push(`list the users: ${await listed.text()}`);
  // The admin user goes last: the session of the spec is its own.
  for (const who of [READER, NOBODY, ADMIN]) {
    const user = users.find((u) => u.name === who.name);
    if (user) await step(`delete user ${who.name}`, () => admin.delete(`/_/api/admin/users/${user.id}`));
  }
  // The state itself: with no user left the password signs in again, and the sections read as they did.
  await step('sign in with the password again', () => admin.post('/_/api/admin/login', { data: { password: PASSWORD } }));
  const names = [READER, NOBODY, ADMIN].map((u) => u.name);
  const left = await admin.get('/_/api/admin/users');
  if (left.ok() && ((await left.json()) as Array<{ name: string }>).some((u) => names.includes(u.name))) failures.push('a user of the spec is still there');
  const admission = await admin.get('/_/api/admin/config/section/admission');
  if (!admission.ok() || JSON.stringify(((await admission.json()) as { blocks?: unknown[] }).blocks ?? []) !== JSON.stringify(blocks)) failures.push('the admission rules are not the saved ones');
  const storage = await admin.get('/_/api/admin/config/section/storage');
  if (!storage.ok() || WHOLE_BUCKET in (((await storage.json()) as { buckets?: Record<string, unknown> }).buckets ?? {})) failures.push('the bucket policy is still there');
  await admin.dispose();
  expect(failures, 'the spec put back what it changed').toEqual([]);
});

test('the tester agrees with real requests', async ({ page }) => {
  await signIn(page);
  const cases: Array<{ name: string; real: () => Promise<number>; status: number; q: { key: string; sender: string; ip: string }; has: string[]; hasNot: string[] }> = [
    { name: 'anonymous read admitted by a rule', real: () => unsignedGet('open/a.txt'), status: 200, q: { key: 'open/a.txt', sender: 'Without a signature', ip: '127.0.0.1' }, has: ['qa-open-read', `may read ${BUCKET}/open/a.txt`, 'Reaches the operation', 'GetObject'], hasNot: ['Answers 4'] },
    { name: 'needs authentication', real: () => unsignedGet('secret/b.txt'), status: 403, q: { key: 'secret/b.txt', sender: 'Without a signature', ip: '127.0.0.1' }, has: ['Goes on', 'Answers 403', 'AccessDenied'], hasNot: ['Reaches the operation'] },
    { name: 'denied by a rule on the address', real: () => signedGet(READER, 'blocked/d.txt'), status: 403, q: { key: 'blocked/d.txt', sender: `Signed by ${READER.name}`, ip: '127.0.0.1' }, has: ['Denied', 'qa-deny-loopback', 'Answers 403'], hasNot: ['Reaches the operation'] },
    { name: 'a user’s rules allow it', real: () => signedGet(READER, 'secret/b.txt'), status: 200, q: { key: 'secret/b.txt', sender: `Signed by ${READER.name}`, ip: '127.0.0.1' }, has: [`Rules of ${READER.name}`, 'Allowed', 'Reaches the operation'], hasNot: ['Denied', 'Answers 4'] },
    { name: 'a user’s rules deny it', real: () => signedGet(NOBODY, 'secret/b.txt'), status: 403, q: { key: 'secret/b.txt', sender: `Signed by ${NOBODY.name}`, ip: '127.0.0.1' }, has: [`Rules of ${NOBODY.name}`, 'Denied', 'No rule allows it', 'Answers 403'], hasNot: ['Reaches the operation'] },
  ];
  for (const c of cases) {
    const real = await c.real();
    expect(real, `${c.name}: real status`).toBe(c.status);
    const { text, outcome } = await ask(page, c.q);
    expectAgrees(c.name, real, outcome);
    for (const h of c.has) expect(text, `${c.name}: page`).toContain(h);
    for (const h of c.hasNot) expect(text, `${c.name}: page`).not.toContain(h);
  }
});

test('a signature of a key no user has: the trace answers as the live path does', async ({ page }) => {
  await signIn(page);
  // The page sends an Authorization header for an access key no user has.
  const real = await signedGet({ key: 'AKQAUNKNOWN0000000', secret: 'qa-unknown-secret-0123456789' }, 'secret/b.txt');
  expect(real).toBe(403);
  const { text, outcome } = await ask(page, { key: 'secret/b.txt', sender: 'With a signature (no user chosen)', ip: '127.0.0.1' });
  expect(outcome.status, 'the trace names the status here').toBe(403);
  expectAgrees('unknown access key', real, outcome);
  expect(text).toContain('Answers 403');
  expect(text).toContain('the access key check');
});

test('the anonymous user, a public-prefix listing and a form upload: the page shows the real status, or says it cannot know', async ({ page }) => {
  await signIn(page);
  const anon = { sender: 'Without a signature', ip: '127.0.0.1' };
  const refused = (name: string, real: () => Promise<number>, q: { method?: string; bucket?: string; key: string; query?: string }, has: string[] = []) => ({ name, real, status: 403, q: { ...anon, ...q }, has: ['Answers 403', ...has], hasNot: ['Reaches the operation'] });
  const cases: Array<{ name: string; real: () => Promise<number>; status: number; q: { method?: string; bucket?: string; key: string; query?: string; sender: string; ip: string }; has: string[]; hasNot: string[] }> = [
    { name: 'plain read as the anonymous user', real: () => unsigned('GET', `/${ANON_BUCKET}/x.txt`), status: 200, q: { ...anon, bucket: ANON_BUCKET, key: 'x.txt' }, has: ['qa-anon-bucket', 'Reaches the operation', 'GetObject'], hasNot: ['Answers 4'] },
    { name: 'plain listing as the anonymous user', real: () => unsigned('GET', `/${ANON_BUCKET}?list-type=2&prefix=x`), status: 200, q: { ...anon, bucket: ANON_BUCKET, key: '', query: 'list-type=2&prefix=x' }, has: ['Reaches the operation', 'ListObjectsV2'], hasNot: ['Answers 4'] },
    refused('HeadBucket as the anonymous user', () => unsigned('HEAD', `/${ANON_BUCKET}`), { method: 'HEAD', bucket: ANON_BUCKET, key: '' }, ['the anonymous access limit']),
    refused('GetBucketLocation as the anonymous user', () => unsigned('GET', `/${ANON_BUCKET}?location`), { bucket: ANON_BUCKET, key: '', query: 'location' }),
    refused('a write as the anonymous user', () => unsigned('PUT', `/${ANON_BUCKET}/new.txt`, 'new body'), { method: 'PUT', bucket: ANON_BUCKET, key: 'new.txt' }),
    refused('a listing of the whole bucket above its public prefix', () => unsigned('GET', `/${PUBLIC_BUCKET}?list-type=2`), { bucket: PUBLIC_BUCKET, key: '', query: 'list-type=2' }),
    { name: 'the root listing of a bucket public as a whole', real: () => unsigned('GET', `/${WHOLE_BUCKET}?list-type=2`), status: 200, q: { ...anon, bucket: WHOLE_BUCKET, key: '', query: 'list-type=2' }, has: ['Reaches the operation'], hasNot: ['Answers 4'] },
    refused('GetObjectAcl of a key under a public prefix', () => unsigned('GET', `/${PUBLIC_BUCKET}/pub/p.txt?acl`), { bucket: PUBLIC_BUCKET, key: 'pub/p.txt', query: 'acl' }),
    refused('ListObjectVersions inside a public prefix', () => unsigned('GET', `/${PUBLIC_BUCKET}?versions&prefix=pub/`), { bucket: PUBLIC_BUCKET, key: '', query: 'versions&prefix=pub/' }),
    // CorsLayer answers OPTIONS before admission: the deny rule on loopback never sees it.
    { name: 'OPTIONS a deny rule matches', real: () => unsigned('OPTIONS', `/${BUCKET}/blocked/d.txt`), status: 200, q: { ...anon, method: 'OPTIONS', key: 'blocked/d.txt' }, has: ['Answers 200', 'preflight (CORS)'], hasNot: ['Answers 403'] },
  ];
  for (const c of cases) {
    const real = await c.real();
    expect(real, `${c.name}: real status`).toBe(c.status);
    const { text, outcome } = await ask(page, c.q);
    expectAgrees(c.name, real, outcome);
    for (const h of c.has) expect(text, `${c.name}: page`).toContain(h);
    for (const h of c.hasNot) expect(text, `${c.name}: page`).not.toContain(h);
  }
});

test('a browser form upload: the page names the form handler, and asks for the form key', async ({ page }) => {
  await signIn(page);
  expect(await formUpload(ADMIN, BUCKET, 'form/f.txt')).toBe(204);
  await page.getByRole('combobox', { name: 'Method' }).selectOption('POST');
  await page.getByRole('textbox', { name: 'Bucket' }).fill(BUCKET);
  await page.getByRole('textbox', { name: 'Form Key' }).fill('form/f.txt');
  await page.getByRole('combobox', { name: 'Sent as' }).selectOption({ label: `Signed by ${ADMIN.name}` });
  await page.getByRole('textbox', { name: 'Client IP Address' }).fill('127.0.0.1');
  await page.getByRole('button', { name: 'Test Request' }).click();
  const answer = page.getByRole('status', { name: 'Test answer' });
  await expect(answer.getByRole('heading', { name: 'Answer' })).toBeVisible({ timeout: 15_000 });
  const text = (await answer.textContent()) ?? '';
  expect(text).toContain('Reaches the operation');
  expect(text).toContain('PostObject');
  expect(text).not.toContain('Answers 4');
});
