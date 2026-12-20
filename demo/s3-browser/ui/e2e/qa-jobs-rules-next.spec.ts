/**
 * QA jobs pass, Replication and Lifecycle on the new interface (?ui=next), against a real proxy
 * (scripts/qa-e2e.sh, bootstrap mode; `proxy.dataDir` is the data dir of its filesystem backend).
 * Nightly; it skips itself without QA_REGRESSION=1.
 *
 * Lifecycle: the Run Now question counts the due objects from a new preview, and the run deletes
 * exactly those; the row then says so from the run record. Replication: Run Now copies, and the
 * row shows the count the run stored. Delete Rule removes the rule and leaves the copies. Delete on
 * Destination removes a copy after a source delete; a rename of a paused rule keeps the pause; Resume asks, then
 * the next pass removes the copy of an object deleted during the pause.
 */
import * as fs from 'node:fs';
import * as path from 'node:path';
import { test, expect, type Page, proxy, lazy } from './fixtures';
import { escapeDiscarding } from './dialogs';
import { S3Client, CreateBucketCommand, DeleteObjectCommand, ListObjectsV2Command, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SUFFIX = Date.now().toString(36);
const OLD = 12;
const NEW = 3;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

const s3 = lazy(() => new S3Client({
  endpoint: proxy.url,
  region: 'us-east-1',
  forcePathStyle: true,
  credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY },
}));
const count = async (bucket: string, prefix: string) => (await s3.send(new ListObjectsV2Command({ Bucket: bucket, Prefix: prefix }))).KeyCount ?? 0;

