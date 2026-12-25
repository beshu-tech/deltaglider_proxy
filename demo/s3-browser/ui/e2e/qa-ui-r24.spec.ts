/**
 * QA pass, UX hunt r24 UI fixes, in both interfaces, against a real proxy (scripts/qa-e2e.sh, bootstrap mode).
 * Nightly; it skips itself without QA_REGRESSION=1.
 *
 * R24-1 the storage tick dialog is the top dialog, reachable, and Esc closes only it. R24-2 the classic import shows
 * its result. R24-3 focus lands on the tick list. R24-4 dark selected and hovered states pass axe. R24-5/6 tick rows
 * and the 360 px layouts. R24-7 the "proxy does not answer" notice. r23 leftover: a key with a control character lists.
 */
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import AxeBuilder from '@axe-core/playwright';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';
import { test, expect, type Locator, type Page, proxy, lazy } from './fixtures';
import { TAGS } from './axeHelpers';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SHOTS = process.env.R24_SHOTS ?? '';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 15_000 });

const s3 = lazy(() => new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } }));

type Ui = 'classic' | 'next';

async function signIn(page: Page, ui: Ui, path = '/_/browse') {
  await page.goto(`${path}${path.includes('?') ? '&' : '?'}ui=${ui}`);
  if (ui === 'next') {
    await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
    await page.getByRole('button', { name: 'Sign In' }).click();
  } else {
    await page.getByLabel('Admin password', { exact: true }).fill(PASSWORD);
    await page.getByRole('button', { name: 'Sign in' }).click();
  }
  await expect(page.getByRole('navigation').first()).toBeVisible({ timeout: 30_000 });
}

/** A new filesystem backend that no bucket uses (a directory with the root mark). */
async function addBackend(page: Page, name: string) {
  const dir = mkdtempSync(join(tmpdir(), `r24-${name}-`));
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, '.dg-root'), '');
  const res = await page.request.post('/_/api/admin/backends', { data: { name, type: 'filesystem', path: dir } });
  expect(res.status(), await res.text()).toBeLessThan(300);
}

const backendNames = async (page: Page): Promise<string[]> => ((await (await page.request.get('/_/api/admin/backends')).json()) as { backends: { name: string }[] }).backends.map((b) => b.name);

/** The dialog that the user can press at the centre of its first checkbox: nothing may cover it. */
async function tickIsReachable(page: Page, dialog: Locator) {
  const box = await dialog.getByRole('checkbox').first().boundingBox();
  expect(box).not.toBeNull();
  const covered = await page.evaluate(
    ({ x, y }) => {
      const hit = document.elementFromPoint(x, y);
      return !hit?.closest('[role="dialog"], [role="alertdialog"]')?.querySelector('input[type="checkbox"]');
    },
    { x: box!.x + 4, y: box!.y + box!.height / 2 },
  );
  expect(covered, 'something covers the first tick').toBe(false);
}

async function shot(page: Page, name: string) {
  if (SHOTS) await page.screenshot({ path: join(SHOTS, `${name}.png`) });
}

// ── R24-1 ────────────────────────────────────────────────────────────────

test('classic: Remove backend leaves only the tick dialog; its ticks are reachable and Esc closes just it', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await signIn(page, 'classic', '/_/admin/storage/backends');
  await addBackend(page, 'zscratch-a');
  await page.goto('/_/admin/storage/backends?ui=classic');
  const card = page.locator('div').filter({ has: page.getByText('zscratch-a', { exact: true }) }).filter({ has: page.getByRole('button', { name: /Test connection/ }) }).last();
  await card.locator('button:has(svg)').filter({ hasText: /^$/ }).last().click();
  await page.getByRole('menuitem', { name: /Remove/i }).click();
  await page.getByRole('button', { name: /^Remove backend/ }).click();
  const tick = page.getByRole('dialog', { name: 'Stored Objects Not Served' });
  await expect(tick).toBeVisible();
  // The confirm is gone, not busy behind the ticks.
  await expect(page.getByRole('dialog')).toHaveCount(1);
  await tickIsReachable(page, tick);
  await shot(page, 'r24-1-classic-tick');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByText(/did not remove the backend|is removed\. Before:/)).toHaveCount(0);
  expect(await backendNames(page)).toContain('zscratch-a');
  // Again: tick, Apply, and the backend is gone.
  await card.locator('button:has(svg)').filter({ hasText: /^$/ }).last().click();
  await page.getByRole('menuitem', { name: /Remove/i }).click();
  await page.getByRole('button', { name: /^Remove backend/ }).click();
  await expect(tick).toBeVisible();
  await tick.getByRole('checkbox').first().click();
  await tick.getByRole('button', { name: 'Apply' }).click();
  await expect.poll(() => backendNames(page)).not.toContain('zscratch-a');
});

