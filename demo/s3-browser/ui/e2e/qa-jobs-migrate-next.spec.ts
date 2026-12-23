/**
 * QA jobs pass, Migrate Bucket on the new interface (?ui=next), against a real
 * proxy with two filesystem backends (scripts/qa-e2e.sh starts it in qa-jobs
 * mode). Nightly, like the other qa-* specs: it skips itself without QA_REGRESSION=1.
 *
 * 1. A migrate from the bucket page sends the classic request; afterwards every
 *    object reads back byte-identical from the target backend.
 * 2. A migrate that the server refuses (a destination that holds the safety
 *    copy) shows the refusal in the dialog and changes nothing.
 * 3. A stop before the switch-over leaves the bucket where it was, bytes intact, and no copy on the target.
 * 4. A move from an encrypting backend to a plaintext one needs the acknowledgement and sends
 *    the downgrade confirmation; the copies on the target are plaintext.
 */
import { createHash, randomBytes } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, type Dirent } from 'node:fs';
import { join } from 'node:path';
import { test, expect, request, type Page, proxy, lazy } from './fixtures';
import { S3Client, CreateBucketCommand, GetObjectCommand, ListObjectsV2Command, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SOURCE = 'local-disk';
const TARGET = process.env.QA_MIGRATE_TARGET ?? 'qa-target';
const RUN = Date.now().toString(36);

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 15_000 });

const s3 = lazy(() => new S3Client({
  endpoint: proxy.url,
  region: 'us-east-1',
  forcePathStyle: true,
  credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY },
}));

const sha = (b: Uint8Array) => createHash('sha256').update(b).digest('hex');

/** Mixed content: text, random binary, an empty object, nested keys and a near-identical pair (delta candidates). */
function corpus(): Record<string, Buffer> {
  const base = randomBytes(256 * 1024);
  const variant = Buffer.from(base);
  variant.write('changed', 1000);
  const out: Record<string, Buffer> = {
    'empty.txt': Buffer.alloc(0),
    'release-1.0.zip': base,
    'release-1.1.zip': variant,
    'deep/a/b/c.json': Buffer.from(JSON.stringify({ hello: 'world', n: 42 })),
    'name with spaces.txt': Buffer.from('spaces\n'),
  };
  for (let i = 0; i < 40; i++) out[`text/note-${i}.txt`] = Buffer.from(`note ${i}\n`.repeat(i + 1));
  for (let i = 0; i < 10; i++) out[`bin/blob-${i}.dat`] = randomBytes(1024 * (i + 1));
  return out;
}

async function put(bucket: string, objects: Record<string, Buffer>, concurrency = 16) {
  await s3.send(new CreateBucketCommand({ Bucket: bucket }));
  const keys = Object.keys(objects);
  let next = 0;
  const worker = async () => {
    while (next < keys.length) {
      const key = keys[next++];
      await s3.send(new PutObjectCommand({ Bucket: bucket, Key: key, Body: objects[key] }));
    }
  };
  await Promise.all(Array.from({ length: concurrency }, worker));
}

/** Every key and the sha256 of its bytes, as S3 serves them now. */
async function snapshot(bucket: string): Promise<Record<string, string>> {
  const keys: string[] = [];
  let token: string | undefined;
  do {
    const out = await s3.send(new ListObjectsV2Command({ Bucket: bucket, ContinuationToken: token }));
    keys.push(...(out.Contents ?? []).map((o) => o.Key!));
    token = out.IsTruncated ? out.NextContinuationToken : undefined;
  } while (token);
  const result: Record<string, string> = {};
  let next = 0;
  const worker = async () => {
    while (next < keys.length) {
      const key = keys[next++];
      const out = await s3.send(new GetObjectCommand({ Bucket: bucket, Key: key }));
      result[key] = sha(await out.Body!.transformToByteArray());
    }
  };
  await Promise.all(Array.from({ length: 16 }, worker));
  return result;
}

interface JobLite { id: string; kind: string; name: string; status: string; phase?: string | null }

