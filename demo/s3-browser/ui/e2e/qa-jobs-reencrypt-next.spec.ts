/**
 * QA jobs pass, Re-Encrypt Bucket on the new interface (?ui=next), against a
 * real proxy (scripts/qa-e2e.sh, qa-jobs mode: `local-disk` stores its data in
 * QA_DATA_DIR). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * A bucket with its own key gets a new key (the old one stays as a legacy
 * key), then Re-Encrypt Bucket from the bucket page sends the classic request.
 * After the job every object reads back byte-identical and stays ciphertext at rest.
 */
import { createHash, randomBytes } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test, expect, type Page } from '@playwright/test';
import { S3Client, CreateBucketCommand, GetObjectCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const BASE = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:18600';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const DATA_DIR = process.env.QA_DATA_DIR ?? '';
const BACKEND = 'local-disk';
const BUCKET = `qa-re-${Date.now().toString(36)}`;
/** A marker that a plaintext body shows and a ciphertext body hides. */
const MARKER = 'QA-PLAINTEXT-MARKER-0123456789';
const KEYS = Array.from({ length: 20 }, (_, i) => `obj-${i}.jpg`);
const body = (key: string) => Buffer.from(`${MARKER} ${key} `.repeat(100 + KEYS.indexOf(key)));

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

const s3 = new S3Client({
  endpoint: BASE,
  region: 'us-east-1',
  forcePathStyle: true,
  credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY },
});
const sha = (b: Uint8Array) => createHash('sha256').update(b).digest('hex');
const atRest = (key: string) => readFileSync(join(DATA_DIR, BUCKET, 'deltaspaces', key));

async function readAll(): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const key of KEYS) out[key] = sha(await (await s3.send(new GetObjectCommand({ Bucket: BUCKET, Key: key }))).Body!.transformToByteArray());
  return out;
}

async function setKey(page: Page, keyId: string) {
  const res = await page.request.put('/_/api/admin/config/section/storage', {
    headers: { Origin: BASE },
    data: { buckets: { [BUCKET]: { backend: BACKEND, encryption: { mode: 'aes256-gcm-proxy', key: randomBytes(32).toString('hex'), key_id: keyId } } } },
  });
  expect(res.ok(), await res.text()).toBe(true);
}

async function effective(page: Page): Promise<Record<string, unknown>> {
  const list = (await (await page.request.get('/_/api/admin/buckets')).json()) as { buckets: { name: string; effective_encryption: Record<string, unknown> }[] };
  return list.buckets.find((b) => b.name === BUCKET)!.effective_encryption;
}

const activeJob = async (page: Page) => ((await (await page.request.get(`/_/api/admin/jobs/bucket/${BUCKET}`)).json()) as { active: unknown }).active;

test('Re-Encrypt Bucket: the classic request; every object reads back and stays ciphertext', async ({ page }) => {
  expect(DATA_DIR, 'QA_DATA_DIR names the data dir of local-disk').not.toBe('');
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const login = await page.request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: BASE } });
  expect(login.ok(), await login.text()).toBe(true);

  // An empty bucket gets its key first: no conversion job; then the objects, then a new key.
  await s3.send(new CreateBucketCommand({ Bucket: BUCKET }));
  await setKey(page, `${BUCKET}-k1`);
  for (const key of KEYS) await s3.send(new PutObjectCommand({ Bucket: BUCKET, Key: key, Body: body(key), ContentType: 'image/jpeg' }));
  await setKey(page, `${BUCKET}-k2`);
  expect(await effective(page)).toMatchObject({ key_id: `${BUCKET}-k2`, legacy_key_id: `${BUCKET}-k1`, reencrypt: true });
  await expect.poll(() => activeJob(page), { timeout: 30_000 }).toBeNull();
  const expected = Object.fromEntries(KEYS.map((k) => [k, sha(body(k))]));
  expect(await readAll()).toEqual(expected);

  await page.goto(`/_/admin/storage/buckets/${BUCKET}?ui=next`);
  await expect(page.getByRole('heading', { level: 1, name: BUCKET })).toBeVisible({ timeout: 30_000 });
  await page.getByRole('button', { name: 'Re-Encrypt Bucket…' }).click({ timeout: 30_000 });
  const dialog = page.getByRole('dialog', { name: `Re-Encrypt Bucket ${BUCKET}` });
  await expect(dialog.getByText(/Objects stored before stay under the older key/)).toBeVisible();
  const posts: unknown[] = [];
  page.on('request', (r) => {
    if (r.method() === 'POST' && new URL(r.url()).pathname === '/_/api/admin/jobs') posts.push({ body: r.postDataJSON(), confirm: Object.keys(r.headers()).filter((h) => h.startsWith('x-dgp-')) });
  });
  const sent = page.waitForResponse((r) => r.request().method() === 'POST' && new URL(r.url()).pathname === '/_/api/admin/jobs');
  await dialog.getByRole('button', { name: 'Re-Encrypt Bucket' }).click();
  const response = await sent;
  expect(response.status(), await response.text()).toBeLessThan(300);
  expect(posts).toEqual([{ body: { kind: 'reencrypt', params: { buckets: [BUCKET] } }, confirm: [] }]);
  await expect(page.getByText(`Re-encryption of ${BUCKET} started`)).toBeVisible();

  await expect.poll(() => activeJob(page), { timeout: 60_000, intervals: [500] }).toBeNull();
  await expect(page.getByRole('heading', { level: 2, name: 'Last Job' })).toBeVisible({ timeout: 15_000 });
  expect(await readAll()).toEqual(expected);
  for (const key of KEYS) expect(atRest(key).includes(MARKER), `${key} is ciphertext at rest`).toBe(false);
  expect(errors).toEqual([]);
});