async function signIn(page: Page, url: string) {
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

type Run = { id: number; status: string };
/** The runs of a rule, newest first (the admin session of `page`). */
async function runsOf(page: Page, id: string): Promise<Run[]> {
  const r = await page.request.get(`/_/api/admin/jobs/${encodeURIComponent(id)}/runs?limit=100`);
  expect(r.status()).toBe(200);
  return ((await r.json()) as { runs: Run[] }).runs;
}
const runIds = async (page: Page, id: string) => (await runsOf(page, id)).map((r) => r.id);

/** Leaves the QA proxy quiet: the rule paused, stopped and removed, and the check back at 30s. */
async function quietRule(page: Page, id: string) {
  const job = `/_/api/admin/jobs/${encodeURIComponent(id)}`;
  await page.request.post(`${job}/pause`);
  const { run_id } = (await (await page.request.get(job)).json()) as { run_id?: number };
  if (run_id !== undefined) await page.request.post(`${job}/kill?run_id=${run_id}`);
  // Delete Rule is refused while a run is live: try until the run ended.
  await expect.poll(async () => (await page.request.post(`${job}/delete`)).status(), { timeout: 60_000 }).toBeLessThan(300);
  const section = await page.request.get('/_/api/admin/config/section/storage');
  const put = await page.request.put('/_/api/admin/config/section/storage', { headers: { 'if-match': section.headers().etag ?? '' }, data: { replication: { tick_interval: '30s' } } });
  expect(put.status()).toBe(200);
}

async function addRule(page: Page, fill: (dialog: ReturnType<Page['getByRole']>) => Promise<void>) {
  await page.getByRole('button', { name: 'Add Rule…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Add Rule' });
  await fill(dialog);
  await dialog.getByRole('button', { name: 'Add Rule' }).click();
  await expect(dialog).toBeHidden({ timeout: 15_000 });
}

test('lifecycle: the Run Now question counts the due objects, and the run deletes exactly those', async ({ page }) => {
  test.skip(!proxy.dataDir, 'needs the data dir of the proxy (scripts/qa-e2e.sh starts it)');
  const bucket = `qa-lcn-${SUFFIX}`;
  const rule = `qa-expire-${SUFFIX}`;
  await s3.send(new CreateBucketCommand({ Bucket: bucket }));
  // Objects the proxy did not write, with a 2020 modification time: lifecycle ages them by mtime.
  for (let i = 0; i < OLD; i += 1) {
    const file = path.join(proxy.dataDir, bucket, 'deltaspaces', `logs/old-${String(i).padStart(2, '0')}.log`);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, `restored ${i}\n`);
    fs.utimesSync(file, new Date('2020-01-01T00:00:00Z'), new Date('2020-01-01T00:00:00Z'));
  }
  for (let i = 0; i < NEW; i += 1) await s3.send(new PutObjectCommand({ Bucket: bucket, Key: `logs/new-${i}.log`, Body: `new ${i}\n` }));
  expect(await count(bucket, 'logs/')).toBe(OLD + NEW);

  await signIn(page, '/_/admin/storage/lifecycle?ui=next');
  await expect(page.getByRole('heading', { level: 1, name: 'Lifecycle' })).toBeVisible({ timeout: 30_000 });
  await addRule(page, async (d) => {
    await d.getByRole('textbox', { name: 'Name' }).fill(rule);
    await d.getByRole('combobox', { name: 'Bucket' }).fill(bucket);
    await d.getByRole('textbox', { name: 'Prefix' }).fill('logs/');
    // A new rule is off, as on the server: turn it on.
    await d.locator('label.kit-row').filter({ has: page.getByRole('switch', { name: 'Enabled' }) }).click();
    // Lifecycle is off: the save says so, and the count is not known before the save.
    await expect(d.getByText(/Lifecycle is off, so no rule runs until you turn it on/)).toBeVisible();
  });
  await expect(page.getByText(rule, { exact: true })).toBeVisible();

  // The switch asks with what the rule then does.
  await page.locator('label.kit-row').filter({ has: page.getByRole('switch', { name: /Run Lifecycle Rules/ }) }).click();
  const on = page.getByRole('alertdialog', { name: 'Turn Lifecycle On?' });
  await expect(on.getByText(new RegExp(`${rule}: It deletes the objects in ${bucket}/logs/ created more than 30d ago`))).toBeVisible();
  await on.getByRole('button', { name: 'Turn On' }).click();
  await expect(on).toBeHidden({ timeout: 15_000 });

  await page.getByRole('button', { name: `${rule} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Run Now…' }).click();
  const ask = page.getByRole('alertdialog', { name: `Run ${rule} Now?` });
  await expect(ask.getByText(new RegExp(`The run deletes ${OLD} objects, .* of ${OLD + NEW} objects in scope`))).toBeVisible({ timeout: 30_000 });
  await ask.getByRole('button', { name: 'Run Now' }).click();

  await expect(page.getByText(`Finished: ${OLD} deleted`)).toBeVisible({ timeout: 60_000 });
  expect(await count(bucket, 'logs/old-')).toBe(0);
  expect(await count(bucket, 'logs/new-')).toBe(NEW);
});

test('replication: Run Now copies, the row shows the stored count, and Delete Rule leaves the copies', async ({ page }) => {
  const src = `qa-rsrc-${SUFFIX}`;
  const dst = `qa-rdst-${SUFFIX}`;
  const rule = `qa-copy-${SUFFIX}`;
  await s3.send(new CreateBucketCommand({ Bucket: src }));
  await s3.send(new CreateBucketCommand({ Bucket: dst }));
  for (let i = 0; i < 3; i += 1) await s3.send(new PutObjectCommand({ Bucket: src, Key: `a/${i}.txt`, Body: `copy ${i}\n` }));

  await signIn(page, '/_/admin/storage/replication?ui=next');
  await expect(page.getByRole('heading', { level: 1, name: 'Replication' })).toBeVisible({ timeout: 30_000 });
  await addRule(page, async (d) => {
    await d.getByRole('textbox', { name: 'Name' }).fill(rule);
    // Off: only Run Once runs it, so the scheduler does not race the test.
    await d.locator('label.kit-row').filter({ has: page.getByRole('switch', { name: 'Enabled' }) }).click();
    await d.getByRole('combobox', { name: 'Bucket' }).first().fill(src);
    await d.getByRole('combobox', { name: 'Bucket' }).last().fill(dst);
  });
  await page.getByRole('button', { name: `${rule} Menu` }).click();
  // Copy only, newer-wins: it still asks, with what the run does.
  await page.getByRole('menuitem', { name: 'Run Once…' }).click();
  await page.getByRole('alertdialog', { name: `Run Once ${rule}?` }).getByRole('button', { name: 'Run Once' }).click();
  await expect(page.getByText('Finished: 3 copied')).toBeVisible({ timeout: 60_000 });
  expect(await count(dst, 'a/')).toBe(3);

  await page.getByRole('button', { name: `${rule} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Delete Rule…' }).click();
  await page.getByRole('alertdialog', { name: `Delete Rule ${rule}?` }).getByRole('button', { name: 'Delete Rule' }).click();
  // The delete dialog names the rule too while it closes: look at the list only.
  await expect(page.locator('#settings-main').getByText(rule, { exact: true })).toBeHidden({ timeout: 15_000 });
  expect(await count(dst, 'a/')).toBe(3);
});

test('replication: Delete on Destination follows a source delete; a rename of a paused rule keeps the pause; Resume asks, then makes up the skipped delete', async ({ page }) => {
  test.setTimeout(300_000);
  const src = `qa-msrc-${SUFFIX}`;
  const dst = `qa-mdst-${SUFFIX}`;
  const rule = `qa-mirror-${SUFFIX}`;
  const id = `replication:${rule}`;
  await s3.send(new CreateBucketCommand({ Bucket: src }));
  await s3.send(new CreateBucketCommand({ Bucket: dst }));
  for (let i = 0; i < 3; i += 1) await s3.send(new PutObjectCommand({ Bucket: src, Key: `m/${i}.txt`, Body: `mirror ${i}\n` }));

  await signIn(page, '/_/admin/storage/replication?ui=next');
  await expect(page.getByRole('heading', { level: 1, name: 'Replication' })).toBeVisible({ timeout: 30_000 });
  try {
    await mirrorSteps(page, { src, dst, rule, id });
  } finally {
    await quietRule(page, id);
  }
});

async function mirrorSteps(page: Page, { src, dst, rule, id }: { src: string; dst: string; rule: string; id: string }) {
  // A short check: the test waits for a few of them.
  await page.getByRole('button', { name: /^Check Every/ }).click();
  const tick = page.getByRole('dialog', { name: 'Check Every' });
  await tick.getByRole('textbox', { name: 'Interval' }).fill('5s');
  await tick.getByRole('button', { name: 'Save' }).click();
  await expect(tick).toBeHidden({ timeout: 15_000 });

  await page.getByRole('button', { name: 'Add Rule…' }).click();
  const add = page.getByRole('dialog', { name: 'Add Rule' });
  await add.getByRole('textbox', { name: 'Name' }).fill(rule);
  await add.getByRole('combobox', { name: 'Bucket' }).first().fill(src);
  await add.getByRole('combobox', { name: 'Bucket' }).last().fill(dst);
  await add.locator('label.kit-row').filter({ has: page.getByRole('switch', { name: 'Delete on Destination' }) }).click();
  await expect(add.getByText(/also objects that other tools wrote there.*not known: the proxy has no dry run/)).toBeVisible();
  await add.getByRole('button', { name: 'Add Rule' }).click();
  await expect(add).toBeHidden({ timeout: 15_000 });
  await expect.poll(() => count(dst, 'm/'), { timeout: 60_000 }).toBe(3);
  // The first pass ended: with a 24h interval no scheduled pass comes during the test.
  await expect.poll(async () => (await runsOf(page, id)).some((r) => r.status === 'completed') && (await runsOf(page, id)).every((r) => r.status !== 'running' && r.status !== 'queued'), { timeout: 60_000 }).toBe(true);
  const before = await runIds(page, id);

  // A delete through the proxy on the source deletes the copy at the next check, through the event path: no new run.
  await s3.send(new DeleteObjectCommand({ Bucket: src, Key: 'm/0.txt' }));
  await expect.poll(() => count(dst, 'm/'), { timeout: 60_000 }).toBe(2);
  expect(await runIds(page, id)).toEqual(before);

  await page.getByRole('button', { name: `${rule} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Pause' }).click();
  await expect(page.getByText('Paused', { exact: true })).toBeVisible({ timeout: 15_000 });

  // The dialog offers the rename and says that the pause stays.
  await page.getByRole('button', { name: `${rule} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Edit Rule…' }).click();
  const edit = page.getByRole('dialog', { name: 'Edit Rule' });
  await edit.getByRole('textbox', { name: 'Name' }).fill(`${rule}-x`);
  await expect(edit.getByText(/The rule keeps its pause, its next run and its run history under the new name/)).toBeVisible();
  await expect(edit.getByRole('button', { name: 'Save Rule' })).toBeEnabled();
  await escapeDiscarding(page);

  // Paused: the delete event is dropped, so the copy stays.
  await s3.send(new DeleteObjectCommand({ Bucket: src, Key: 'm/1.txt' }));
  await page.waitForTimeout(12_000);
  expect(await count(dst, 'm/')).toBe(2);

  await page.getByRole('button', { name: `${rule} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Resume…' }).click();
  const resume = page.getByRole('alertdialog', { name: `Resume ${rule}?` });
  await expect(resume.getByText(/the copies of objects deleted on the source during the pause/)).toBeVisible();
  await resume.getByRole('button', { name: 'Resume' }).click();
  await expect.poll(() => count(dst, 'm/'), { timeout: 60_000 }).toBe(1);
  // That delete came from a run: Resume made the rule due.
  expect((await runIds(page, id)).length).toBeGreaterThan(before.length);
}