async function migrateJobs(page: Page, bucket: string): Promise<JobLite[]> {
  const res = await page.request.get('/_/api/admin/jobs');
  expect(res.ok()).toBe(true);
  return ((await res.json()) as { jobs: JobLite[] }).jobs.filter((j) => j.kind === 'migrate' && j.name === bucket);
}

/** Turning encryption on queues a re-encrypt of every bucket of the backend (the 2000 objects of the stop test too). The job lane runs one such job at a time, in order, so a migrate waits for them. */
async function reencryptsIdle(page: Page) {
  await expect
    .poll(
      async () => {
        const res = await page.request.get('/_/api/admin/jobs');
        return ((await res.json()) as { jobs: JobLite[] }).jobs.filter((j) => j.kind === 'reencrypt' && ['queued', 'running'].includes(j.status)).length;
      },
      { timeout: 240_000, intervals: [500] },
    )
    .toBe(0);
}

/** Every file of `bucket` in the data dir of the target backend (none when the dir is absent). */
function targetFiles(bucket: string): string[] {
  const dir = join(proxy.targetDir, bucket);
  if (!existsSync(dir)) return [];
  return (readdirSync(dir, { recursive: true, withFileTypes: true }) as Dirent[]).filter((e) => e.isFile()).map((e) => join(e.parentPath, e.name));
}

async function backendOf(page: Page, bucket: string): Promise<string | null | undefined> {
  const body = (await (await page.request.get('/_/api/admin/buckets')).json()) as { buckets: { name: string; backend_name?: string | null }[] };
  return body.buckets.find((b) => b.name === bucket)?.backend_name;
}

async function openBucket(page: Page, bucket: string) {
  // The session cookie lands in the page's context.
  const login = await page.request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: proxy.url } });
  expect(login.ok(), await login.text()).toBe(true);
  await page.goto(`/_/admin/storage/buckets/${bucket}?ui=next`);
  await expect(page.getByRole('heading', { level: 1, name: bucket })).toBeVisible({ timeout: 30_000 });
}

/** Opens Migrate Bucket, picks `target`, presses Migrate Bucket; returns the one POST it sent. */
async function startMigrate(page: Page, bucket: string, target: string, ack = false) {
  const open = page.getByRole('button', { name: 'Migrate Bucket…' });
  await expect(open).toBeEnabled({ timeout: 30_000 });
  await open.click();
  const dialog = page.getByRole('dialog', { name: `Migrate Bucket ${bucket}` });
  await dialog.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: new RegExp(`^${target}\\b`) }) }).click();
  const posts: { body: unknown; headers: Record<string, string> }[] = [];
  page.on('request', (r) => {
    if (r.method() === 'POST' && new URL(r.url()).pathname === '/_/api/admin/jobs') posts.push({ body: r.postDataJSON(), headers: r.headers() });
  });
  if (ack) {
    // A move to plaintext: nothing is sent before the acknowledgement.
    await expect(dialog.getByRole('button', { name: 'Migrate Bucket' })).toBeDisabled();
    await dialog.locator('label.kit-row').filter({ has: page.getByRole('checkbox', { name: new RegExp(`copies on ${target} are stored unencrypted`) }) }).click();
  }
  const sent = page.waitForResponse((r) => r.request().method() === 'POST' && new URL(r.url()).pathname === '/_/api/admin/jobs');
  await dialog.getByRole('button', { name: 'Migrate Bucket' }).click();
  const response = await sent;
  return { dialog, response, posts };
}