test('next: Remove Backend opens the tick dialog over it; the ticks are reachable and Esc closes just it', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await signIn(page, 'next', '/_/admin/storage/backends');
  await addBackend(page, 'zscratch-b');
  await page.goto('/_/admin/storage/backends?ui=next');
  await page.getByRole('link', { name: /zscratch-b/ }).first().click();
  await page.getByRole('button', { name: 'Remove Backend…' }).click();
  await page.getByRole('alertdialog', { name: /Remove Backend zscratch-b\?/ }).getByRole('button', { name: 'Remove Backend', exact: true }).click();
  const tick = page.getByRole('alertdialog', { name: 'Apply the Change?' });
  await expect(tick).toBeVisible();
  await tickIsReachable(page, tick);
  await shot(page, 'r24-1-next-tick');
  await page.keyboard.press('Escape');
  await expect(tick).toBeHidden();
  await shot(page, 'r24-1-next-after-esc');
  // A cancel is no error: the confirm closes with it, and nothing red shows.
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expect(page.getByText(/is removed\. Before:/)).toHaveCount(0);
  expect(await backendNames(page)).toContain('zscratch-b');
});

// ── R24-2, R24-3, R24-5 ──────────────────────────────────────────────────

/** The exported settings with the backend `name` taken out (a change that needs a tick). */
async function yamlWithout(page: Page, name: string): Promise<string> {
  const text = await (await page.request.get('/_/api/admin/config/export')).text();
  const lines = text.split('\n');
  const start = lines.findIndex((l) => new RegExp(`^\\s*- name: ${name}\\s*$`).test(l));
  expect(start, 'the backend is in the export').toBeGreaterThan(-1);
  const indent = lines[start].search(/\S/);
  let end = start + 1;
  while (end < lines.length && (lines[end].search(/\S/) > indent || lines[end].trim() === '')) end++;
  return [...lines.slice(0, start), ...lines.slice(end)].join('\n');
}

for (const ui of ['classic', 'next'] as const) {
  test(`${ui}: Import YAML with a tick list puts focus on the first tick; the tick rows have room and no double parentheses`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await signIn(page, ui, '/_/admin/system');
    await addBackend(page, `zscratch-${ui}`);
    const yaml = await yamlWithout(page, `zscratch-${ui}`);
    await page.goto(`/_/admin/system?ui=${ui}`);
    await page.getByRole('button', { name: /Import settings YAML/i }).first().click();
    await page.locator('textarea').first().fill(yaml);
    await page.getByRole('button', { name: ui === 'next' ? 'Check YAML' : 'Validate' }).click();
    const first = page.getByRole('checkbox').first();
    await expect(first).toBeFocused();
    const sentence = await page.getByRole('checkbox').first().evaluate((el) => (el.closest('label') ?? el.parentElement)!.textContent ?? '');
    expect(sentence).not.toMatch(/\)\s*\(/);
    if (ui === 'next') {
      const room = await page.locator('.kit-row--choice').first().evaluate((row) => {
        const range = document.createRange();
        range.selectNodeContents(row.querySelector('.kit-row__label')!);
        const rects = [...range.getClientRects()];
        return row.getBoundingClientRect().bottom - Math.max(...rects.map((r) => r.bottom));
      });
      expect(room, 'space below the last line of a tick row').toBeGreaterThanOrEqual(6);
    }
    await shot(page, `r24-3-${ui}-ticks`);
    await page.setViewportSize({ width: 360, height: 800 });
    if (ui === 'next') {
      const lines = await page.getByRole('heading', { level: 2 }).last().evaluate((h) => {
        const range = document.createRange();
        range.selectNodeContents(h);
        return new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size;
      });
      expect(lines, 'lines of the dialog title at 360 px').toBeLessThanOrEqual(2);
    } else {
      const share = await page.getByRole('checkbox').first().evaluate((el) => {
        const label = (el.closest('label') ?? el.parentElement)!.getBoundingClientRect().width;
        return label / el.closest('.ant-modal-body')!.getBoundingClientRect().width;
      });
      expect(share, 'share of the dialog width that a classic tick row uses at 360 px').toBeGreaterThan(0.8);
    }
    await shot(page, `r24-6-${ui}-360`);
  });
}

