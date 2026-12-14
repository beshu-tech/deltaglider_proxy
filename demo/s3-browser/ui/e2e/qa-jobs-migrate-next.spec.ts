/**
 * QA jobs pass, Migrate Bucket on the new interface (?ui=next), against a real
 * proxy with two filesystem backends (scripts/qa-e2e.sh starts it in qa-jobs
 * mode). Nightly, like the other qa-* specs: it skips itself without QA_REGRESSION=1.
 *
 * 1. A migrate from the bucket page sends the classic request; afterwards every
 *    object reads back byte-identical from the target backend.
 * 2. A migrate that the server refuses (a destination that holds the safety
 *    copy) shows the refusal in the dialog and changes nothing.
 * 3. A stop before the switch-over leaves the bucket where it was, bytes intact.
 */
import { createHash, randomBytes } from 'node:crypto';
import { test, expect, type Page } from '@playwright/test';
import { S3Client, CreateBucketCommand, GetObjectCommand, ListObjectsV2Command, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const BASE = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:18600';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SOURCE = 'local-disk';
const TARGET = process.env.QA_MIGRATE_TARGET ?? 'qa-target';
const RUN = Date.now().toString(36);

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 15_000 });

const s3 = new S3Client({
  endpoint: BASE,
  region: 'us-east-1',
  forcePathStyle: true,
  credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY },
});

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

async function backendOf(page: Page, bucket: string): Promise<string | null | undefined> {
  const body = (await (await page.request.get('/_/api/admin/buckets')).json()) as { buckets: { name: string; backend_name?: string | null }[] };
  return body.buckets.find((b) => b.name === bucket)?.backend_name;
}

async function openBucket(page: Page, bucket: string) {
  // The session cookie lands in the page's context.
  const login = await page.request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: BASE } });
  expect(login.ok(), await login.text()).toBe(true);
  await page.goto(`/_/admin/storage/buckets/${bucket}?ui=next`);
  await expect(page.getByRole('heading', { level: 1, name: bucket })).toBeVisible({ timeout: 30_000 });
}

/** Opens Migrate Bucket, picks `target`, presses Migrate Bucket; returns the one POST it sent. */
async function startMigrate(page: Page, bucket: string, target: string) {
  const open = page.getByRole('button', { name: 'Migrate Bucket…' });
  await expect(open).toBeEnabled({ timeout: 30_000 });
  await open.click();
  const dialog = page.getByRole('dialog', { name: `Migrate Bucket ${bucket}` });
  await dialog.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: new RegExp(`^${target}\\b`) }) }).click();
  const posts: { body: unknown; headers: Record<string, string> }[] = [];
  page.on('request', (r) => {
    if (r.method() === 'POST' && new URL(r.url()).pathname === '/_/api/admin/jobs') posts.push({ body: r.postDataJSON(), headers: r.headers() });
  });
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
  // Enough objects that the copy lasts a few seconds.
  const objects: Record<string, Buffer> = {};
  for (let i = 0; i < 2000; i++) objects[`obj-${String(i).padStart(5, '0')}.bin`] = Buffer.alloc(32 * 1024, `${i}:`);
  await put(bucket, objects);
  const expected = Object.fromEntries(Object.entries(objects).map(([k, v]) => [k, sha(v)]));

  await openBucket(page, bucket);
  const { response } = await startMigrate(page, bucket, TARGET);
  expect(response.status(), await response.text()).toBeLessThan(300);
  const group = page.getByRole('heading', { level: 2, name: `Migration to ${TARGET}` });
  await expect(group).toBeVisible({ timeout: 15_000 });
  await page.getByRole('button', { name: 'Stop Migration…' }).click();
  const ask = page.getByRole('alertdialog', { name: `Stop the Migration of ${bucket}?` });
  const cancel = page.waitForResponse((r) => r.request().method() === 'POST' && /\/_\/api\/admin\/jobs\/.+\/cancel$/.test(new URL(r.url()).pathname));
  await ask.getByRole('button', { name: 'Stop Migration' }).click();
  expect((await cancel).ok()).toBe(true);

  await expect.poll(async () => (await migrateJobs(page, bucket))[0]?.status, { timeout: 90_000, intervals: [500] }).toBe('cancelled');
  expect(await backendOf(page, bucket)).not.toBe(TARGET);
  await expect(page.getByRole('heading', { level: 2, name: 'Last Job' })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByRole('button', { name: 'Migrate Bucket…' })).toBeEnabled();
  expect(await snapshot(bucket)).toEqual(expected);
  expect(errors).toEqual([]);
});