test('Migrate Bucket: the classic request; every object byte-identical on the target', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const bucket = `qa-mn-${RUN}`;
  const objects = corpus();
  await put(bucket, objects);
  const expected = Object.fromEntries(Object.entries(objects).map(([k, v]) => [k, sha(v)]));
  expect(await snapshot(bucket)).toEqual(expected);

  await openBucket(page, bucket);
  const { response, posts } = await startMigrate(page, bucket, TARGET);
  expect(response.status(), await response.text()).toBeLessThan(300);
  // The classic modal's request for a plain move: no confirm header.
  expect(posts).toHaveLength(1);
  expect(posts[0].body).toEqual({ kind: 'migrate', params: { bucket, target_backend: TARGET, delete_source: false, target: 'empty' } });
  expect(Object.keys(posts[0].headers).filter((h) => h.startsWith('x-dgp-'))).toEqual([]);
  await expect(page.getByText(`Migration of ${bucket} to ${TARGET} started`)).toBeVisible();

  await expect.poll(async () => (await migrateJobs(page, bucket))[0]?.status, { timeout: 90_000, intervals: [500] }).toBe('completed');
  expect(await backendOf(page, bucket)).toBe(TARGET);
  expect(await snapshot(bucket)).toEqual(expected);
  // The page follows the server: the new backend, and Migrate offered again.
  await expect(page.locator('.kit-row').filter({ hasText: 'Backend' }).filter({ hasText: TARGET }).first()).toBeVisible({ timeout: 15_000 });
  await expect(page.getByRole('button', { name: 'Migrate Bucket…' })).toBeEnabled({ timeout: 15_000 });

  // 2. Back to the source: it still holds the safety copy, so the server refuses (409) and nothing changes.
  const before = await snapshot(bucket);
  const refused = await startMigrate(page, bucket, SOURCE);
  expect(refused.response.status()).toBe(409);
  await expect(refused.dialog.getByText(/^The migration did not start\./)).toBeVisible();
  await expect(refused.dialog.getByRole('alert')).toContainText('To go on, turn on “Make the destination an exact mirror of the source” in Options');
  await expect(refused.dialog).toBeVisible();
  expect(refused.posts).toHaveLength(1);
  await refused.dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(refused.dialog).toBeHidden();
  expect(await migrateJobs(page, bucket)).toHaveLength(1);
  expect(await backendOf(page, bucket)).toBe(TARGET);
  expect(await snapshot(bucket)).toEqual(before);
  await page.reload();
  await expect(page.locator('.kit-row').filter({ hasText: 'Backend' }).filter({ hasText: TARGET }).first()).toBeVisible({ timeout: 30_000 });
  expect(errors).toEqual([]);
});

test('Stop Migration before the switch-over: the bucket stays, bytes intact', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const bucket = `qa-ms-${RUN}`;
  // Enough objects that the copy lasts a few seconds; 16 folders, because the uploads of one folder wait for each other.
  const objects: Record<string, Buffer> = {};
  for (let i = 0; i < 2000; i++) objects[`d${i % 16}/obj-${String(i).padStart(5, '0')}.bin`] = Buffer.alloc(32 * 1024, `${i}:`);
  await put(bucket, objects);
  const expected = Object.fromEntries(Object.entries(objects).map(([k, v]) => [k, sha(v)]));

  await openBucket(page, bucket);
  const { response } = await startMigrate(page, bucket, TARGET);
  expect(response.status(), await response.text()).toBeLessThan(300);
  const group = page.getByRole('heading', { level: 2, name: `Migration to ${TARGET}` });
  await expect(group).toBeVisible({ timeout: 15_000 });
  // Stop on a job state, not a time: the copy runs and has copies on the target.
  await expect.poll(async () => {
    const job = (await migrateJobs(page, bucket))[0];
    return job?.status === 'running' && job.phase === 'copy' && targetFiles(bucket).length > 0;
  }, { timeout: 60_000, intervals: [100] }).toBe(true);
  await page.getByRole('button', { name: 'Stop Migration…' }).click();
  const ask = page.getByRole('alertdialog', { name: `Stop the Migration of ${bucket}?` });
  const cancel = page.waitForResponse((r) => r.request().method() === 'POST' && /\/_\/api\/admin\/jobs\/.+\/cancel$/.test(new URL(r.url()).pathname));
  await ask.getByRole('button', { name: 'Stop Migration' }).click();
  expect((await cancel).ok()).toBe(true);

  // 'cancelled' comes after the unwind (migrate.rs): the copies on the target are gone by then.
  await expect.poll(async () => (await migrateJobs(page, bucket))[0]?.status, { timeout: 90_000, intervals: [500] }).toBe('cancelled');
  expect(await backendOf(page, bucket)).not.toBe(TARGET);
  expect(targetFiles(bucket), 'no copy stays on the target after a stop').toEqual([]);
  await expect(page.getByRole('heading', { level: 2, name: 'Last Job' })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByRole('button', { name: 'Migrate Bucket…' })).toBeEnabled();
  expect(await snapshot(bucket)).toEqual(expected);
  expect(errors).toEqual([]);
});