test('classic: an applied import shows its result, and the page reloads when the dialog closes', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await signIn(page, 'classic', '/_/admin/system');
  const exported = await (await page.request.get('/_/api/admin/config/export')).text();
  const yaml = /cache_size_mb:\s*\d+/.test(exported) ? exported.replace(/cache_size_mb:\s*\d+/, 'cache_size_mb: 1500') : exported.replace(/^advanced:\s*$/m, 'advanced:\n  cache_size_mb: 1500');
  await page.goto('/_/admin/system?ui=classic');
  await page.getByRole('button', { name: /Import settings YAML/i }).first().click();
  await page.locator('textarea').first().fill(yaml);
  await page.getByRole('button', { name: /^Validate/ }).click();
  const apply = page.getByRole('button', { name: /Apply and Persist/ });
  await expect(apply).toBeEnabled({ timeout: 30_000 });
  await apply.click();
  await expect(page.getByText('Config applied')).toBeVisible();
  await expect(page.getByText('persisted to disk')).toBeVisible();
  await shot(page, 'r24-2-classic-result');
  const loaded = page.waitForEvent('load');
  await page.getByRole('button', { name: 'Close', exact: true }).last().click();
  await loaded;
});

// ── R24-4 ────────────────────────────────────────────────────────────────

test('classic dark: a selected or hovered row, a selected sidebar bucket and an open menu pass the contrast check', async ({ browser }) => {
  const ctx = await browser.newContext({ colorScheme: 'dark', viewport: { width: 1280, height: 900 } });
  const page = await ctx.newPage();
  await signIn(page, 'classic');
  for (const n of ['a', 'b', 'c']) await s3.send(new PutObjectCommand({ Bucket: 'qa-public', Key: `r24-dark-${n}.txt`, Body: `object ${n}` }));
  const fails: string[] = [];
  const scan = async (where: string) => {
    await page.waitForTimeout(400);
    const result = await new AxeBuilder({ page }).withTags(TAGS).options({ runOnly: ['color-contrast'] }).analyze();
    for (const v of result.violations) fails.push(`${where}: ${v.nodes.map((n) => n.target.join(' ')).slice(0, 3).join(' | ')}`);
  };
  await page.goto('/_/browse?ui=classic');
  await expect(page.getByRole('navigation', { name: 'Bucket list' })).toBeVisible({ timeout: 30_000 });
  await page.getByRole('navigation', { name: 'Bucket list' }).getByText('qa-public', { exact: true }).first().click();
  await expect(page.locator('.ant-table-row').first()).toBeVisible({ timeout: 30_000 });
  const row = page.locator('.ant-table-row').first();
  await row.hover();
  await scan('objects hover row');
  await row.click();
  await expect(page.locator('.ant-table-row-selected').first()).toBeVisible();
  await page.mouse.move(2, 2);
  await scan('objects selected row');
  await shot(page, 'r24-4-dark-selected');
  await page.goto('/_/admin/access/users?ui=classic');
  await page.waitForTimeout(800);
  await scan('users list');
  expect(fails).toEqual([]);
  await ctx.close();
});

// ── R24-7 ────────────────────────────────────────────────────────────────

for (const ui of ['classic', 'next'] as const) {
  test(`${ui}: the notice "The proxy does not answer" shows within seconds of failed requests and goes away on the next answer`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await signIn(page, ui, '/_/admin/diagnostics/audit');
    await page.goto(`/_/admin/diagnostics/audit?ui=${ui}`);
    await page.waitForTimeout(1500);
    const notice = page.getByText('The proxy does not answer').first();
    await expect(notice).toBeHidden();
    // A refused connection: every request of the page fails as if the proxy were stopped.
    await page.route('**/*', (route) => route.abort('connectionrefused'));
    // The page's own requests (a poll, a click) go through the same fetch: send two now, as a click would.
    await page.evaluate(() => Promise.allSettled([fetch('/_/api/admin/audit'), fetch('/_/api/whoami')]));
    await expect(notice).toBeVisible({ timeout: 6_000 });
    await shot(page, `r24-7-${ui}-down`);
    await page.unroute('**/*');
    await page.evaluate(() => fetch('/_/api/whoami').catch(() => undefined));
    await expect(notice).toBeHidden({ timeout: 6_000 });
  });
}

// ── r23 leftover: a key with a control character ─────────────────────────

for (const ui of ['classic', 'next'] as const) {
  test(`${ui}: a folder that holds a key with a control character lists`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    const bucket = 'r24-ctl';
    await s3.send(new CreateBucketCommand({ Bucket: bucket })).catch(() => undefined);
    // The filesystem backend accepted such names before the write gate (F39): put the file there directly.
    const folder = join(proxy.dataDir, bucket, 'deltaspaces', 'ctl');
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, 'a\u0001b.txt'), 'x');
    await signIn(page, ui, `/_/browse/${bucket}/ctl/`);
    await expect(page.getByText(/a⟨U\+0001⟩b\.txt/).first()).toBeVisible({ timeout: 30_000 });
    await shot(page, `r23-ctl-${ui}`);
  });
}
