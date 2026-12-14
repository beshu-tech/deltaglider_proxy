/**
 * QA pass, Request Rule Tester on the new interface (?ui=next), against a real proxy (scripts/qa-e2e.sh,
 * bootstrap mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * For each case the spec sends the real S3 request and asks the tester page the same question: the page must
 * agree with the real answer (allowed, denied by a rule, needs authentication, anonymous read, a user's rules).
 * Two cases the trace does not cover: a request with no address (a real one always has one) and a signed request
 * that an allow-without-authentication rule admits (the trace's IAM answer does not apply); the page says so.
 * The anonymous user runs only plain reads and listings, a listing above a public prefix is refused, and a browser
 * form upload is checked by its own signature: real requests show each, and the page must not contradict them.
 */
import { createHmac } from 'node:crypto';
import { test, expect, request, type Page } from '@playwright/test';
import { S3Client, CreateBucketCommand, GetObjectCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const BASE = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:18600';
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

const client = (key: string, secret: string) => new S3Client({ endpoint: BASE, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: key, secretAccessKey: secret } });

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
  const r = await ctx.get(`${BASE}/${BUCKET}/${key}`);
  const status = r.status();
  await ctx.dispose();
  return status;
}

/** The HTTP status of an unsigned request. */
async function unsigned(method: string, path: string, data?: string): Promise<number> {
  const ctx = await request.newContext();
  const r = await ctx.fetch(`${BASE}${path}`, { method, data });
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
  const r = await ctx.post(`${BASE}/${bucket}`, {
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

/** Asks the tester page; returns the answer region's text. */
async function ask(page: Page, q: { key: string; sender: string; ip: string; method?: string; bucket?: string; query?: string }): Promise<string> {
  await page.getByRole('combobox', { name: 'Method' }).selectOption(q.method ?? 'GET');
  await page.getByRole('textbox', { name: 'Bucket' }).fill(q.bucket ?? BUCKET);
  await page.getByRole('textbox', { name: 'Key' }).fill(q.key);
  await page.getByRole('textbox', { name: 'Query String' }).fill(q.query ?? '');
  await page.getByRole('combobox', { name: 'Sent as' }).selectOption({ label: q.sender });
  await page.getByRole('textbox', { name: 'Client IP Address' }).fill(q.ip);
  await page.getByRole('button', { name: 'Test Request' }).click();
  const answer = page.getByRole('status', { name: 'Test answer' });
  await expect(answer.getByRole('heading', { name: 'Answer' })).toBeVisible({ timeout: 15_000 });
  return (await answer.textContent()) ?? '';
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
  const admin = await request.newContext({ baseURL: BASE, extraHTTPHeaders: { Origin: BASE } });
  expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  const rules = await admin.put('/_/api/admin/config/section/admission', {
    data: {
      blocks: [
        // A real request from this host comes from loopback.
        { name: 'qa-deny-loopback', match: { bucket: BUCKET, path_glob: 'blocked/*', source_ip_list: ['127.0.0.0/8', '::1/128'] }, action: 'deny' },
        { name: 'qa-open-read', match: { bucket: BUCKET, path_glob: 'open/*' }, action: 'allow-anonymous' },
        { name: 'qa-signed-anon', match: { bucket: BUCKET, path_glob: 'shared/*', authenticated: true }, action: 'allow-anonymous' },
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

test('the tester agrees with real requests', async ({ page }) => {
  await signIn(page);
  const cases: Array<{ name: string; real: () => Promise<number>; status: number; q: { key: string; sender: string; ip: string }; has: string[]; hasNot: string[] }> = [
    { name: 'anonymous read admitted by a rule', real: () => unsignedGet('open/a.txt'), status: 200, q: { key: 'open/a.txt', sender: 'Without a signature', ip: '127.0.0.1' }, has: ['Admitted as the anonymous user', 'qa-open-read', `may read ${BUCKET}/open/a.txt`, 'Passes'], hasNot: ['Refused'] },
    { name: 'needs authentication', real: () => unsignedGet('secret/b.txt'), status: 403, q: { key: 'secret/b.txt', sender: 'Without a signature', ip: '127.0.0.1' }, has: ['Goes on', 'Refused', '403 AccessDenied'], hasNot: ['Allowed'] },
    { name: 'denied by a rule on the address', real: () => signedGet(READER, 'blocked/d.txt'), status: 403, q: { key: 'blocked/d.txt', sender: `Signed by ${READER.name}`, ip: '127.0.0.1' }, has: ['Denied', 'qa-deny-loopback'], hasNot: ['Allowed'] },
    { name: 'a user’s rules allow it', real: () => signedGet(READER, 'secret/b.txt'), status: 200, q: { key: 'secret/b.txt', sender: `Signed by ${READER.name}`, ip: '127.0.0.1' }, has: [`Rules of ${READER.name}`, 'Allowed'], hasNot: ['Denied'] },
    { name: 'a user’s rules deny it', real: () => signedGet(NOBODY, 'secret/b.txt'), status: 403, q: { key: 'secret/b.txt', sender: `Signed by ${NOBODY.name}`, ip: '127.0.0.1' }, has: [`Rules of ${NOBODY.name}`, 'Denied', 'No rule allows it'], hasNot: ['Allowed'] },
  ];
  for (const c of cases) {
    expect(await c.real(), `${c.name}: real status`).toBe(c.status);
    const text = await ask(page, c.q);
    for (const h of c.has) expect(text, `${c.name}: page`).toContain(h);
    for (const h of c.hasNot) expect(text, `${c.name}: page`).not.toContain(h);
  }
});

test('not covered by the trace: a request with no address, and a signed request an allow rule admits; the page says so', async ({ page }) => {
  await signIn(page);
  // Real: the rule on the address refuses it. The trace with no address and no user: the rule does not match, and the page says why.
  expect(await signedGet(READER, 'blocked/d.txt')).toBe(403);
  const noIp = await ask(page, { key: 'blocked/d.txt', sender: 'With a signature (no user chosen)', ip: '' });
  expect(noIp).toContain('Goes on');
  expect(noIp).toContain('rules that name addresses did not match. A real request always has one');
  expect(noIp).not.toContain('Allowed');

  // Real: a user with no rules reads it, as the anonymous user. The trace's IAM answer says Denied; the page does not show it.
  expect(await signedGet(NOBODY, 'shared/c.txt')).toBe(200);
  const shared = await ask(page, { key: 'shared/c.txt', sender: `Signed by ${NOBODY.name}`, ip: '127.0.0.1' });
  expect(shared).toContain('Admitted as the anonymous user');
  expect(shared).toContain('Passes');
  expect(shared).toContain('runs as the anonymous user: the signer’s own rules do not apply');
  expect(shared).not.toContain(`Rules of ${NOBODY.name}`);
  expect(shared).not.toContain('No rule allows it');
});

test('the anonymous user, a public-prefix listing and a form upload: the page never contradicts the real request', async ({ page }) => {
  await signIn(page);
  const anon = { sender: 'Without a signature', ip: '127.0.0.1' };
  const cases: Array<{ name: string; real: () => Promise<number>; status: number; q: { method?: string; bucket?: string; key: string; query?: string; sender: string; ip: string }; has: string[]; hasNot: string[] }> = [
    { name: 'plain read as the anonymous user', real: () => unsigned('GET', `/${ANON_BUCKET}/x.txt`), status: 200, q: { ...anon, bucket: ANON_BUCKET, key: 'x.txt' }, has: ['Admitted as the anonymous user', 'qa-anon-bucket', 'Passes'], hasNot: ['Refused'] },
    { name: 'plain listing as the anonymous user', real: () => unsigned('GET', `/${ANON_BUCKET}?list-type=2&prefix=x`), status: 200, q: { ...anon, bucket: ANON_BUCKET, key: '', query: 'list-type=2&prefix=x' }, has: ['Admitted as the anonymous user', 'Passes'], hasNot: ['Refused'] },
    { name: 'HeadBucket as the anonymous user', real: () => unsigned('HEAD', `/${ANON_BUCKET}`), status: 403, q: { ...anon, method: 'HEAD', bucket: ANON_BUCKET, key: '' }, has: ['Admitted as the anonymous user', 'Refused', 'HeadBucket'], hasNot: ['Passes'] },
    { name: 'GetBucketLocation as the anonymous user', real: () => unsigned('GET', `/${ANON_BUCKET}?location`), status: 403, q: { ...anon, bucket: ANON_BUCKET, key: '', query: 'location' }, has: ['Admitted as the anonymous user', 'Not known', '?location'], hasNot: ['Passes'] },
    { name: 'a write as the anonymous user', real: () => unsigned('PUT', `/${ANON_BUCKET}/new.txt`, 'new body'), status: 403, q: { ...anon, method: 'PUT', bucket: ANON_BUCKET, key: 'new.txt' }, has: ['Admitted as the anonymous user', 'Refused', '403 AccessDenied'], hasNot: ['Passes'] },
    { name: 'a listing of the whole bucket above its public prefix', real: () => unsigned('GET', `/${PUBLIC_BUCKET}?list-type=2`), status: 403, q: { ...anon, bucket: PUBLIC_BUCKET, key: '', query: 'list-type=2' }, has: ['Admitted as the anonymous user', 'Depends', 'A listing above every public prefix is refused'], hasNot: ['Passes', 'also of the whole bucket, is refused'] },
    { name: 'the root listing of a bucket public as a whole', real: () => unsigned('GET', `/${WHOLE_BUCKET}?list-type=2`), status: 200, q: { ...anon, bucket: WHOLE_BUCKET, key: '', query: 'list-type=2' }, has: ['Depends', 'public as a whole has the empty prefix, so its root listing passes'], hasNot: ['Refused'] },
    { name: 'GetObjectAcl of a key under a public prefix', real: () => unsigned('GET', `/${PUBLIC_BUCKET}/pub/p.txt?acl`), status: 403, q: { ...anon, bucket: PUBLIC_BUCKET, key: 'pub/p.txt', query: 'acl' }, has: ['Not known'], hasNot: ['Depends', 'Passes'] },
    { name: 'ListObjectVersions inside a public prefix', real: () => unsigned('GET', `/${PUBLIC_BUCKET}?versions&prefix=pub/`), status: 403, q: { ...anon, bucket: PUBLIC_BUCKET, key: '', query: 'versions&prefix=pub/' }, has: ['Not known'], hasNot: ['Depends', 'Passes'] },
    // CorsLayer answers OPTIONS before admission: the deny rule on loopback never sees it.
    { name: 'OPTIONS a deny rule matches', real: () => unsigned('OPTIONS', `/${BUCKET}/blocked/d.txt`), status: 200, q: { ...anon, method: 'OPTIONS', key: 'blocked/d.txt' }, has: ['Answered before the rules', '200 and no data'], hasNot: ['Denied', 'qa-deny-loopback'] },
    { name: 'a signed form upload', real: () => formUpload(ADMIN, BUCKET, 'form/f.txt'), status: 204, q: { ...anon, method: 'POST', key: '' }, has: ['Not tested', 'browser form upload'], hasNot: ['Refused'] },
    { name: 'a signed form upload where a rule admits the anonymous user', real: () => formUpload(ADMIN, ANON_BUCKET, 'form/f.txt'), status: 204, q: { ...anon, method: 'POST', bucket: ANON_BUCKET, key: '' }, has: ['Admitted as the anonymous user', 'Not tested', 'browser form upload'], hasNot: ['Refused'] },
  ];
  for (const c of cases) {
    expect(await c.real(), `${c.name}: real status`).toBe(c.status);
    const text = await ask(page, c.q);
    for (const h of c.has) expect(text, `${c.name}: page`).toContain(h);
    for (const h of c.hasNot) expect(text, `${c.name}: page`).not.toContain(h);
  }
});
