/**
 * QA jobs pass, UX hunt r20 (R20-3): a job that waits behind another job on the one-at-a-time lane names the job
 * it waits for, in the admin API and in both interfaces. Mode qa-jobs (two named backends). Nightly.
 *
 *   QA_SPECS=qa-jobs-queued-r20 scripts/qa-e2e.sh
 */
import { test, expect, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const RUN = Date.now().toString(36);
const BIG = `qa-q-big-${RUN}`;
const SMALL = `qa-q-small-${RUN}`;
const TARGET = process.env.QA_MIGRATE_TARGET ?? 'qa-target';
const OBJECTS = 12000;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 300_000 });
test.use({ actionTimeout: 15_000 });

function s3(): S3Client {
  return new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: process.env.QA_ACCESS_KEY ?? 'qa-admin-key', secretAccessKey: process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789' } });
}

interface Row { id: string; kind: string; status: string; scope: { bucket: string }; waiting_for?: { id: string; kind: string } | null }

async function signIn(page: Page, ui: 'classic' | 'next', url: string) {
  await page.goto('/_/browse');
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

test('a job behind a running migrate says which job it waits for, in the API and in both interfaces', async ({ page }) => {
  const client = s3();
  await client.send(new CreateBucketCommand({ Bucket: BIG }));
  await client.send(new CreateBucketCommand({ Bucket: SMALL }));
  let n = 0;
  const worker = async () => {
    while (n < OBJECTS) {
      const i = n++;
      await client.send(new PutObjectCommand({ Bucket: BIG, Key: `o-${i}.txt`, Body: Buffer.alloc(1024, `${i}:`) }));
    }
  };
  await Promise.all(Array.from({ length: 24 }, worker));
  await client.send(new PutObjectCommand({ Bucket: SMALL, Key: 'a.txt', Body: 'a' }));

  await signIn(page, 'next', '/_/admin/jobs?ui=next');
  await expect(page.getByRole('navigation').first()).toBeVisible({ timeout: 30_000 });
  const api = page.request;
  const first = await api.post('/_/api/admin/jobs', { data: { kind: 'migrate', params: { bucket: BIG, target_backend: TARGET } } });
  expect(first.status(), await first.text()).toBe(202);
  const firstId = (await first.json()).id as string;
  const second = await api.post('/_/api/admin/jobs', { data: { kind: 'backfill-metadata', params: { buckets: [SMALL] } } });
  expect(second.ok(), await second.text()).toBe(true);

  const rows = async () => ((await (await api.get('/_/api/admin/jobs')).json()) as { jobs: Row[] }).jobs;
  const waiting = (await rows()).find((j) => j.kind === 'backfill-metadata' && j.scope.bucket === SMALL);
  expect(waiting?.status).toBe('queued');
  expect(waiting?.waiting_for?.id).toBe(firstId);
  expect(waiting?.waiting_for?.kind).toBe('migrate');
  const no = firstId.split(':')[1];
  const sentence = `Waiting for job #${no} (migrate) to finish.`;

  await page.goto('/_/admin/jobs?ui=next');
  await expect(page.getByText(sentence).first()).toBeVisible({ timeout: 15_000 });
  await page.screenshot({ path: test.info().outputPath('r20-3-queued-next.png') });
  expect((await rows()).find((j) => j.id === firstId)?.status).toMatch(/running|queued/);

  await page.evaluate(() => localStorage.setItem('dg-ui', 'classic'));
  await page.goto('/_/admin/jobs');
  await expect(page.getByText(sentence).first()).toBeVisible({ timeout: 15_000 });
  // The waiting row never says "running" (the migrate row above it does).
  const waitingRow = page.locator('tr, [role="row"]').filter({ hasText: sentence }).last();
  await expect(waitingRow).toBeVisible();
  await expect(waitingRow).not.toContainText(/running/i);
  await page.screenshot({ path: test.info().outputPath('r20-3-queued-classic.png') });
  // The shots show a job that still waits: the first job has not ended.
  expect((await rows()).find((j) => j.id === firstId)?.status).toMatch(/running|queued/);
});
