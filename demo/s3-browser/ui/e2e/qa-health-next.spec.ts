/**
 * QA flow: every page of the new interface agrees that a stopped backend does not answer (UX r8 #3, #6, #7),
 * and Add Backend on an empty directory says the missing `.dg-root` file (UX r8 #4).
 *
 * The spec starts a MinIO container of its own on a private port, adds it as the backend `minio`, stops it,
 * and opens each page on a fresh load. A mock cannot show the race: the proxy learns of the outage from
 * the first request that fails, after the page has read its health.
 *
 * Needs docker and the proxy of mode qa-s3 (scripts/qa-e2e.sh starts it). Without QA_REGRESSION=1 the spec skips itself.
 */
import { execFileSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { S3Client, PutObjectCommand } from '@aws-sdk/client-s3';
import { test, expect, proxy, type Page } from './fixtures';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
// The image of the CI jobs (scripts/check-workflows.sh holds the one digest).
const IMAGE = 'pgsty/silo@sha256:635197cb9f36d01bee221d34d1c7d7960f6a95c48b0b6c01d99cd13bdae51a46';
const BACKEND = 'minio';
const BUCKET = 'qa-down';
const ANSWER = `The backend “${BACKEND}” does not answer.`;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'default', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

const docker = (...args: string[]) => execFileSync('docker', args, { encoding: 'utf8' }).trim();
let container = '';
let endpoint = '';

test.beforeAll(async () => {
  container = docker(
    'run', '-d', '--rm', '--name', `dgp-qa-health-${process.pid}`, '-p', '127.0.0.1::9000',
    '-e', 'MINIO_ROOT_USER=minioadmin', '-e', 'MINIO_ROOT_PASSWORD=minioadmin123',
    IMAGE, 'server', '/data',
  );
  endpoint = `http://${docker('port', container, '9000/tcp').split('\n')[0]}`;
  for (let i = 0; i < 60; i += 1) {
    if ((await fetch(`${endpoint}/minio/health/live`).catch(() => null))?.ok) return;
    await new Promise((r) => setTimeout(r, 500));
  }
  throw new Error(`MinIO did not start at ${endpoint}`);
});

test.afterAll(() => {
  if (container) docker('rm', '-f', container);
});

async function signIn(page: Page) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: proxy.url } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

async function open(page: Page, route: string) {
  await page.goto(`${route}?ui=next`);
}

test('a stopped backend is said by the Dashboard, the System page, the Backends page and Objects', async ({ page }) => {
  await signIn(page);
  const api = page.context().request;
  const add = await api.post('/_/api/admin/backends', {
    data: { name: BACKEND, type: 's3', endpoint, region: 'us-east-1', force_path_style: true, access_key_id: 'minioadmin', secret_access_key: 'minioadmin123' },
    headers: { Origin: proxy.url },
  });
  expect(add.ok(), await add.text()).toBe(true);
  const made = await api.post('/_/api/admin/buckets', { data: { name: BUCKET, backend_name: BACKEND }, headers: { Origin: proxy.url } });
  expect(made.ok(), await made.text()).toBe(true);
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } });
  await s3.send(new PutObjectCommand({ Bucket: BUCKET, Key: 'a.txt', Body: 'a' }));
  // The proxy lists the bucket once while its backend answers: the last list stays as the roster of the outage.
  await open(page, '/_/browse/' + BUCKET + '/');
  await expect(page.getByText('a.txt')).toBeVisible({ timeout: 30_000 });

  const healthy = await (await api.get('/_/api/admin/backends')).text();
  docker('stop', '-t', '0', container);

  // The proxy learns of the outage from its first failed request: its bucket list flags the bucket before its health
  // verdict turns. A page that opens in that gap reads the verdict of before: replay it, as the proxy gave it.
  await expect
    .poll(async () => ((await (await api.get('/_/api/admin/buckets')).json()).buckets as Array<{ unavailable?: string }>).some((b) => b.unavailable), { timeout: 20_000 })
    .toBe(true);
  await page.route('**/_/api/admin/backends', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: healthy }));
  await open(page, '/_/admin/dashboard');
  await expect(page.getByRole('alert').filter({ hasText: ANSWER })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText('No buckets')).toHaveCount(0);
  await expect(page.getByText(/^Updated /)).toHaveCount(0);
  await page.unroute('**/_/api/admin/backends');

  await expect
    .poll(async () => ((await (await api.get('/_/api/admin/backends')).json()).backends as Array<{ name: string; health?: { status: string } }>).find((b) => b.name === BACKEND)?.health?.status, { timeout: 30_000 })
    .toBe('unreachable');

  await open(page, '/_/admin/system');
  await expect(page.getByText(ANSWER)).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText('Storage is healthy')).toHaveCount(0);

  await open(page, '/_/admin/storage/backends');
  await expect(page.getByText('Unreachable')).toBeVisible({ timeout: 15_000 });

  await open(page, '/_/browse/' + BUCKET + '/');
  await expect(page.getByText('Backend Does Not Answer')).toBeVisible({ timeout: 15_000 });
  // Try Again makes one request: the SDK does not retry it, so the answer comes at once (R9-3).
  const heads: string[] = [];
  page.on('request', (r) => {
    if (r.method() === 'HEAD' && new URL(r.url()).pathname.replace(/\/$/, '') === `/${BUCKET}`) heads.push(r.url());
  });
  await page.getByRole('button', { name: 'Try Again' }).click();
  await expect.poll(() => heads.length, { timeout: 10_000 }).toBe(1);
  await expect(page.getByText(/Checked at \d/)).toBeVisible({ timeout: 10_000 });
  await page.waitForTimeout(3_000);
  expect(heads).toHaveLength(1);
});

test('Add Backend on an empty directory says the missing .dg-root file and what to do', async ({ page }) => {
  await signIn(page);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-empty-root-'));
  try {
    await open(page, '/_/admin/storage/backends');
    await page.getByRole('button', { name: 'Add Backend…' }).click();
    const dialog = page.getByRole('dialog', { name: 'Add Backend' });
    await dialog.getByRole('textbox', { name: 'Name' }).fill('empty-dir');
    await dialog.getByRole('textbox', { name: 'Data Directory' }).fill(dir);
    await dialog.getByRole('button', { name: 'Add Backend' }).click();
    await expect(dialog.getByText(/has no \.dg-root file/)).toBeVisible();
    await expect(dialog).toContainText('create an empty file');
    await expect(dialog).not.toContainText('cannot reach the endpoint');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