// The backends before the test that turns encryption on for the source one, put back after it, also after a failed test.
let savedBackends: Array<Record<string, unknown>> | undefined;
test.afterAll(async () => {
  if (!savedBackends) return;
  const admin = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  // Turning encryption off needs the confirmation of the downgrade.
  const res = await admin.put('/_/api/admin/config/section/storage', { headers: { 'X-DGP-Confirm-Encryption-Downgrade': `backend:${SOURCE}` }, data: { backends: savedBackends } });
  expect(res.ok(), await res.text()).toBe(true);
  await admin.dispose();
});

test('A move to a plaintext backend: the acknowledgement, the confirmation header, plaintext copies', async ({ page }) => {
  expect(proxy.dataDir && proxy.targetDir, 'the proxy names the data dirs of the two backends').toBeTruthy();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const bucket = `qa-md-${RUN}`;
  const marker = 'QA-PLAINTEXT-MARKER-0123456789';
  const objects: Record<string, Buffer> = {};
  for (let i = 0; i < 10; i++) objects[`photo-${i}.jpg`] = Buffer.from(`${marker} ${i} `.repeat(200));

  // The source backend encrypts every bucket that inherits from it.
  const login = await page.request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: proxy.url } });
  expect(login.ok()).toBe(true);
  const section = (await (await page.request.get('/_/api/admin/config/section/storage')).json()) as { backends: Array<Record<string, unknown>> };
  savedBackends = section.backends;
  const backends = section.backends.map((b) => (b.name === SOURCE ? { ...b, encryption: { mode: 'aes256-gcm-proxy', key: randomBytes(32).toString('hex') } } : b));
  const enc = await page.request.put('/_/api/admin/config/section/storage', { headers: { Origin: proxy.url }, data: { backends } });
  expect(enc.ok(), await enc.text()).toBe(true);
  await put(bucket, objects);
  for (const key of Object.keys(objects)) expect(readFileSync(join(proxy.dataDir, bucket, 'deltaspaces', key)).includes(marker), `${key} is ciphertext on ${SOURCE}`).toBe(false);
  const expected = Object.fromEntries(Object.entries(objects).map(([k, v]) => [k, sha(v)]));

  // The server requires the confirmation: without the header, nothing starts.
  const bare = await page.request.post('/_/api/admin/jobs', { headers: { Origin: proxy.url }, data: { kind: 'migrate', params: { bucket, target_backend: TARGET, delete_source: false, target: 'empty' } } });
  expect(bare.status(), await bare.text()).toBe(400);
  expect(await migrateJobs(page, bucket)).toEqual([]);

  await reencryptsIdle(page);
  await openBucket(page, bucket);
  const { response, posts } = await startMigrate(page, bucket, TARGET, true);
  expect(response.status(), await response.text()).toBeLessThan(300);
  expect(posts).toHaveLength(1);
  expect(posts[0].body).toEqual({ kind: 'migrate', params: { bucket, target_backend: TARGET, delete_source: false, target: 'empty' } });
  expect(posts[0].headers['x-dgp-confirm-encryption-downgrade']).toBe(bucket);

  await expect.poll(async () => (await migrateJobs(page, bucket))[0]?.status, { timeout: 90_000, intervals: [500] }).toBe('completed');
  expect(await backendOf(page, bucket)).toBe(TARGET);
  expect(await snapshot(bucket)).toEqual(expected);
  for (const key of Object.keys(objects)) expect(readFileSync(join(proxy.targetDir, bucket, 'deltaspaces', key)).includes(marker), `${key} is plaintext on ${TARGET}`).toBe(true);
  expect(errors).toEqual([]);
});
