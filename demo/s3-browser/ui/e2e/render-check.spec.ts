/**
 * Render check of the opt-in screens (src/next/, `?ui=next`): each state of
 * Objects (listing, selection mode, details pane) and Settings (Backends list,
 * backend detail, Edit Connection dialog, narrow sidebar; Users list, user
 * detail, New User dialog and its secret step, Add Permission Rule dialog; Groups list, group
 * detail, its dialogs and a rule-list conflict; Sessions, Audit Log and Event Log with their
 * confirmations; Credentials & Mode and External Authentication with their dialogs; Request Rules with its
 * dialogs and confirmations; Jobs, a job and its Stop) at 390, 730 and 1280 px,
 * in the light and the dark theme. A state fails on horizontal page overflow,
 * a clipped cell, row or button (unless it is marked `data-truncate`),
 * overlapping siblings in a bar or row, a visible `hidden` element, a row menu
 * outside the viewport, or any axe violation. One test sets the kit handles
 * (src/kit/theme.ts) and reads them back from real elements. A state is shot only
 * after a failed check, into the test output; set RENDER_CHECK_SHOTS=<dir> to shoot
 * every state and copy the shots there too.
 */
import { copyFileSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import AxeBuilder from '@axe-core/playwright';
import { test, expect, request, type Locator, type Page, type Route, type TestInfo } from './fixtures';
import { cancelDiscarding, escapeDiscarding } from './dialogs';
import { nameMismatches } from './axeHelpers';
import { deleteUserConfirmingOpenAccess, putConfirmingOpenAccess } from './openAccess';
import { kitThemeCss } from '../src/kit/theme';
import { METRICS_FIXTURE } from '../src/test/metrics';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const BUCKET = `rc-${Date.now().toString(36)}`;
const KEYS = [
  'app/v1.0.0/app-linux-x86_64.tar.gz',
  'app/v1.0.1/app-linux-x86_64.tar.gz',
  'docs/readme.md',
  'nightly/2026/12/build-0001.zip',
  'CHANGELOG.md',
  'notes.txt',
  'a-very-long-object-name-that-has-to-truncate-in-the-table-and-never-overflow-the-page.bin',
];
const WIDTHS = [390, 730, 1280];

/** A new data directory for a filesystem backend: the proxy serves an empty one only with `.dg-root`. */
function dataDir(prefix: string): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  writeFileSync(join(dir, '.dg-root'), '');
  return dir;
}
const THEMES = ['light', 'dark'] as const;
const TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'];

test.describe.configure({ timeout: 120_000 });

test.beforeAll(async ({ playwright, baseURL }) => {
  const api = await playwright.request.newContext({ baseURL });
  expect((await api.put(`/${BUCKET}`)).ok()).toBe(true);
  const body = Buffer.alloc(40_000, 7);
  for (const key of KEYS) expect((await api.put(`/${BUCKET}/${key}`, { data: body })).ok()).toBe(true);
  await api.dispose();
});

/** Layout defects of the current page, one line each (empty = clean). */
async function layoutDefects(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    const d = document.documentElement;
    const name = (el: Element) =>
      `${el.tagName.toLowerCase()}${el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\s+/).join('.') : ''} "${(el.textContent ?? '').trim().slice(0, 30)}"`;
    const shown = (el: Element) => {
      const r = el.getBoundingClientRect();
      const s = getComputedStyle(el);
      return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
    };
    if (d.scrollWidth > d.clientWidth) out.push(`page overflows: scrollWidth ${d.scrollWidth} > ${d.clientWidth}`);

    for (const el of document.querySelectorAll('td, th, tr, button, a, label, h1, h2, h3, p, [role="menuitem"], .kit-topbar > *, .kit-actionbar, .kit-row__label, .kit-row__sub')) {
      // Visually hidden text (sr-only, 1 px) and marked truncation are meant to clip.
      if (!shown(el) || el.getBoundingClientRect().width <= 1 || el.closest('[data-truncate]')) continue;
      if (el.scrollWidth > el.clientWidth + 1) out.push(`clipped: ${name(el)} (${el.scrollWidth} > ${el.clientWidth})`);
    }
    // A marked truncation that cuts its text shows the whole text on hover.
    for (const el of document.querySelectorAll('[data-truncate]')) {
      if (shown(el) && el.scrollWidth > el.clientWidth + 1 && el.getAttribute('title') !== (el.textContent ?? '').trim()) out.push(`cut with no full text on hover: ${name(el)}`);
    }

    const rows = document.querySelectorAll('.kit-topbar, .kit-topbar > *, .kit-actionbar, .kit-table__row, .kit-path__list, .next-pane-actions, .kit-switcher');
    for (const row of rows) {
      const kids = [...row.children].filter(shown);
      for (let i = 0; i < kids.length; i++)
        for (let j = i + 1; j < kids.length; j++) {
          const a = kids[i].getBoundingClientRect();
          const b = kids[j].getBoundingClientRect();
          const w = Math.min(a.right, b.right) - Math.max(a.left, b.left);
          const h = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
          if (w > 1 && h > 1) out.push(`overlap in ${name(row)}: ${name(kids[i])} / ${name(kids[j])}`);
        }
    }

    // A link in a cell takes the whole cell: a press at the cell's top or bottom edge reaches it.
    for (const a of document.querySelectorAll('tbody td a[href]')) {
      const td = a.closest('td')!;
      if (!shown(a)) continue;
      const c = td.getBoundingClientRect();
      for (const y of [c.top + 3, c.bottom - 3]) {
        const hit = document.elementFromPoint(c.left + c.width / 2, y);
        if (hit && td.contains(hit) && !a.contains(hit)) out.push(`cell link is not the cell's target: ${name(a)}`);
      }
    }
    // No value is one mark, "—", in every data cell: never an empty cell or another dash.
    for (const td of document.querySelectorAll('tbody td.kit-table__cell:not(.kit-table__cell--control)')) {
      const text = (td.textContent ?? '').trim();
      if (shown(td) && (text === '' || text === '–' || text === '-') && !td.querySelector('svg, input, button')) out.push(`no-value cell is "${text}": ${name(td.parentElement!)}`);
    }

    // A collapsed `hidden="until-found"` panel keeps a zero-size box: shown() skips it.
    for (const el of document.querySelectorAll('[hidden]')) {
      if (shown(el) && el.checkVisibility()) out.push(`hidden but shown: ${name(el)}`);
    }

    // Every row text has one type style (size and spacing); names and keys in mono are their own style.
    const styles = new Map<string, string>();
    for (const el of document.querySelectorAll('.kit-row__label, .kit-row__value')) {
      if (!shown(el) || el.closest('.kit-mono') || el.querySelector('.kit-mono')) continue;
      const s = getComputedStyle(el);
      const style = `${s.fontSize} word-spacing ${s.wordSpacing} letter-spacing ${s.letterSpacing}`;
      if (!styles.has(style)) styles.set(style, name(el));
    }
    if (styles.size > 1) out.push(`row text styles differ: ${[...styles].map(([s, n]) => `${n}: ${s}`).join(' / ')}`);
    return out;
  });
}

/** The visible focus rings around the focused element: itself and every ancestor with an outline. */
async function focusRings(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    for (let el = document.activeElement; el && el !== document.body; el = el.parentElement) {
      const s = getComputedStyle(el);
      if (s.outlineStyle !== 'none' && parseFloat(s.outlineWidth) > 0) out.push(String(el.className));
    }
    return out;
  });
}

/** Writes (not GET or HEAD) whose path matches `path`: refused with a bare 403, held 2 s, or held until `release()`. Counts them. */
async function holdWrites(page: Page, path: RegExp, mode: 'refuse' | 'slow' | 'gated') {
  let count = 0;
  let release = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const handler = async (route: Route) => {
    const req = route.request();
    if (['GET', 'HEAD', 'OPTIONS'].includes(req.method()) || !path.test(new URL(req.url()).pathname)) return route.fallback();
    count += 1;
    if (mode === 'refuse') return route.fulfill({ status: 403, body: '' });
    if (mode === 'gated') await gate;
    else await new Promise((r) => setTimeout(r, 2_000));
    return route.continue().catch(() => {});
  };
  await page.route('**/*', handler);
  return { count: () => count, release, stop: () => { release(); return page.unroute('**/*', handler); } };
}

// A field sentence drops the final period (fieldSentence).
const DENIED = /^You do not have permission to do this\. Ask an administrator for access/;
const SUCCESS = /\b(added|created|saved|deleted|removed|rotated|copied|moved|enabled|disabled)\b/i;

/** A write site: what `open` prepares, then the button that sends; `field` holds typed text that must survive. */
interface WriteSite {
  name: string;
  path: RegExp;
  open: (page: Page, run: string) => Promise<{ dialog: Locator; press: Locator; field?: Locator }>;
  /** The write names storage rows: the server refuses it once, and the confirmed resend is a second write. */
  storageRows?: boolean;
}

/** A write that names storage rows: tick every row of the host dialog, then apply. */
async function confirmStorage(page: Page) {
  const ask = page.getByRole('alertdialog', { name: 'Apply the Change?' });
  await expect(ask).toBeVisible({ timeout: 30_000 });
  for (const box of await ask.getByRole('checkbox').all()) await box.check({ force: true });
  await ask.getByRole('button', { name: 'Apply Change' }).click();
}

/**
 * U1: a refused write keeps the dialog and the typed text, says why and what to do, and claims no success.
 * U2, U3: a write that has not answered shows progress (visible and announced), and a second press sends nothing.
 */
async function writeChecks(page: Page, site: WriteSite) {
  const refuse = await holdWrites(page, site.path, 'refuse');
  const a = await site.open(page, 'r');
  const typed = a.field ? await a.field.inputValue() : null;
  await a.press.click();
  await expect(page.getByText(DENIED).first(), `${site.name}: the refusal in words`).toBeVisible({ timeout: 10_000 });
  await expect(a.dialog, `${site.name}: the dialog stays`).toBeVisible();
  if (a.field) await expect(a.field, `${site.name}: the typed text stays`).toHaveValue(typed!);
  const notices = (await page.locator('.kit-toast').allTextContents()).filter((t) => !DENIED.test(t));
  expect.soft(notices, `${site.name}: no success notice`).not.toContainEqual(expect.stringMatching(SUCCESS));
  expect(refuse.count(), `${site.name}: one refused write`).toBe(1);
  await refuse.stop();

  const slow = await holdWrites(page, site.path, 'gated');
  const b = await site.open(page, 's');
  const box = (await b.press.boundingBox())!;
  // In the page: the time of the first press and of the first sign of progress (visible and announced).
  await page.evaluate(() => {
    const w = window as unknown as { pressAt: number; progressAt: number };
    w.pressAt = 0;
    w.progressAt = 0;
    document.addEventListener('pointerdown', () => (w.pressAt ||= performance.now()), { capture: true, once: true });
    const shown = (e: Element) => e.checkVisibility() && (e.textContent ?? '').trim().endsWith('…');
    const look = () => {
      const announced = document.querySelector('[aria-busy="true"]') !== null || [...document.querySelectorAll('[role="status"]')].some((e) => (e.textContent ?? '').trim() !== '');
      const visible = [...document.querySelectorAll('[role="status"], [aria-busy="true"], button:disabled')].some(shown);
      if (w.pressAt && announced && visible) w.progressAt ||= performance.now();
      if (!w.progressAt) requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
  });
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await page.keyboard.press('Enter');
  const delay = () => page.evaluate(() => {
    const w = window as unknown as { pressAt: number; progressAt: number };
    return w.progressAt ? w.progressAt - w.pressAt : null;
  });
  // The write is held: progress that shows now shows while the write has not answered.
  await expect.poll(delay, { timeout: 15_000, message: `${site.name}: progress shows while the write is pending` }).not.toBeNull();
  await expect.poll(() => slow.count(), { message: `${site.name}: the write is sent` }).toBe(1);
  slow.release();
  if (site.storageRows) await confirmStorage(page);
  await expect.poll(() => page.evaluate(() => document.querySelector('[aria-busy="true"]') === null), { timeout: 15_000 }).toBe(true);
  expect(slow.count(), `${site.name}: writes after two presses and Enter`).toBe(site.storageRows ? 2 : 1);
  await slow.stop();
}

/** Answer delete-job starts with a job that does not exist, and its cancel with `cancelled`. Counts the cancels. */
async function stubDeleteJob(page: Page, startMs = 0) {
  let cancels = 0;
  let starts = 0;
  const handler = async (route: Route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const reply = (body: unknown, status = 200) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
    if (req.method() === 'POST' && path === '/_/api/admin/jobs') {
      starts += 1;
      // A slow start: the answer comes after `startMs`.
      await new Promise((r) => setTimeout(r, startMs));
      return reply({ job_id: 999_999, id: 'maintenance:999999', not_before: Math.floor(Date.now() / 1000) + 30 }, 202);
    }
    if (req.method() === 'POST' && path === '/_/api/admin/objects/jobs/999999/cancel') {
      cancels += 1;
      return reply({ status: 'cancelled' });
    }
    if (path === '/_/api/admin/objects/jobs/999999') return reply({ job: { id: 999_999, status: 'cancelled', objects_done: 0, objects_failed: 0 }, failures: [] });
    return route.fallback();
  };
  await page.route('**/_/api/admin/**', handler);
  return { cancels: () => cancels, starts: () => starts, stop: () => page.unroute('**/_/api/admin/**', handler) };
}

/**
 * Tab through the page (at most `max` stops, until focus comes back): every stop has a visible ring
 * (on itself, an ancestor or its kit box) with 3:1 against the background, and focus never sits on <body>.
 */
async function keyboardDefects(page: Page, max = 60, key: 'Tab' | 'Shift+Tab' = 'Tab'): Promise<string[]> {
  const out: string[] = [];
  const seen = new Set<string>();
  for (let i = 0; i < max; i++) {
    await page.keyboard.press(key);
    const stop = await page.evaluate(() => {
      const el = document.activeElement;
      if (!el || el === document.body) return null;
      const id = `${el.tagName.toLowerCase()} "${(el.getAttribute('aria-label') ?? el.textContent ?? '').trim().slice(0, 40)}"`;
      // Keyboard focus shows a cut text in full (a hover title does not reach the keyboard).
      const cut = [...el.querySelectorAll('[data-truncate]'), ...(el.matches('[data-truncate]') ? [el] : [])].some((t) => t.scrollWidth > t.clientWidth + 1);
      // Focus not obscured: the focused control (for a native box or switch, its label) is the top layer at its centre.
      // No scroll here: the check sees where the browser put the focused control.
      const own = el.closest('label') ?? el;
      const box = own.getBoundingClientRect();
      const top = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
      const obscured = box.width > 1 && top !== null && !own.contains(top) && !top.contains(el);
      const rings = [el, el.parentElement, el.parentElement?.parentElement, el.closest('.kit-row'), el.closest('label')?.querySelector('.kit-checkbox__box, .kit-radio__dot') ?? null];
      // The ring someone sees: an outline on a shown element (a native box under a kit box has opacity 0).
      const seen = (r: Element) => getComputedStyle(r).opacity !== '0' && r.getBoundingClientRect().width > 1;
      const ring = rings.find((r): r is Element => !!r && seen(r) && getComputedStyle(r).outlineStyle !== 'none' && parseFloat(getComputedStyle(r).outlineWidth) > 0);
      if (!ring) return { id, ring: null, bg: '', obscured, cut };
      let bgEl: Element | null = ring.parentElement;
      let bg = 'rgb(255, 255, 255)';
      for (; bgEl; bgEl = bgEl.parentElement) {
        const c = getComputedStyle(bgEl).backgroundColor;
        // A light tint (a hover, alpha under 0.5) shows the background under it.
        const alpha = Number(/\/\s*([\d.]+)\)$|rgba\([^)]*,\s*([\d.]+)\)$/.exec(c)?.slice(1).find((v) => v !== undefined) ?? 1);
        if (c !== 'transparent' && alpha >= 0.5) {
          bg = c;
          break;
        }
      }
      return { id, ring: getComputedStyle(ring).outlineColor, bg, obscured, cut };
    });
    // <body>: Tab went past the last control to the browser, the end of the page's order.
    if (stop === null) break;
    if (seen.has(stop.id)) break;
    seen.add(stop.id);
    if (stop.obscured) out.push(`focus hidden under another layer: ${stop.id}`);
    if (stop.cut) out.push(`cut text stays cut on focus: ${stop.id}`);
    if (stop.ring === null) out.push(`no focus ring: ${stop.id}`);
    else if (contrast(stop.ring, stop.bg) < 3) out.push(`ring ${stop.ring} on ${stop.bg} (${contrast(stop.ring, stop.bg).toFixed(2)}:1): ${stop.id}`);
  }
  return out;
}

/**
 * Visible controls smaller than `min` px on a side, unless a `min` px square on their centre touches no
 * other control (the WCAG 2.5.8 spacing exception). A link inside a sentence is exempt.
 */
async function smallTargets(page: Page, min: number): Promise<string[]> {
  return page.evaluate((m) => {
    const targets: { el: Element; r: DOMRect }[] = [];
    for (const el of document.querySelectorAll('button, a[href], [role="menuitem"], [role="radio"], [role="switch"], [role="checkbox"], input:not([type="hidden"]), select')) {
      // A link inside a sentence, and anything behind a modal (hidden from the user), is exempt.
      if ((el.tagName === 'A' && el.closest('p, .kit-group__caption, .kit-erow__help')) || el.closest('[aria-hidden="true"], [inert]')) continue;
      // A native box inside a kit row or label, or a field with its label: the row, label or field is the target.
      const target = el.matches('input[type="checkbox"], input[type="radio"]')
        ? (el.closest('label, .kit-row') ?? el)
        : el.matches('input, select, textarea')
          ? (el.closest('.kit-erow__field, label') ?? el)
          : el;
      const r = target.getBoundingClientRect();
      const s = getComputedStyle(target);
      // Visually hidden (a screen reader's Dismiss button, sr-only text) is not a pointer target.
      const clipped = s.clip !== 'auto' || s.clipPath !== 'none' || s.opacity === '0';
      if (r.width <= 1 || r.height <= 1 || s.visibility === 'hidden' || s.display === 'none' || clipped || target.closest('.kit-sr-only')) continue;
      // Covered by a layer (a pane over the list): the pointer cannot hit it there.
      const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      if (top && !target.contains(top) && !top.contains(target)) continue;
      targets.push({ el, r });
    }
    const out: string[] = [];
    for (const { el, r } of targets) {
      if (r.width >= m && r.height >= m) continue;
      const cx = r.left + r.width / 2;
      const cy = r.top + r.height / 2;
      const h = m / 2;
      // The list scrolls under a fixed bottom bar: a row at its edge is not a tap conflict with the bar.
      const bar = (e: Element) => e.closest('.kit-switcher--bottom, .kit-actionbar');
      const crowded = targets.some((o) => bar(o.el) === bar(el) && o.el !== el && !o.el.contains(el) && !el.contains(o.el) && o.r.left < cx + h && o.r.right > cx - h && o.r.top < cy + h && o.r.bottom > cy - h);
      if (crowded) out.push(`${el.tagName.toLowerCase()} "${(el.getAttribute('aria-label') ?? el.textContent ?? '').trim().slice(0, 30)}" ${Math.round(r.width)}x${Math.round(r.height)}`);
    }
    return out;
  }, min);
}

/** The heights of the table rows, rounded to the pixel. */
async function rowHeights(page: Page): Promise<number[]> {
  return page.locator('tbody .kit-table__row').evaluateAll((rows) => rows.map((r) => Math.round(r.getBoundingClientRect().height)));
}

/** WCAG contrast of two computed colours, `rgb()` or `color(srgb …)` (alpha ignored). */
function contrast(a: string, b: string): number {
  const lum = (c: string) => {
    const scale = c.startsWith('color(srgb') ? 1 : 255;
    const [r, g, bl] = (c.replace('color(srgb', '').match(/[\d.]+/g) ?? []).slice(0, 3).map((v) => {
      const s = Number(v) / scale;
      return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
  };
  const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

/** The rendered fill and track colours of a progress bar at `percent` (pixels from a screenshot, not CSS). */
async function progressColours(bar: Locator, percent: number): Promise<{ fill: string; track: string }> {
  const png = (await bar.screenshot()).toString('base64');
  return bar.evaluate(async (_el, { png, percent }) => {
    const img = new Image();
    img.src = `data:image/png;base64,${png}`;
    await img.decode();
    const canvas = document.createElement('canvas');
    canvas.width = img.width;
    canvas.height = img.height;
    const ctx = canvas.getContext('2d')!;
    ctx.drawImage(img, 0, 0);
    const y = Math.floor(img.height / 2);
    const at = (x: number) => {
      const [r, g, b] = ctx.getImageData(Math.floor(x), y, 1, 1).data;
      return `rgb(${r}, ${g}, ${b})`;
    };
    return { fill: at((img.width * percent) / 200), track: at(img.width * (percent / 100 + (1 - percent / 100) / 2)) };
  }, { png, percent });
}

/** Focus lands on `target`, by real keyboard events only. */
async function expectFocused(target: import('@playwright/test').Locator, what: string) {
  await expect(target, `${what}: focus returns`).toBeFocused({ timeout: 5_000 });
}

async function axeViolations(page: Page): Promise<string[]> {
  const { violations } = await new AxeBuilder({ page }).withTags(TAGS).analyze();
  return [...violations, ...(await nameMismatches(page))].map((v) => `${v.id} (${v.impact}): ${v.nodes.slice(0, 3).map((n) => `${n.target.join(' ')} ${n.html.slice(0, 160)}`).join(', ')}`);
}

async function shoot(page: Page, testInfo: TestInfo, label: string) {
  // Nothing compares the shots: take one only to keep (RENDER_CHECK_SHOTS) or to show a failed check.
  if (!process.env.RENDER_CHECK_SHOTS && testInfo.errors.length === 0) return;
  const file = testInfo.outputPath(`${label}.png`);
  await page.screenshot({ path: file });
  await testInfo.attach(label, { path: file, contentType: 'image/png' });
  const dir = process.env.RENDER_CHECK_SHOTS;
  if (dir) {
    mkdirSync(dir, { recursive: true });
    copyFileSync(file, join(dir, basename(file)));
  }
}

// Scripts and stylesheets of the app that did not load on a page: an unstyled page then names its own cause.
const lostAssets = new WeakMap<Page, string[]>();
test.beforeEach(({ page }) => {
  const lost: string[] = [];
  lostAssets.set(page, lost);
  const asset = (url: string) => /\/_\/assets\/[^?]+\.(css|js)(\?|$)/.test(url);
  page.on('requestfailed', (r) => asset(r.url()) && lost.push(`${r.url()}: ${r.failure()?.errorText ?? 'failed'}`));
  page.on('response', (r) => asset(r.url()) && r.status() >= 400 && lost.push(`${r.url()}: HTTP ${r.status()}`));
});

/** Linked stylesheets with no rules, and app assets that failed to load. */
async function assetDefects(page: Page): Promise<string[]> {
  const empty = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLLinkElement>('link[rel="stylesheet"]')]
      .filter((l) => {
        // A sheet that failed to load throws on cssRules.
        try {
          return !l.sheet || l.sheet.cssRules.length === 0;
        } catch {
          return true;
        }
      })
      .map((l) => `no rules: ${l.href}`),
  );
  return [...empty, ...(lostAssets.get(page) ?? [])];
}

async function check(page: Page, testInfo: TestInfo, label: string) {
  // No transition or spinner mid-way: measure the settled page.
  await page.waitForFunction(() => document.getAnimations().every((a) => a.playState !== 'running' || a.effect?.getComputedTiming().iterations === Infinity));
  expect.soft(await assetDefects(page), `${label}: assets`).toEqual([]);
  expect.soft(await layoutDefects(page), `${label}: layout`).toEqual([]);
  expect.soft(await axeViolations(page), `${label}: axe`).toEqual([]);
  // One h1 and one main landmark per screen, and a tab title that names the app.
  expect.soft(await page.locator('h1').count(), `${label}: h1 count`).toBe(1);
  expect.soft(await page.locator('main').count(), `${label}: main count`).toBe(1);
  expect.soft(await page.title(), `${label}: title`).toMatch(/ — DeltaGlider/);
  expect.soft(await smallTargets(page, 24), `${label}: targets under 24 px`).toEqual([]);
  await shoot(page, testInfo, label);
}

for (const theme of THEMES) {
  for (const width of WIDTHS) {
    test(`Objects screen renders cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
      await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
      await page.setViewportSize({ width, height: 800 });
      const tag = `${theme}-${width}`;

      // 1. The listing.
      await page.goto(`/_/browse/${BUCKET}/?ui=next`);
      const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });
      await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
      await check(page, testInfo, `objects-${tag}`);
      // The bucket name shows once: in the title or in the path bar, never both.
      const named = await page.locator('.kit-topbar, .kit-path').evaluateAll(
        (els, b) => els.flatMap((el) => [...el.querySelectorAll('*')]).filter((n) => n.children.length === 0 && n.textContent?.trim() === b && n.getBoundingClientRect().width > 1).length,
        BUCKET,
      );
      expect.soft(named, `${tag}: the bucket name shows once at the bucket root`).toBe(1);
      const heights = await rowHeights(page);

      // The last row's menu opens inside the viewport.
      await page.getByRole('button', { name: 'notes.txt Menu' }).click();
      const menu = page.getByRole('menu');
      await expect(menu).toBeVisible();
      const box = await menu.boundingBox();
      expect(box, 'row menu box').not.toBeNull();
      expect.soft(box!.x >= 0 && box!.y >= 0 && box!.x + box!.width <= width && box!.y + box!.height <= 800, `row menu inside the viewport: ${JSON.stringify(box)}`).toBe(true);
      await shoot(page, testInfo, `row-menu-${tag}`);
      await page.keyboard.press('Escape');
      await expect(menu).toBeHidden();

      // 2. Selection mode.
      for (const name of ['notes.txt', 'CHANGELOG.md']) {
        await page.getByRole('checkbox', { name: `Select ${name}` }).focus();
        await page.keyboard.press('Space');
      }
      await expect(page.getByText('2 Selected')).toBeVisible();
      await expect(page.getByRole('toolbar', { name: 'Actions for Selection' })).toBeVisible();
      await check(page, testInfo, `selection-${tag}`);
      // Rows keep one height: in selection mode, selected or not.
      const selHeights = await rowHeights(page);
      expect.soft(new Set([...heights, ...selHeights]).size, `${tag}: row heights ${heights} / selection ${selHeights}`).toBe(1);
      await page.getByRole('button', { name: 'Cancel' }).click();
      await expect(page.getByText('2 Selected')).toBeHidden();

      // 3. The details pane (a deep link).
      await page.goto(`/_/browse/${BUCKET}/?object=notes.txt&ui=next`);
      const pane = page.getByRole('complementary', { name: 'notes.txt' });
      await expect(pane).toBeVisible({ timeout: 30_000 });
      await expect(pane.getByText('Content Type')).toBeVisible();
      await check(page, testInfo, `details-${tag}`);
    });
  }
}

test('Objects screen: the kit handles restyle every kit surface', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?object=notes.txt&ui=next`);
  const pane = page.getByRole('complementary', { name: 'notes.txt' });
  await expect(pane.getByText('Content Type')).toBeVisible({ timeout: 30_000 });
  const accent = 'rebeccapurple';
  await page.addStyleTag({ content: kitThemeCss({ radius: '0', accent, font: 'serif' }) });

  /** Computed `prop` of the first element that matches `selector`. */
  const css = (selector: string, prop: string) =>
    page.locator(selector).first().evaluate((el, p) => getComputedStyle(el).getPropertyValue(p), prop);
  /** How this browser computes a colour value: the reference for a background or an outline. */
  const computed = (value: string) =>
    page.evaluate((v) => {
      const probe = document.body.appendChild(document.createElement('i'));
      probe.style.backgroundColor = v;
      const out = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return out;
    }, value);

  // Radius 0: square corners on a button, a boxed group, a text field and a dialog.
  expect(await css('.kit-btn--suggested', 'border-radius')).toBe('0px');
  expect(await css('.kit-box', 'border-radius')).toBe('0px');
  await page.getByRole('button', { name: 'Filter Objects' }).click();
  expect(await css('.next-filter', 'border-radius')).toBe('0px');
  // The accent: the suggested button, the selection tint and the focus ring.
  expect(await css('.kit-btn--suggested', 'background-color')).toBe(await computed(accent));
  expect(await css('.kit-btn--suggested', 'font-family')).toBe('serif');
  // A kit button reached by the keyboard: the app-wide !important ring takes the kit colour too.
  await pane.getByRole('button', { name: 'Close Details' }).focus();
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Tab');
  const ring = await page.evaluate(() => {
    const el = document.activeElement!;
    return { kit: el.classList.contains('kit-btn'), focusVisible: el.matches(':focus-visible'), color: getComputedStyle(el).outlineColor };
  });
  expect(ring).toEqual({ kit: true, focusVisible: true, color: await computed(accent) });
  const select = page.getByRole('checkbox', { name: 'Select CHANGELOG.md' });
  await select.focus();
  await page.keyboard.press('Space');
  await expect(select).toBeChecked();
  expect(await css('.kit-table__row[data-selected]', 'background-color')).toBe(await computed(`color-mix(in srgb, ${accent} 16%, transparent)`));
  expect(await css('.kit-checkbox[data-focus-visible] .kit-checkbox__box', 'outline-color')).toBe(await computed(accent));
  // The font reaches body text and a menu that renders outside the app (the button above too).
  expect(await css('.kit-table__cell', 'font-family')).toBe('serif');
  await page.keyboard.press('Space');
  await expect(select).not.toBeChecked();
  await page.getByRole('button', { name: 'notes.txt Menu' }).click();
  await expect(page.getByRole('menu')).toBeVisible();
  expect(await css('.kit-popover', 'font-family')).toBe('serif');
  expect(await css('.kit-popover', 'border-radius')).toBe('0px');
  await page.keyboard.press('Escape');
  // A confirmation dialog: the folder delete asks first.
  await page.getByRole('checkbox', { name: 'Select app' }).check({ force: true });
  await page.getByRole('button', { name: 'Delete…' }).click();
  const dialog = page.getByRole('alertdialog', { name: /^Delete \d+ Objects?\?$/ });
  await expect(dialog).toBeVisible({ timeout: 30_000 });
  expect(await css('.kit-dialog', 'border-radius')).toBe('0px');
  expect(await css('.kit-dialog', 'font-family')).toBe('serif');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();
});

test('Objects screen: the URL holds the view, Back works, and the choice is remembered', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });

  // A folder row is a real link; Back returns to the bucket.
  const app = table.getByRole('link', { name: 'app', exact: true });
  await expect(app).toHaveAttribute('href', `/_/browse/${BUCKET}/app/?ui=next`);
  await app.click();
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/app/\\?ui=next$`));
  await expect(page.getByRole('navigation', { name: 'Location' }).getByRole('link', { name: 'app' })).toHaveAttribute('aria-current', 'page');
  await page.goBack();
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible();

  // The sort is in the URL and survives a reload.
  await page.getByRole('columnheader', { name: 'Size' }).getByRole('button').click();
  await expect(page).toHaveURL(/[?&]sort=size-asc/);
  await page.reload();
  await expect(page.getByRole('columnheader', { name: 'Size' })).toHaveAttribute('aria-sort', 'ascending');

  // An object opens the pane in the URL; Back closes it.
  await table.getByRole('link', { name: 'notes.txt' }).click();
  await expect(page).toHaveURL(/[?&]object=notes\.txt/);
  await expect(page.getByRole('complementary', { name: 'notes.txt' })).toBeVisible();
  await page.goBack();
  await expect(page.getByRole('complementary', { name: 'notes.txt' })).toBeHidden();
  await expect(page).not.toHaveURL(/object=/);

  // The choice is remembered: the classic URL now opens the Objects screen ...
  await page.goto(`/_/browse/${BUCKET}/`);
  await expect(page).toHaveURL(/[?&]ui=next/);
  await expect(table).toBeVisible();

  // ... until the main menu switches back, which is remembered too.
  await page.getByRole('button', { name: 'Main Menu' }).click();
  await page.getByRole('menuitemcheckbox', { name: 'Classic Interface' }).click();
  await expect(page).not.toHaveURL(/ui=next/);
  await page.goto(`/_/browse/${BUCKET}/`);
  await expect(page).not.toHaveURL(/ui=next/);
  await expect(page.locator('.next-app')).toHaveCount(0);

  // The classic theme list switches to the new interface, on the same page, and Classic goes back.
  await page.getByRole('button', { name: /Account menu/ }).click();
  await page.getByRole('menuitemradio', { name: 'New interface (Adwaita)' }).click();
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/\\?ui=next$`));
  await expect(table).toBeVisible();
  await page.getByRole('button', { name: 'Main Menu' }).click();
  await expect(page.getByRole('menuitemcheckbox', { name: 'New Interface (Adwaita)' })).toHaveAttribute('aria-checked', 'true');
  await page.getByRole('menuitemcheckbox', { name: 'Classic Interface' }).click();
  await expect(page).not.toHaveURL(/ui=next/);
  await expect(page.locator('.next-app')).toHaveCount(0);
});

test('Objects screen: one key is one navigation, and selection mode keeps the folder', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const folder = `/_/browse/${BUCKET}/nightly/2026/12/?ui=next`;
  await page.goto(folder);
  await expect(page.getByRole('link', { name: 'build-0001.zip' })).toBeVisible();
  const before = await page.evaluate(() => history.length);
  await page.locator('#objects-main').focus();
  await page.keyboard.press('Backspace');
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/nightly/2026/\\?ui=next$`));
  // A second handler of the same key would move again: give it the time to.
  await page.waitForTimeout(500);
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/nightly/2026/\\?ui=next$`));
  expect(await page.evaluate(() => history.length)).toBe(before + 1);

  await page.goto(folder);
  const select = page.getByRole('checkbox', { name: 'Select build-0001.zip' });
  await select.focus();
  await page.keyboard.press('Space');
  await expect(select).toBeChecked();
  await page.locator('#objects-main').focus();
  await page.keyboard.press('ArrowLeft');
  await page.waitForTimeout(500);
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/nightly/2026/12/\\?ui=next$`));
  await expect(select).toBeChecked();
});

test('Objects screen: a closed dialog, menu, pane or selection mode gives focus back', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });

  // A dialog opened from a row menu: Esc, then Cancel.
  const rowMenu = page.getByRole('button', { name: 'notes.txt Menu' });
  for (const close of ['Escape', 'Cancel'] as const) {
    await rowMenu.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('menu')).toBeVisible();
    await page.getByRole('menuitem', { name: 'Rename…' }).focus();
    await page.keyboard.press('Enter');
    const rename = page.getByRole('dialog', { name: 'Rename' });
    await expect(rename).toBeVisible();
    if (close === 'Escape') await page.keyboard.press('Escape');
    else {
      await rename.getByRole('button', { name: 'Cancel' }).focus();
      await page.keyboard.press('Enter');
    }
    await expect(rename).toBeHidden();
    await expectFocused(rowMenu, `rename dialog, ${close}`);
  }

  // The confirmation of a folder delete: Cancel has focus; Esc, then Cancel, close it.
  const folderBox = page.getByRole('checkbox', { name: 'Select app' });
  await folderBox.check({ force: true });
  for (const close of ['Escape', 'Cancel'] as const) {
    await page.getByRole('button', { name: 'Delete…' }).click();
    const ask = page.getByRole('alertdialog', { name: /^Delete \d+ Objects?\?$/ });
    await expect(ask).toBeVisible({ timeout: 30_000 });
    await expect(ask.getByRole('button', { name: 'Cancel' })).toBeFocused();
    await page.keyboard.press(close === 'Escape' ? 'Escape' : 'Enter');
    await expect(ask).toBeHidden();
  }
  await folderBox.uncheck({ force: true });
  await expect(page.getByText(/Selected$/)).toHaveCount(0);

  // About, from the main menu.
  const mainMenu = page.getByRole('button', { name: 'Main Menu' });
  await mainMenu.focus();
  await page.keyboard.press('Enter');
  await page.getByRole('menuitem', { name: 'About DeltaGlider Proxy' }).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('dialog', { name: 'DeltaGlider Proxy' })).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expectFocused(mainMenu, 'About');

  // The details pane: its Close button returns to the row that opened it.
  const link = table.getByRole('link', { name: 'notes.txt' });
  await link.focus();
  await page.keyboard.press('Enter');
  const pane = page.getByRole('complementary', { name: 'notes.txt' });
  await expect(pane).toBeVisible();
  await pane.getByRole('button', { name: 'Close Details' }).focus();
  await page.keyboard.press('Enter');
  await expect(pane).toBeHidden();
  await expectFocused(link, 'details pane');

  // Selection mode: Copy To… comes back to its button; Cancel to the box that started the mode.
  const box = page.getByRole('checkbox', { name: 'Select notes.txt' });
  await box.focus();
  await page.keyboard.press('Space');
  const copyTo = page.getByRole('button', { name: 'Copy To…' });
  await copyTo.focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expectFocused(copyTo, 'Copy To');
  await page.getByRole('button', { name: 'Cancel' }).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByText('1 Selected')).toBeHidden();
  await expectFocused(box, 'selection mode Cancel');
});

test('Objects screen: every key the shortcuts dialog lists works', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const root = new RegExp(`/_/browse/${BUCKET}/\\?ui=next$`);
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  await page.locator('#objects-main').focus();

  // ? opens the list; it names exactly the keys this test presses below.
  await page.keyboard.press('Shift+?');
  const dialog = page.getByRole('dialog', { name: 'Keyboard Shortcuts' });
  await expect(dialog).toBeVisible();
  expect(await dialog.locator('.kit-row__label').allTextContents()).toEqual([
    'Go To…',
    'Open Settings',
    'Open Help',
    'Show Keyboard Shortcuts',
    'Move Between Rows',
    'Go to the First or Last Row',
    'Open a Folder or Show Details',
    'Go Up One Folder',
    'Filter This Folder',
    'Select or Deselect the Row',
    'Extend the Selection',
    'Select All Rows',
    'Go to the Actions for the Selection',
    'Undo a Delete',
    'Leave Selection, Close Details, or Go Up',
  ]);
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();

  const cursor = () => page.locator('.kit-table__row[data-cursor]').getAttribute('data-row-key');
  const keys = await page.locator('.kit-table__row').evaluateAll((rows) => rows.map((r) => r.getAttribute('data-row-key')));
  await page.keyboard.press('ArrowDown');
  await expect.poll(cursor).toBe(keys[0]);
  await page.keyboard.press('ArrowDown');
  await expect.poll(cursor).toBe(keys[1]);
  await page.keyboard.press('ArrowUp');
  await expect.poll(cursor).toBe(keys[0]);
  await page.keyboard.press('End');
  await expect.poll(cursor).toBe(keys[keys.length - 1]);
  await page.keyboard.press('Home');
  await expect.poll(cursor).toBe(keys[0]);
  // Enter opens the first folder (app); ← and Backspace and Esc each go up one.
  for (const up of ['ArrowLeft', 'Backspace', 'Escape']) {
    await page.keyboard.press('Home');
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/app/\\?ui=next$`));
    await expect(page.getByRole('table', { name: 'Objects in app/' })).toBeVisible();
    await page.locator('#objects-main').focus();
    await page.keyboard.press(up);
    await expect(page).toHaveURL(root);
    await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible();
  }
  // → on an object shows its details; Esc closes them.
  await page.locator('#objects-main').focus();
  await page.keyboard.press('End');
  await page.keyboard.press('ArrowRight');
  await expect(page.getByRole('complementary')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('complementary')).toHaveCount(0);
  // / filters this folder.
  await page.locator('#objects-main').focus();
  await page.keyboard.press('/');
  await expect(page.getByRole('searchbox', { name: 'Filter objects in this folder' })).toBeFocused();
  await page.keyboard.press('Escape');
  // Space checks the row under the cursor, Shift+↓ extends the range, and ↓ keeps walking while rows are checked.
  await page.locator('#objects-main').focus();
  await page.keyboard.press('Home');
  await expect.poll(cursor).toBe(keys[0]);
  await page.keyboard.press('Space');
  await expect(page.getByText('1 Selected')).toBeVisible();
  await page.keyboard.press('Shift+ArrowDown');
  await expect(page.getByText('2 Selected')).toBeVisible();
  await expect.poll(cursor).toBe(keys[1]);
  await page.keyboard.press('ArrowDown');
  await expect.poll(cursor).toBe(keys[2]);
  await page.keyboard.press('Space');
  await expect(page.getByText('3 Selected')).toBeVisible();
  // A moves focus to the actions of the selection.
  await page.keyboard.press('a');
  await expect(page.getByRole('toolbar', { name: 'Actions for Selection' }).getByRole('button', { name: 'Download' })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(page.getByText('3 Selected')).toBeHidden();
  // Ctrl+Z undoes a delete while its toast shows (the job answers are stubbed, so no object goes).
  const fakeJob = await stubDeleteJob(page);
  await page.getByRole('button', { name: 'notes.txt Menu' }).click();
  await page.getByRole('menuitem', { name: 'Delete', exact: true }).click();
  await expect(page.getByRole('status').getByText('1 object deleted')).toBeVisible({ timeout: 10_000 });
  await expect(page.getByRole('status')).toContainText('Ctrl+Z');
  await page.keyboard.press('Control+z');
  await expect(page.getByRole('status').getByText('Delete undone')).toBeVisible({ timeout: 10_000 });
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible();
  await fakeJob.stop();
  // Ctrl+A from the table selects all rows; Esc leaves selection mode.
  await table.getByRole('link', { name: 'notes.txt' }).focus();
  await page.keyboard.press('Control+a');
  await expect(page.getByText(`${keys.length} Selected`)).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByText(`${keys.length} Selected`)).toBeHidden();
  // Ctrl+K opens Go To; Esc closes it.
  await page.locator('#objects-main').focus();
  await page.keyboard.press('Control+k');
  await expect(page.getByRole('dialog', { name: 'Go To' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog', { name: 'Go To' })).toBeHidden();
  await expect(page.locator('#objects-main')).toBeFocused();
  // Ctrl+/ opens Help; Ctrl+, opens Settings.
  await page.locator('#objects-main').focus();
  await page.keyboard.press('Control+/');
  await expect(page).toHaveURL(/\/_\/docs/);
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  await page.locator('#objects-main').focus();
  await page.keyboard.press('Control+,');
  await expect(page).toHaveURL(/\/_\/admin/);
});

test('Objects screen: Ctrl+/ at once after Esc in the filter stays on Help', async ({ page }) => {
  // The filter writes ?q= 200 ms after Esc; the fake clock fires that write after Ctrl+/.
  await page.clock.install();
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  await page.locator('#objects-main').focus();
  await page.keyboard.press('/');
  await expect(page.getByRole('searchbox', { name: 'Filter objects in this folder' })).toBeFocused();
  await page.clock.pauseAt(Date.now() + 60_000);
  await page.keyboard.press('Escape');
  await page.keyboard.press('Control+/');
  await expect(page).toHaveURL(/\/_\/docs/);
  await page.clock.runFor(1000);
  await expect(page).toHaveURL(/\/_\/docs/);
});

test('Objects screen: a menu opened with the pointer has no ring around it; no Sign Out without a session', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  for (const button of ['Main Menu', 'notes.txt Menu', 'Folder Menu']) {
    await page.getByRole('button', { name: button }).click();
    await expect(page.getByRole('menu')).toBeVisible();
    expect(await focusRings(page), `${button}: rings after a pointer open`).toEqual([]);
    if (button === 'Main Menu') await expect(page.getByRole('menuitem', { name: 'Sign Out' })).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('menu')).toHaveCount(0);
  }
});

test('Objects screen: Copy To… from a row menu copies that one object; the dropdown row has its ring on the row', async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  await page.getByRole('button', { name: 'notes.txt Menu' }).click();
  await page.getByRole('menuitem', { name: 'Copy To…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Copy To' });
  const bucket = dialog.getByRole('combobox', { name: 'Bucket' });
  await expect(bucket).toBeFocused();
  // A folder that differs from the source: the entry row carries no error line, so it has its usual height.
  await dialog.getByRole('textbox', { name: 'Folder' }).fill('row-copies');
  await bucket.focus();
  await page.keyboard.press('Tab');
  await page.keyboard.press('Shift+Tab');
  await expect(bucket).toBeFocused();
  const look = await bucket.evaluate((el) => ({
    border: getComputedStyle(el).borderTopWidth,
    own: getComputedStyle(el).outlineStyle,
    row: getComputedStyle(el.closest('.kit-row')!).outlineStyle,
    // The inner height: the last row of a box has no rule below it.
    height: el.closest('.kit-row')!.clientHeight,
    entry: document.querySelector('.kit-erow')!.clientHeight,
  }));
  expect(look).toEqual({ border: '0px', own: 'none', row: 'solid', height: look.entry, entry: look.entry });
  await dialog.getByRole('textbox', { name: 'Folder' }).fill('row-copies');
  await dialog.getByRole('button', { name: 'Copy 1 Object' }).click();
  await expect(page.getByRole('button', { name: 'Open Folder' })).toBeVisible({ timeout: 30_000 });
  const api = await request.newContext({ baseURL });
  expect((await api.head(`/${BUCKET}/row-copies/notes.txt`)).ok()).toBe(true);
  await api.delete(`/${BUCKET}/row-copies/notes.txt`);
  await api.dispose();
  await expect(page.getByText(/Selected$/)).toHaveCount(0);
});

test('Objects screen: a refused, a doubled and a slow write', async ({ page, baseURL }) => {
  test.setTimeout(180_000);
  await page.setViewportSize({ width: 1280, height: 800 });
  // Each run works on an object of its own (a slow write goes through).
  const put = async (key: string) => {
    const api = await request.newContext({ baseURL });
    expect((await api.put(`/${BUCKET}/${key}`, { data: Buffer.alloc(1_000, 1) })).ok()).toBe(true);
    await api.dispose();
  };
  const rowMenu = async (p: Page, run: string, item: string) => {
    const key = `w-${run}-${Date.now().toString(36)}.txt`;
    await put(key);
    await p.goto(`/_/browse/${BUCKET}/?ui=next`);
    await p.getByRole('button', { name: `${key} Menu` }).click({ timeout: 30_000 });
    await p.getByRole('menuitem', { name: item }).click();
    return key;
  };
  // Start the session first: the refusal below matches its POST too.
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  for (const [item, verb] of [['Copy To…', 'Copy'], ['Move To…', 'Move']] as const)
    await writeChecks(page, {
      name: item,
      path: /^\/_\/api\//,
      open: async (p, run) => {
        await rowMenu(p, run, item);
        const dialog = p.getByRole('dialog', { name: item.replace('…', '') });
        const field = dialog.getByRole('textbox', { name: 'Folder' });
        await field.fill(`w-dest-${run}`);
        return { dialog, press: dialog.getByRole('button', { name: `${verb} 1 Object` }), field };
      },
    });
});

test('Objects screen: delete with Undo: a double press starts one job; a slow start hides the rows at once', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  // Stubbed job answers: no real delete runs.
  const fakeJob = await stubDeleteJob(page, 2_000);
  await page.getByRole('checkbox', { name: 'Select notes.txt' }).check({ force: true });
  await page.getByRole('toolbar', { name: 'Actions for Selection' }).getByRole('button', { name: 'Delete', exact: true }).dblclick();
  await expect(table.getByRole('link', { name: 'notes.txt' }), 'the row goes before the answer').toHaveCount(0, { timeout: 1_000 });
  await expect(page.getByRole('status').getByText('1 object deleted')).toBeVisible({ timeout: 10_000 });
  expect(fakeJob.starts(), 'one job for a double press').toBe(1);
  await page.getByRole('status').getByRole('button', { name: 'Undo' }).click();
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 10_000 });
  expect(fakeJob.cancels(), 'one cancel').toBe(1);
  await fakeJob.stop();
});

/** Upload… opens the dialog, Select Files… the chooser; the dialog lists the files, Upload sends them. */
async function uploadViaDialog(page: Page, files: { name: string; mimeType: string; buffer: Buffer }[], opts: { keyboard?: boolean; checkDialog?: () => Promise<void>; asks?: boolean } = {}) {
  const upload = page.getByRole('button', { name: /^Upload/ }).first();
  if (opts.keyboard) {
    await upload.focus();
    await page.keyboard.press('Enter');
  } else {
    await upload.click({ timeout: 30_000 });
  }
  const dialog = page.getByRole('dialog', { name: 'Upload Files' });
  await expect(dialog).toBeVisible();
  const select = dialog.getByRole('button', { name: 'Select Files…' });
  if (opts.keyboard) {
    for (let i = 0; i < 6 && !(await select.evaluate((b) => b === document.activeElement)); i++) await page.keyboard.press('Tab');
    await expect(select).toBeFocused();
  }
  const chooser = page.waitForEvent('filechooser');
  if (opts.keyboard) await page.keyboard.press('Enter');
  else await select.click();
  await (await chooser).setFiles(files);
  const send = dialog.getByRole('button', { name: /^Upload \d/ });
  await expect(send).toBeEnabled();
  await opts.checkDialog?.();
  if (opts.keyboard) {
    await send.focus();
    await page.keyboard.press('Enter');
  } else {
    await send.click();
  }
  // A question about an existing name keeps the dialog behind it until it is answered.
  if (!opts.asks) await expect(dialog).toHaveCount(0);
}

/** Controls whose hit area is under 44 px on a side: a press 21 px from the centre misses them. */
async function smallTouchTargets(page: Page, within?: string): Promise<string[]> {
  return page.evaluate((within) => {
    const out: string[] = [];
    for (const el of (within ? document.querySelector(within) ?? document.body : document).querySelectorAll('button, a[href], summary, [role="menuitem"], [role="option"], input:not([type="hidden"]), select')) {
      if (el.closest('[aria-hidden="true"], [inert], .kit-sr-only') || (el.tagName === 'A' && el.closest('p, .kit-group__caption, .kit-erow__help'))) continue;
      const target = el.matches('input[type="checkbox"], input[type="radio"]') ? (el.closest('label, .kit-row') ?? el) : el.matches('input, select') ? (el.closest('.kit-row, label') ?? el) : el;
      const r = target.getBoundingClientRect();
      const s = getComputedStyle(target);
      // Visually hidden (react-aria's Dismiss button sits in a clipped 1 px box).
      const clipped = (e: Element | null): boolean => !!e && e !== document.body && (getComputedStyle(e).clip !== 'auto' || getComputedStyle(e).clipPath !== 'none' || clipped(e.parentElement));
      if (r.width <= 1 || r.height <= 1 || s.visibility === 'hidden' || s.opacity === '0' || clipped(target)) continue;
      const cx = r.left + r.width / 2;
      const cy = r.top + r.height / 2;
      const top = document.elementFromPoint(cx, cy);
      if (!top || !(target.contains(top) || top.contains(target))) continue;
      // The visible box: the viewport cut by each scrolling ancestor (a point past the fold of <main> is not a miss).
      let view = { l: 0, t: 0, r: innerWidth, b: innerHeight };
      for (let a = target.parentElement; a && a !== document.body; a = a.parentElement) {
        if (!/(auto|scroll)/.test(getComputedStyle(a).overflow)) continue;
        const c = a.getBoundingClientRect();
        view = { l: Math.max(view.l, c.left), t: Math.max(view.t, c.top), r: Math.min(view.r, c.right), b: Math.min(view.b, c.bottom) };
      }
      const miss = [[cx - 21, cy], [cx + 21, cy], [cx, cy - 21], [cx, cy + 21]].filter(([x, y]) => {
        // The end edges are outside: elementFromPoint answers null on x = innerWidth or y = innerHeight.
        if (x < view.l || y < view.t || x >= view.r || y >= view.b) return false;
        const hit = document.elementFromPoint(x, y);
        return !hit || !target.contains(hit);
      });
      if (miss.length > 0) out.push(`${el.tagName.toLowerCase()}.${String(target.className).trim().split(/\s+/)[0]} "${(el.getAttribute('aria-label') ?? el.textContent ?? '').trim().slice(0, 30)}" ${Math.round(r.width)}×${Math.round(r.height)}`);
    }
    return out;
  }, within);
}

test('Objects screen: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
  const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
  const page = await ctx.newPage();
  expect(await page.evaluate(() => matchMedia('(pointer: coarse)').matches)).toBe(true);
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  expect.soft(await smallTouchTargets(page), 'listing').toEqual([]);
  await page.getByRole('button', { name: 'notes.txt Menu' }).click();
  await expect(page.getByRole('menu')).toBeVisible();
  expect.soft(await smallTouchTargets(page), 'row menu').toEqual([]);
  await page.keyboard.press('Escape');
  await page.goto(`/_/browse/${BUCKET}/?object=notes.txt&ui=next`);
  await expect(page.getByRole('complementary', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  expect.soft(await smallTouchTargets(page), 'details').toEqual([]);
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await page.getByRole('checkbox', { name: 'Select notes.txt' }).check({ force: true });
  await expect(page.getByText('1 Selected')).toBeVisible();
  expect.soft(await smallTouchTargets(page), 'selection mode').toEqual([]);

  // The dialogs and the upload list of #211.
  const dialogs: [string, string, string][] = [
    ['notes.txt Menu', 'Share…', 'Share Link'],
    ['Folder Menu', 'New Folder…', 'New Folder'],
    ['notes.txt Menu', 'Rename…', 'Rename'],
  ];
  for (const [menu, item, title] of dialogs) {
    await page.goto(`/_/browse/${BUCKET}/?ui=next`);
    await page.getByRole('button', { name: menu, exact: true }).click({ timeout: 30_000 });
    await page.getByRole('menuitem', { name: item }).click();
    await expect(page.getByRole('dialog', { name: title })).toBeVisible();
    expect.soft(await smallTouchTargets(page), title).toEqual([]);
  }
  // Its own bucket: the upload changes no listing another test reads.
  expect([200, 409]).toContain((await page.request.put(`/${BUCKET}-touch`)).status());
  await page.goto(`/_/browse/${BUCKET}-touch/?ui=next`);
  await uploadViaDialog(page, [{ name: 'touch-upload.txt', mimeType: 'text/plain', buffer: Buffer.from('t') }], { checkDialog: async () => expect.soft(await smallTouchTargets(page), 'upload dialog').toEqual([]) });
  await expect(page.getByRole('button', { name: 'Remove touch-upload.txt' })).toBeVisible({ timeout: 30_000 });
  // The toast of the finished upload covers the top of a short list: its buttons are checked on their own, then it closes.
  expect.soft(await smallTouchTargets(page, '.kit-toast'), 'upload toast').toEqual([]);
  await page.locator('.kit-toast').getByRole('button', { name: 'Close', exact: true }).click();
  await expect(page.locator('.kit-toast')).toHaveCount(0);
  expect.soft(await smallTouchTargets(page), 'upload list').toEqual([]);
  await ctx.close();
});

test('390 px: a toast sits above the view switcher and above the action bar, not on them', async ({ browser, baseURL }) => {
  const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
  const page = await ctx.newPage();
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
  /** The toast and the bar must not overlap; the bar's links stay what a press at their centre hits. */
  const clear = async (bar: string, what: string) => {
    const toast = page.locator('.kit-toast');
    await expect(toast, `${what}: a toast shows`).toBeVisible();
    const t = (await toast.boundingBox())!;
    const b = (await page.locator(bar).boundingBox())!;
    expect(t.y + t.height, `${what}: the toast ends above the bar`).toBeLessThanOrEqual(b.y);
    expect(t.y, `${what}: the toast is on screen`).toBeGreaterThanOrEqual(0);
    const hit = await page.locator(bar).locator('a, button').first().evaluate((el) => {
      const r = el.getBoundingClientRect();
      const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return top !== null && el.contains(top);
    });
    expect(hit, `${what}: the first control of the bar is not covered`).toBe(true);
  };
  await page.getByRole('button', { name: 'notes.txt Menu' }).click();
  await page.getByRole('menuitem', { name: 'Copy Path' }).click();
  await clear('.kit-switcher--bottom', 'view switcher');
  await page.getByRole('button', { name: 'Close', exact: true }).click();
  // The action bar comes while the toast is up: the toast follows it.
  await page.getByRole('button', { name: 'notes.txt Menu' }).click();
  await page.getByRole('menuitem', { name: 'Copy Path' }).click();
  await page.getByRole('checkbox', { name: 'Select notes.txt' }).check({ force: true });
  await expect(page.getByRole('toolbar', { name: 'Actions for Selection' })).toBeVisible();
  await clear('.kit-actionbar', 'action bar');
  await ctx.close();
});

// The tablet width shows the sidebar tree and the header links: they are touch targets too.
const TABLET_PAGES = [
  `/_/browse/${BUCKET}/?ui=next`,
  '/_/admin/storage/backends?ui=next',
  '/_/admin/access/users?ui=next',
  '/_/admin/access/groups?ui=next',
  '/_/admin/access/sessions?ui=next',
  '/_/admin/diagnostics/audit?ui=next',
  '/_/admin/jobs?ui=next',
  '/_/admin/diagnostics/logs?ui=next',
  '/_/admin/storage/replication?ui=next',
  '/_/admin/storage/lifecycle?ui=next',
  '/_/admin/access/credentials?ui=next',
  '/_/admin/access/admission?ui=next',
  '/_/admin/integrations/event-delivery?ui=next',
  '/_/admin/dashboard?ui=next',
];
test('1024 px with a touch screen: the sidebar, the header and every control have a 44 px target', async ({ browser, baseURL }) => {
  const ctx = await browser.newContext({ baseURL, viewport: { width: 1024, height: 800 }, hasTouch: true });
  const page = await ctx.newPage();
  expect(await page.evaluate(() => matchMedia('(pointer: coarse)').matches)).toBe(true);
  await signIn(page, TABLET_PAGES[1]);
  for (const url of TABLET_PAGES) {
    await page.goto(url);
    await expect(page.getByRole('main')).toBeVisible({ timeout: 30_000 });
    await page.waitForLoadState('networkidle');
    expect.soft(await smallTouchTargets(page), url).toEqual([]);
  }
  await ctx.close();
});

const EMPTY = `${BUCKET}-empty`;
/** Route matcher: the object listing of `bucket` (path-style ListObjectsV2). */
const listingOf = (bucket: string) => (url: URL) => url.pathname.replace(/\/$/, '') === `/${bucket}` && url.searchParams.has('list-type');
// One function: page.unroute() matches the handler by identity.
const LISTING = listingOf(BUCKET);

test.describe('Objects states', () => {
  test.beforeAll(async ({ playwright, baseURL }) => {
    const api = await playwright.request.newContext({ baseURL });
    expect((await api.put(`/${EMPTY}`)).ok()).toBe(true);
    await api.dispose();
  });
  test.afterAll(async ({ playwright, baseURL }) => {
    const api = await playwright.request.newContext({ baseURL });
    await api.delete(`/${EMPTY}`);
    await api.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Objects states render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        const main = page.getByRole('main');

        // An empty bucket, and a bucket that does not exist.
        await page.goto(`/_/browse/${EMPTY}/?ui=next`);
        await expect(main.getByText('Empty Bucket')).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `objects-empty-${tag}`);
        await page.goto(`/_/browse/${BUCKET}-missing/?ui=next`);
        await expect(main.getByText(`No Bucket Named “${BUCKET}-missing”`)).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `objects-missing-${tag}`);

        // Loading: the listing waits until the check is done.
        let release = () => {};
        const held = new Promise<void>((r) => (release = r));
        await page.route(LISTING, async (route) => {
          await held;
          // A request the page dropped meanwhile (a new navigation) needs nothing more.
          await route.continue().catch(() => {});
        });
        await page.goto(`/_/browse/${BUCKET}/?ui=next`);
        await expect(main.getByRole('progressbar').or(main.getByRole('status'))).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `objects-loading-${tag}`);
        release();
        await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
        await page.unroute(LISTING);

        // A failed listing (500, then a dropped connection) says so and recovers with Retry.
        for (const fail of ['500', 'network'] as const) {
          await page.route(LISTING, (route) =>
            fail === '500'
              ? route.fulfill({ status: 500, contentType: 'application/xml', body: '<Error><Code>InternalError</Code><Message>boom</Message></Error>' })
              : route.abort('connectionreset'),
          );
          await page.goto(`/_/browse/${BUCKET}/?ui=next`);
          await expect(main.getByText('Objects Cannot Be Listed')).toBeVisible({ timeout: 30_000 });
          await check(page, testInfo, `objects-error-${fail}-${tag}`);
          await page.unroute(LISTING);
          await main.getByRole('button', { name: 'Retry' }).click();
          await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
        }

        // Keyboard only: every tab stop shows a ring of 3:1, and focus never falls to <body>.
        await page.locator('#objects-main').focus();
        expect.soft(await keyboardDefects(page), `${tag}: Objects tab stops`).toEqual([]);

        // The filter with no match, the folder menu and the main menu.
        await main.getByRole('link', { name: 'notes.txt' }).focus();
        await page.keyboard.press('/');
        await expect(page.getByRole('searchbox', { name: 'Filter objects in this folder' })).toBeFocused();
        await page.keyboard.type('zzz');
        await expect(main.getByText('No Results Found')).toBeVisible();
        await check(page, testInfo, `objects-no-results-${tag}`);
        await page.keyboard.press('Escape');
        await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible();

        // The filter matches names, not keys: in app/ the query "app" matches no folder name.
        await page.goto(`/_/browse/${BUCKET}/app/?q=app&ui=next`);
        await expect(main.getByText('No Results Found')).toBeVisible({ timeout: 30_000 });
        // A cut listing (each next page empty and cut again): a filter there says its result is partial.
        const APP = (url: URL) => listingOf(BUCKET)(url) && url.searchParams.get('prefix') === 'app/';
        const more = '<IsTruncated>true</IsTruncated><NextContinuationToken>more</NextContinuationToken>';
        const cut = async (route: Route) => {
          if (new URL(route.request().url()).searchParams.has('continuation-token'))
            return route.fulfill({ contentType: 'application/xml', body: `<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">${more}</ListBucketResult>` });
          const res = await route.fetch();
          await route.fulfill({ response: res, body: (await res.text()).replace('<IsTruncated>false</IsTruncated>', more) });
        };
        await page.route(APP, cut);
        await page.reload();
        await expect(main.getByText('No Match in the Listed Entries')).toBeVisible({ timeout: 30_000 });
        await expect(main.getByText('No Results Found')).toHaveCount(0);
        await check(page, testInfo, `objects-no-match-partial-${tag}`);
        await page.goto(`/_/browse/${BUCKET}/app/?q=v1.0.1&ui=next`);
        await expect(main.getByRole('link', { name: 'v1.0.1' })).toBeVisible({ timeout: 30_000 });
        await expect(main.getByText(/^Partial result: the filter sees only the first 10,000 entries/)).toBeVisible();
        await check(page, testInfo, `objects-partial-${tag}`);
        await page.unroute(APP, cut);
        await page.goto(`/_/browse/${BUCKET}/?ui=next`);
        await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
        for (const menu of ['Folder Menu', 'Main Menu']) {
          await page.getByRole('button', { name: menu }).click();
          await expect(page.getByRole('menu')).toBeVisible();
          await check(page, testInfo, `objects-${menu.split(' ')[0].toLowerCase()}-menu-${tag}`);
          await page.keyboard.press('Escape');
          await expect(page.getByRole('menu')).toBeHidden();
          await expectFocused(page.getByRole('button', { name: menu }), menu);
        }

        // The sidebar: a drawer on a narrow page.
        const drawerButton = page.getByRole('button', { name: 'Buckets', exact: true });
        if (await drawerButton.isVisible()) {
          await drawerButton.click();
          await expect(page.getByRole('navigation', { name: 'Buckets' }).or(page.getByRole('dialog'))).toBeVisible();
          await check(page, testInfo, `objects-drawer-${tag}`);
          await page.keyboard.press('Escape');
          await expectFocused(drawerButton, 'Buckets drawer');
        }

        // The details pane: focus moves through it and never hides under it.
        await page.goto(`/_/browse/${BUCKET}/?object=notes.txt&ui=next`);
        const pane = page.getByRole('complementary', { name: 'notes.txt' });
        await expect(pane.getByText('Content Type')).toBeVisible({ timeout: 30_000 });
        for (const key of ['Tab', 'Shift+Tab'] as const) {
          await pane.getByRole('button', { name: 'Close Details' }).focus();
          expect.soft(await keyboardDefects(page, 60, key), `${tag}: details pane ${key} stops`).toEqual([]);
        }
        await page.goto(`/_/browse/${BUCKET}/?ui=next`);
        await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });

        // Copy To, Move To and Delete of a selection: focus starts on the first field.
        await page.getByRole('checkbox', { name: 'Select notes.txt' }).focus();
        await page.keyboard.press('Space');
        for (const verb of ['Copy', 'Move'] as const) {
          await page.getByRole('button', { name: `${verb} To…` }).click();
          const dialog = page.getByRole('dialog', { name: `${verb} To` });
          await expect(dialog.getByRole('combobox', { name: 'Bucket' })).toBeFocused();
          await expect(dialog.getByRole('button', { name: `${verb} 1 Object` })).toBeVisible();
          await check(page, testInfo, `objects-${verb.toLowerCase()}-to-${tag}`);
          await page.keyboard.press('Escape');
          await expect(dialog).toBeHidden();
        }
        // A selection with a folder asks first; objects alone go with Undo.
        await page.getByRole('checkbox', { name: 'Select docs' }).focus();
        await page.keyboard.press('Space');
        await page.getByRole('toolbar', { name: 'Actions for Selection' }).getByRole('button', { name: 'Delete…' }).click();
        await expect(page.getByRole('alertdialog')).toBeVisible();
        await check(page, testInfo, `objects-bulk-delete-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('alertdialog')).toHaveCount(0);
        await page.keyboard.press('Escape');

        // Delete with Undo: the row goes, the toast is announced, Ctrl+Z brings the row back.
        // The job answers are stubbed here, so a slow check never lets a real delete run.
        const fakeJob = await stubDeleteJob(page);
        const status = page.getByRole('status').filter({ hasText: /deleted|undone/ });
        await page.getByRole('button', { name: 'notes.txt Menu' }).click();
        await page.getByRole('menuitem', { name: 'Delete', exact: true }).click();
        await expect(page.getByRole('status').getByText('1 object deleted')).toBeVisible({ timeout: 10_000 });
        await expect(main.getByRole('link', { name: 'notes.txt' })).toHaveCount(0);
        await expect.poll(() => page.evaluate(() => document.activeElement?.closest('tr') !== null), { message: 'focus on a row' }).toBe(true);
        await check(page, testInfo, `objects-delete-undo-${tag}`);
        await page.keyboard.press('ControlOrMeta+z');
        await expect(status.getByText('Delete undone')).toBeVisible({ timeout: 10_000 });
        await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible();
        expect(fakeJob.cancels(), 'one cancel').toBe(1);
        await fakeJob.stop();

        // A delete that the server refuses (403) says so with no Retry, and the row stays.
        const refuse = await holdWrites(page, /^\/_\/api\/admin\/jobs$/, 'refuse');
        await page.getByRole('button', { name: 'notes.txt Menu' }).click();
        await page.getByRole('menuitem', { name: 'Delete', exact: true }).click();
        await expect(page.getByRole('status').getByText(/^Nothing was deleted\. /)).toBeVisible({ timeout: 10_000 });
        await expect(page.getByRole('status').getByRole('button', { name: 'Retry' })).toHaveCount(0);
        await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible();
        await check(page, testInfo, `objects-delete-not-sent-${tag}`);
        await refuse.stop();
        expect(refuse.count(), 'one refused start').toBe(1);
      });
    }
  }

  test('Objects: 200% zoom, reduced motion and forced colours', async ({ browser, baseURL }, testInfo) => {
    // 200% zoom of a 1280 px window: 640 CSS px at a device pixel ratio of 2.
    const zoomed = await browser.newContext({ baseURL, viewport: { width: 640, height: 400 }, deviceScaleFactor: 2 });
    const page = await zoomed.newPage();
    await page.goto(`/_/browse/${BUCKET}/?ui=next`);
    await expect(page.getByRole('main').getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
    await check(page, testInfo, 'objects-zoom-200');
    await page.goto(`/_/browse/${BUCKET}/?object=notes.txt&ui=next`);
    await expect(page.getByRole('complementary', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
    await check(page, testInfo, 'details-zoom-200');

    // Reduced motion: a menu and a dialog open with no animation longer than 10 ms.
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.goto(`/_/browse/${BUCKET}/?ui=next`);
    await page.getByRole('button', { name: 'Main Menu' }).click();
    // A spinner (an endless, slowed animation) is not a transition.
    const longest = () =>
      page.evaluate(() => Math.max(0, ...document.getAnimations().filter((a) => a.effect?.getComputedTiming().iterations !== Infinity).map((a) => Number(a.effect?.getComputedTiming().duration) || 0)));
    expect.soft(await longest(), 'menu animation under reduced motion').toBeLessThanOrEqual(10);
    await page.getByRole('menuitem', { name: 'About DeltaGlider Proxy' }).click();
    expect.soft(await longest(), 'dialog animation under reduced motion').toBeLessThanOrEqual(10);
    await page.keyboard.press('Escape');

    // Forced colours: a focused kit button and a check box still show.
    await page.emulateMedia({ forcedColors: 'active', reducedMotion: 'reduce' });
    await page.locator('#objects-main').focus();
    expect.soft(await keyboardDefects(page, 12), 'forced colours tab stops').toEqual([]);
    const box = await page.locator('.kit-checkbox__box').first().evaluate((b) => getComputedStyle(b).borderTopStyle + ' ' + getComputedStyle(b).borderTopWidth);
    expect.soft(box, 'check box border in forced colours').not.toMatch(/^none|0px$/);
    await shoot(page, testInfo, 'objects-forced-colors');
    await zoomed.close();
  });

  test('Objects: upload, download, copy with Open Folder, and delete keeps focus on a row', async ({ page }) => {
    // The delete job waits 30 s before it runs.
    test.setTimeout(120_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    const main = page.getByRole('main');
    await page.goto(`/_/browse/${BUCKET}/docs/?ui=next`);
    await expect(main.getByRole('link', { name: 'readme.md' })).toBeVisible({ timeout: 30_000 });

    // Upload… uploads here: the file picker, then the row in the listing. The name check is a listing, so no 404 shows in the console.
    const notFound: string[] = [];
    page.on('response', (r) => {
      if (r.status() === 404) notFound.push(`${r.request().method()} ${r.url()}`);
    });
    await uploadViaDialog(page, [{ name: 'überblick 概要.txt', mimeType: 'text/plain', buffer: Buffer.from('hello') }]);
    await expect(page.getByText('“überblick 概要.txt” uploaded')).toBeVisible({ timeout: 30_000 });
    await expect(main.getByRole('link', { name: 'überblick 概要.txt' })).toBeVisible({ timeout: 30_000 });
    // The folder is on screen: the toast has no Open Folder.
    await expect(page.getByRole('button', { name: 'Open Folder' })).toHaveCount(0);
    expect(notFound, 'an upload to a new name answers no 404').toEqual([]);
    await page.getByRole('button', { name: 'Clear Finished' }).click();
    const s3 = await request.newContext({ baseURL: new URL(page.url()).origin });
    expect(await (await s3.get(`/${BUCKET}/docs/${encodeURIComponent('überblick 概要.txt')}`)).text()).toBe('hello');

    // Download from the row menu.
    await page.getByRole('button', { name: 'readme.md Menu' }).click();
    const download = page.waitForEvent('download');
    await page.getByRole('menuitem', { name: 'Download' }).click();
    expect((await download).suggestedFilename()).toBe('readme.md');

    // Copy to another folder: the toast opens it.
    await page.getByRole('checkbox', { name: 'Select überblick 概要.txt' }).focus();
    await page.keyboard.press('Space');
    await page.getByRole('button', { name: 'Copy To…' }).click();
    const dialog = page.getByRole('dialog', { name: 'Copy To' });
    await dialog.getByRole('textbox', { name: 'Folder' }).fill('copies/');
    await dialog.getByRole('button', { name: 'Copy 1 Object' }).click();
    const open = page.getByRole('button', { name: 'Open Folder' });
    await expect(open).toBeVisible({ timeout: 30_000 });
    await open.click();
    await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/copies/\\?ui=next$`));
    await expect(main.getByRole('link', { name: 'überblick 概要.txt' })).toBeVisible({ timeout: 30_000 });

    // Delete, then Undo by keyboard: the server keeps the object past the wait.
    await page.goto(`/_/browse/${BUCKET}/docs/?ui=next`);
    const head = () => s3.head(`/${BUCKET}/docs/${encodeURIComponent('überblick 概要.txt')}`).then((r) => r.status());
    await page.getByRole('button', { name: 'überblick 概要.txt Menu' }).click();
    const started = page.waitForResponse((r) => r.request().method() === 'POST' && new URL(r.url()).pathname === '/_/api/admin/jobs');
    await page.getByRole('menuitem', { name: 'Delete', exact: true }).click();
    const job = (await (await started).json()) as { job_id: number };
    await expect(page.getByRole('status').getByText('1 object deleted')).toBeVisible({ timeout: 10_000 });
    await page.keyboard.press('ControlOrMeta+z');
    await expect(page.getByRole('status').getByText('Delete undone')).toBeVisible({ timeout: 10_000 });
    await expect(main.getByRole('link', { name: 'überblick 概要.txt' })).toBeVisible();
    // The server job ends cancelled (a terminal state: it never starts), not merely later than the wait.
    const jobStatus = async () => ((await (await page.request.get(`/_/api/admin/objects/jobs/${job.job_id}`)).json()) as { job: { status: string } }).job.status;
    await expect.poll(jobStatus, { timeout: 15_000, message: 'the undone delete job' }).toBe('cancelled');
    expect(await head(), 'an undone delete never runs').toBe(200);

    // Delete from a row menu: focus goes to a row of the list, never to the page body.
    const rowMenu = page.getByRole('button', { name: 'überblick 概要.txt Menu' });
    await rowMenu.focus();
    await page.keyboard.press('Enter');
    await page.getByRole('menuitem', { name: 'Delete', exact: true }).focus();
    await page.keyboard.press('Enter');
    await expect(main.getByRole('link', { name: 'überblick 概要.txt' })).toHaveCount(0, { timeout: 30_000 });
    await expect.poll(() => page.evaluate(() => document.activeElement?.closest('tr') !== null)).toBe(true);
    // No Undo: the server deletes the object after the wait, and the row stays away.
    expect(await head(), 'kept during the wait').toBe(200);
    await expect.poll(head, { timeout: 50_000, message: 'deleted after the wait' }).toBe(404);
    await expect(main.getByRole('link', { name: 'überblick 概要.txt' })).toHaveCount(0);
    await s3.delete(`/${BUCKET}/copies/${encodeURIComponent('überblick 概要.txt')}`);
    await s3.dispose();
  });
});

// The object workflow of the new screen (#211): share links, new folders, rename, preview, upload.
const WF = `${BUCKET}-wf`;
const WF_BASE = Buffer.from(Array.from({ length: 300_000 }, (_, i) => (i * 7919) % 251));
const WF_KEYS: Record<string, string | Buffer> = {
  'notes.txt': 'hello from the workflow bucket\n',
  'other.txt': 'another object\n',
  'Case.txt': 'a name in mixed case\n',
  // Two near-equal archives: the second is stored as a delta of the first.
  'deltas/app-1.0.tar': WF_BASE,
  'deltas/app-1.1.tar': Buffer.concat([WF_BASE.subarray(0, 150_000), Buffer.from('a change'), WF_BASE.subarray(150_008)]),
};
// Preview files, each with the content type the browser gets back. The script ones must never run.
const WF_PREVIEW: Record<string, [string, string | Buffer]> = {
  'preview/config.json': ['application/json', '{"name":"demo","replicas":3,"tags":["a","b"]}'],
  'preview/script.txt': ['text/plain', '<script>window.__previewRan = true</script>\n<img src=x onerror="window.__previewRan = true">\n'],
  'preview/script.svg': ['image/svg+xml', '<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" onload="window.__previewRan = true"><script>window.__previewRan = true</script><rect width="120" height="80" fill="teal"/></svg>'],
  'preview/dot.png': ['image/png', Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64')],
  'preview/big.txt': ['text/plain', 'x'.repeat(600 * 1024)],
};

test.describe('Objects workflow', () => {
  test.beforeAll(async ({ playwright, baseURL }) => {
    const api = await playwright.request.newContext({ baseURL });
    expect((await api.put(`/${WF}`)).ok()).toBe(true);
    for (const [key, data] of Object.entries(WF_KEYS)) expect((await api.put(`/${WF}/${key}`, { data })).ok()).toBe(true);
    for (const [key, [type, data]] of Object.entries(WF_PREVIEW))
      expect((await api.put(`/${WF}/${key}`, { data, headers: { 'Content-Type': type } })).ok()).toBe(true);
    await api.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Objects workflow states render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await page.goto(`/_/browse/${WF}/?ui=next`);
        await expect(page.getByRole('main').getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });

        // Share Link from a row menu: the lifetimes, then a custom one that is too long; Esc gives focus back.
        const rowMenu = page.getByRole('button', { name: 'notes.txt Menu' });
        await rowMenu.click();
        await page.getByRole('menuitem', { name: 'Share…' }).click();
        const share = page.getByRole('dialog', { name: 'Share Link' });
        await expect(share.getByRole('radio', { name: '24 hours' })).toBeFocused();
        await check(page, testInfo, `objects-share-${tag}`);
        expect.soft(await keyboardDefects(page, 20), `${tag}: Share Link tab stops`).toEqual([]);
        await share.locator('label').filter({ hasText: 'Custom' }).click();
        await share.getByRole('textbox', { name: 'Duration' }).fill('8');
        await share.getByRole('combobox', { name: 'Unit' }).selectOption('days');
        await expect(share.getByText('A link works for 7 days at most')).toBeVisible();
        await check(page, testInfo, `objects-share-custom-${tag}`);
        await escapeDiscarding(page);
        await expect(share).toBeHidden();
        await expectFocused(rowMenu, 'Share Link');

        // New Folder from the Folder Menu: empty, then a name it refuses; Esc gives focus back.
        const folderMenu = page.getByRole('button', { name: 'Folder Menu', exact: true });
        await folderMenu.click();
        await page.getByRole('menuitem', { name: 'New Folder…' }).click();
        const newFolder = page.getByRole('dialog', { name: 'New Folder' });
        await expect(newFolder.getByRole('textbox', { name: 'Name' })).toBeFocused();
        await check(page, testInfo, `objects-new-folder-${tag}`);
        await page.keyboard.type('a/b');
        await expect(newFolder.getByText('A folder name cannot hold “/”')).toBeVisible();
        await check(page, testInfo, `objects-new-folder-error-${tag}`);
        await escapeDiscarding(page);
        await expect(newFolder).toBeHidden();
        await expectFocused(folderMenu, 'New Folder');

        // Rename from a row menu: the stem is selected; a taken name asks in the dialog; Esc gives focus back.
        await rowMenu.click();
        await page.getByRole('menuitem', { name: 'Rename…' }).click();
        const rename = page.getByRole('dialog', { name: 'Rename' });
        await expect(rename.getByRole('textbox', { name: 'Name' })).toBeFocused();
        await check(page, testInfo, `objects-rename-${tag}`);
        await page.keyboard.type('other');
        await page.keyboard.press('Enter');
        await expect(rename.getByText('An object named “other.txt” already exists here. Rename replaces it')).toBeVisible();
        await expect(rename.getByRole('button', { name: 'Replace Object' })).toBeVisible();
        await check(page, testInfo, `objects-rename-replace-${tag}`);
        await escapeDiscarding(page);
        await expect(rename).toBeHidden();
        await expectFocused(rowMenu, 'Rename');

        // Preview in the pane: JSON on request, an image, and a file over the cap.
        const showPreview = async (key: string) => {
          await page.goto(`/_/browse/${WF}/preview/?object=${encodeURIComponent(key)}&ui=next`);
          const pane = page.getByRole('complementary', { name: key.split('/').pop() });
          await pane.getByRole('button', { name: 'Show Preview' }).click({ timeout: 30_000 });
          return pane;
        };
        let pane = await showPreview('preview/config.json');
        await expect(pane.getByRole('region', { name: 'Contents of config.json' })).toContainText('"replicas": 3');
        await check(page, testInfo, `objects-preview-json-${tag}`);
        expect.soft(await keyboardDefects(page, 30), `${tag}: preview tab stops`).toEqual([]);
        pane = await showPreview('preview/script.svg');
        await expect(pane.getByRole('img', { name: 'script.svg' })).toBeVisible();
        await expect.poll(() => pane.getByRole('img', { name: 'script.svg' }).evaluate((i: HTMLImageElement) => i.naturalWidth)).toBe(120);
        await check(page, testInfo, `objects-preview-image-${tag}`);
        await page.goto(`/_/browse/${WF}/preview/?object=preview%2Fbig.txt&ui=next`);
        pane = page.getByRole('complementary', { name: 'big.txt' });
        await expect(pane.getByText('Too Large to Preview')).toBeVisible({ timeout: 30_000 });
        await expect(pane.getByRole('button', { name: 'Download' })).toBeVisible();
        await check(page, testInfo, `objects-preview-too-large-${tag}`);

        // Upload: an existing key asks first; a file over the limit is refused; the list; the drop target.
        await page.route('**/_/api/admin/storage/status', (r) => r.fulfill({ json: { state: 'healthy', largest_file: 1000 } }));
        await page.goto(`/_/browse/${WF}/?ui=next`);
        await uploadViaDialog(
          page,
          [
            { name: `up-${tag}-1.txt`, mimeType: 'text/plain', buffer: Buffer.from('one') },
            { name: `up-${tag}-2.txt`, mimeType: 'text/plain', buffer: Buffer.from('two') },
            { name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('not this') },
            { name: `up-${tag}-big.bin`, mimeType: 'application/octet-stream', buffer: Buffer.alloc(2000) },
          ],
          { checkDialog: () => check(page, testInfo, `objects-upload-dialog-${tag}`), asks: true },
        );
        const ask = page.getByRole('alertdialog', { name: '“notes.txt” already exists here' });
        await expect(ask).toBeVisible();
        await check(page, testInfo, `objects-upload-ask-${tag}`);
        expect.soft(await keyboardDefects(page, 10), `${tag}: upload question tab stops`).toEqual([]);
        await ask.getByRole('button', { name: 'Skip Existing' }).click();
        await expect(page.getByRole('dialog', { name: 'Upload Files' })).toHaveCount(0);
        const list = page.getByRole('heading', { name: 'Uploads' }).locator('xpath=..');
        await expect(list.getByRole('status')).toHaveText('2 files uploaded, 1 skipped, 1 refused', { timeout: 30_000 });
        await expect(list.getByText(/This file is too large\. The limit is/)).toBeVisible();
        await check(page, testInfo, `objects-upload-list-${tag}`);
        const main = page.getByRole('main');
        const files = await page.evaluateHandle(() => {
          const dt = new DataTransfer();
          dt.items.add(new File(['x'], 'x.txt'));
          return dt;
        });
        await main.dispatchEvent('dragenter', { dataTransfer: files });
        await expect(page.locator('.next-drop')).toBeVisible();
        await check(page, testInfo, `objects-upload-drop-${tag}`);
        await main.dispatchEvent('dragleave', { dataTransfer: files });
        await expect(page.locator('.next-drop')).toBeHidden();
        await page.getByRole('button', { name: 'Clear Finished' }).click();
        await expect(page.getByRole('heading', { name: 'Uploads' })).toHaveCount(0);
        expect(await (await page.request.get(`/${WF}/notes.txt`)).text(), 'Skip Existing kept the object').toBe(WF_KEYS['notes.txt']);
      });
    }
  }

  test('New Folder: a real marker; the empty folder lists with no nameless row; a refused, a doubled and a slow write', async ({ page, baseURL }) => {
    test.setTimeout(180_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto(`/_/browse/${WF}/?ui=next`);
    const main = page.getByRole('main');
    await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Folder Menu', exact: true }).click();
    await page.getByRole('menuitem', { name: 'New Folder…' }).click();
    await page.keyboard.type('fresh folder');
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(new RegExp(`/_/browse/${WF}/fresh%20folder/\\?ui=next$`));
    await expect(page.getByText('Folder “fresh folder” created')).toBeVisible();
    await expect(main.getByText('Empty Folder')).toBeVisible({ timeout: 30_000 });
    await expect(main.getByRole('table')).toHaveCount(0);
    const api = await request.newContext({ baseURL });
    const listing = await (await api.get(`/${WF}?list-type=2&prefix=${encodeURIComponent('fresh folder/')}&delimiter=/`)).text();
    expect(listing, 'the marker is a real object').toContain('<Key>fresh folder/</Key>');
    await page.goBack();
    await expect(main.getByRole('link', { name: 'fresh folder' })).toBeVisible({ timeout: 30_000 });

    await writeChecks(page, {
      name: 'New Folder',
      path: new RegExp(`^/${WF}/w-`),
      open: async (p, run) => {
        await p.goto(`/_/browse/${WF}/?ui=next`);
        await p.getByRole('button', { name: 'Folder Menu', exact: true }).click({ timeout: 30_000 });
        await p.getByRole('menuitem', { name: 'New Folder…' }).click();
        const dialog = p.getByRole('dialog', { name: 'New Folder' });
        const field = dialog.getByRole('textbox', { name: 'Name' });
        await field.fill(`w-${run}-${Date.now().toString(36)}`);
        return { dialog, press: dialog.getByRole('button', { name: 'Create Folder' }), field };
      },
    });
    await api.dispose();
  });

  test('Rename: a delta object keeps its bytes and ETag; a case-only rename works on the filesystem backend', async ({ page, baseURL }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    const api = await request.newContext({ baseURL });
    const before = await api.head(`/${WF}/deltas/app-1.1.tar`);
    expect(before.headers()['x-amz-meta-dg-note'], 'the second archive is a delta').toBe('delta');
    const renameRow = async (folder: string, from: string, to: string) => {
      await page.goto(`/_/browse/${WF}/${folder}?ui=next`);
      await page.getByRole('button', { name: `${from} Menu`, exact: true }).click({ timeout: 30_000 });
      await page.getByRole('menuitem', { name: 'Rename…' }).click();
      const dialog = page.getByRole('dialog', { name: 'Rename' });
      await dialog.getByRole('textbox', { name: 'Name' }).fill(to);
      await page.keyboard.press('Enter');
      await expect(page.getByText(`Renamed to “${to}”`)).toBeVisible({ timeout: 30_000 });
      // Focus goes to the renamed row.
      await expectFocused(page.getByRole('button', { name: `${to} Menu`, exact: true }), 'Rename');
    };
    await renameRow('deltas/', 'app-1.1.tar', 'app-1.1-final.tar');
    const after = await api.head(`/${WF}/deltas/app-1.1-final.tar`);
    expect(after.headers().etag).toBe(before.headers().etag);
    expect(Buffer.compare(await (await api.get(`/${WF}/deltas/app-1.1-final.tar`)).body(), WF_KEYS['deltas/app-1.1.tar'] as Buffer)).toBe(0);
    expect((await api.head(`/${WF}/deltas/app-1.1.tar`)).status()).toBe(404);

    // Case only: on this (case-sensitive) filesystem the new name is a new key, and the old one is gone.
    await renameRow('', 'Case.txt', 'case.txt');
    expect(await (await api.get(`/${WF}/case.txt`)).text()).toBe(WF_KEYS['Case.txt']);
    expect((await api.head(`/${WF}/Case.txt`)).status()).toBe(404);
    await api.dispose();
  });

  test('Rename: Replace Object replaces the taken name; a refused, a doubled and a slow write keep the source', async ({ page, baseURL }) => {
    test.setTimeout(180_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    const api = await request.newContext({ baseURL });
    expect((await api.put(`/${WF}/r-a.txt`, { data: 'a' })).ok()).toBe(true);
    expect((await api.put(`/${WF}/r-b.txt`, { data: 'b' })).ok()).toBe(true);
    await page.goto(`/_/browse/${WF}/?ui=next`);
    await page.getByRole('button', { name: 'r-a.txt Menu', exact: true }).click({ timeout: 30_000 });
    await page.getByRole('menuitem', { name: 'Rename…' }).click();
    const dialog = page.getByRole('dialog', { name: 'Rename' });
    await dialog.getByRole('textbox', { name: 'Name' }).fill('r-b.txt');
    await page.keyboard.press('Enter');
    await dialog.getByRole('button', { name: 'Replace Object' }).click();
    await expect(page.getByText('Renamed to “r-b.txt”')).toBeVisible({ timeout: 30_000 });
    expect(await (await api.get(`/${WF}/r-b.txt`)).text()).toBe('a');
    expect((await api.head(`/${WF}/r-a.txt`)).status()).toBe(404);

    let source = '';
    await writeChecks(page, {
      name: 'Rename',
      path: /^\/_\/api\/admin\/jobs$/,
      open: async (p, run) => {
        source = `w-${run}-${Date.now().toString(36)}.txt`;
        expect((await api.put(`/${WF}/${source}`, { data: 'w' })).ok()).toBe(true);
        await p.goto(`/_/browse/${WF}/?ui=next`);
        await p.getByRole('button', { name: `${source} Menu`, exact: true }).click({ timeout: 30_000 });
        await p.getByRole('menuitem', { name: 'Rename…' }).click();
        const d = p.getByRole('dialog', { name: 'Rename' });
        const field = d.getByRole('textbox', { name: 'Name' });
        await field.fill(`renamed-${source}`);
        return { dialog: d, press: d.getByRole('button', { name: 'Rename', exact: true }), field };
      },
    });
    await api.dispose();
  });

  test('Preview: a script in a .txt or an .svg does not run; the text shows as text', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    for (const key of ['preview/script.txt', 'preview/script.svg', 'preview/dot.png']) {
      await page.goto(`/_/browse/${WF}/preview/?object=${encodeURIComponent(key)}&ui=next`);
      const pane = page.getByRole('complementary', { name: key.split('/').pop() });
      await pane.getByRole('button', { name: 'Show Preview' }).click({ timeout: 30_000 });
      if (key.endsWith('.txt')) await expect(pane.getByRole('region', { name: 'Contents of script.txt' })).toContainText('<script>window.__previewRan = true</script>');
      else await expect.poll(() => pane.getByRole('img').evaluate((i: HTMLImageElement) => i.complete && i.naturalWidth > 0)).toBe(true);
      expect(await page.evaluate(() => (window as unknown as { __previewRan?: boolean }).__previewRan), `${key}: no script ran`).toBeUndefined();
    }
  });

  test('Upload: the keyboard path, Replace Existing, a stray drop, the leave guard, and a switch to Settings keeps the uploads', async ({ page }) => {
    test.setTimeout(120_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto(`/_/browse/${WF}/?ui=next`);
    const main = page.getByRole('main');
    await expect(main.getByRole('link', { name: 'other.txt' })).toBeVisible({ timeout: 30_000 });

    // Keyboard only: Upload… by Enter, the question by Tab and Enter, the row by Tab.
    await uploadViaDialog(
      page,
      [
        { name: 'other.txt', mimeType: 'text/plain', buffer: Buffer.from('replaced by upload') },
        { name: 'kb-new.txt', mimeType: 'text/plain', buffer: Buffer.from('new') },
      ],
      { keyboard: true, asks: true },
    );
    const ask = page.getByRole('alertdialog', { name: '“other.txt” already exists here' });
    await expect(ask).toBeVisible();
    for (let i = 0; i < 5 && !(await ask.getByRole('button', { name: 'Replace Existing' }).evaluate((b) => b === document.activeElement)); i++) await page.keyboard.press('Tab');
    await expect(ask.getByRole('button', { name: 'Replace Existing' })).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(page.getByText('2 files uploaded', { exact: true }).first()).toBeVisible({ timeout: 30_000 });
    expect(await (await page.request.get(`/${WF}/other.txt`)).text()).toBe('replaced by upload');
    expect(await (await page.request.get(`/${WF}/kb-new.txt`)).text()).toBe('new');
    const remove = page.getByRole('button', { name: 'Remove kb-new.txt' });
    await remove.focus();
    await page.keyboard.press('Enter');
    await expect(remove).toHaveCount(0);

    // A drop outside the folder list: prevented (the browser does not open the file) and nothing uploads.
    const stray = await page.evaluate(() => {
      const dt = new DataTransfer();
      dt.items.add(new File(['stray'], 'stray.txt'));
      const ev = new DragEvent('drop', { dataTransfer: dt, bubbles: true, cancelable: true });
      document.querySelector('header')!.dispatchEvent(ev);
      return ev.defaultPrevented;
    });
    expect(stray, 'a stray drop never opens the file').toBe(true);
    await page.waitForTimeout(500);
    expect((await page.request.head(`/${WF}/stray.txt`)).status()).toBe(404);

    // A slow upload: the page asks before it closes; Settings and back keeps the row.
    const slow = await holdWrites(page, new RegExp(`^/${WF}/slow\\.txt$`), 'slow');
    await uploadViaDialog(page, [{ name: 'slow.txt', mimeType: 'text/plain', buffer: Buffer.from('slow') }]);
    await expect(page.getByRole('button', { name: 'Cancel slow.txt' })).toBeVisible({ timeout: 30_000 });
    expect(await page.evaluate(() => {
      const e = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(e);
      return e.defaultPrevented;
    }), 'the leave guard while an upload runs').toBe(true);
    await page.getByRole('navigation', { name: 'Views' }).getByRole('link', { name: /^Settings/ }).click();
    await expect(page).not.toHaveURL(/\/_\/browse\//, { timeout: 30_000 });
    await expect(page.getByRole('heading', { name: 'Uploads' })).toHaveCount(0);
    // The batch ends on Settings: its toast shows there, in the one region.
    await expect(page.locator('.kit-toast')).toHaveText(/“slow\.txt” uploaded/, { timeout: 30_000 });
    await expect(page.locator('.kit-toast-region')).toHaveCount(1);
    await page.goBack();
    await expect(page.getByRole('heading', { name: 'Uploads' })).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText('slow.txt').first()).toBeVisible();
    await expect(page.getByRole('button', { name: 'Remove slow.txt' })).toBeVisible({ timeout: 30_000 });
    expect(await (await page.request.get(`/${WF}/slow.txt`)).text()).toBe('slow');
    expect(await page.evaluate(() => {
      const e = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(e);
      return e.defaultPrevented;
    }), 'no leave guard after').toBe(false);
    await slow.stop();
  });

  test('Share: the pane offers the row menu lifetimes; the toast names the expiry and the link works', async ({ page, context }) => {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto(`/_/browse/${WF}/?object=notes.txt&ui=next`);
    const pane = page.getByRole('complementary', { name: 'notes.txt' });
    await pane.getByRole('button', { name: 'Share…' }).click();
    const share = page.getByRole('dialog', { name: 'Share Link' });
    expect(await share.getByRole('radio').evaluateAll((rs) => rs.map((r) => r.closest('label')?.textContent))).toEqual(['1 hour', '24 hours', '7 days', 'Custom']);
    await share.locator('label').filter({ hasText: '1 hour' }).click();
    await share.getByRole('button', { name: 'Copy Link' }).click();
    await expect(page.getByText(/^Link copied, it works until .+\b\d{1,2}:\d{2}:\d{2}/)).toBeVisible();
    await expectFocused(pane.getByRole('button', { name: 'Share…' }), 'Share Link from the pane');
    const url = await page.evaluate(() => navigator.clipboard.readText());
    expect(new URL(url).searchParams.get('X-Amz-Expires')).toBe('3600');
    const got = await page.request.get(url);
    expect(got.ok()).toBe(true);
    expect(await got.text()).toBe(WF_KEYS['notes.txt']);
  });
});

const PASSWORD = 'testpass';

async function admin(baseURL: string | undefined) {
  const ctx = await request.newContext({ baseURL, extraHTTPHeaders: { Origin: baseURL ?? '' } });
  expect((await ctx.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  return ctx;
}

async function signIn(page: Page, url: string) {
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

test.describe('Settings', () => {
  // Never contacted: probes are off in e2e, and an unresolvable host is not an SSRF refusal.
  const S3 = 'rc-s3';
  const LIST = '/_/admin/storage/backends?ui=next';

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    const res = await ctx.post('/_/api/admin/backends', {
      data: { name: S3, type: 's3', endpoint: 'https://s3.render-check.invalid', region: 'eu-central-1', force_path_style: true, access_key_id: 'rc-key-id', secret_access_key: 'rc-secret', set_default: false },
    });
    expect(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    // A refused cleanup leaves rc-s3 for the next spec of the worker: fail here instead.
    const res = await ctx.delete(`/_/api/admin/backends/${S3}`, { headers: { 'x-dgp-confirm-storage-change': `backend:${S3}` } });
    expect(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Backends screens render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // 1. The list.
        await signIn(page, LIST);
        await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });
        const row = page.getByRole('link', { name: new RegExp(`^${S3}`) });
        await expect(row).toContainText('S3-compatible');
        await check(page, testInfo, `backends-${tag}`);
        // Dashboard is a view of the switcher on the new interface, not a section.
        const dash = page.getByRole('navigation', { name: 'Views' }).getByRole('link', { name: 'Dashboard', exact: true });
        await expect(dash).toHaveAttribute('href', '/_/admin/dashboard?ui=next');
        if (width >= 900) {
          const sections = page.getByRole('navigation', { name: 'Settings sections' });
          await expect(sections.getByRole('link', { name: /^Dashboard/ })).toHaveCount(0);
          await expect(sections.getByRole('link', { name: /classic/i })).toHaveCount(0);
          await expect(sections.getByRole('link', { name: 'Buckets', exact: true })).toBeVisible();
          await expect(sections.getByRole('link', { name: 'Backends', exact: true })).toBeVisible();
        }

        // 2. The narrow sidebar is a drawer; Esc closes it.
        if (width < 900) {
          await page.getByRole('button', { name: 'Settings Sections' }).click();
          const nav = page.getByRole('navigation', { name: 'Settings sections' });
          await expect(nav.getByRole('link', { name: 'Backends' })).toBeFocused();
          await check(page, testInfo, `sidebar-${tag}`);
          await page.keyboard.press('Escape');
          await expect(nav).toBeHidden();
        }

        // 3. The detail.
        await row.click();
        await expect(page).toHaveURL(new RegExp(`/_/admin/storage/backends/${S3}\\?ui=next$`));
        await expect(page.getByRole('heading', { level: 1, name: S3 })).toBeVisible();
        await expect(page.getByRole('heading', { level: 2, name: 'Connection' })).toBeVisible();
        await check(page, testInfo, `backend-${tag}`);

        // 4. The Edit Connection dialog.
        await page.getByRole('button', { name: 'Edit Connection…' }).click();
        const dialog = page.getByRole('dialog', { name: `Edit Connection of ${S3}` });
        await expect(dialog.getByRole('textbox', { name: 'Region' })).toHaveValue('eu-central-1');
        await expect(dialog.getByRole('textbox', { name: 'Endpoint' })).toBeFocused();
        // A note in the dialog starts where the group titles start.
        const textStart = (sel: string) => dialog.locator(sel).first().evaluate((el) => el.getBoundingClientRect().left + parseFloat(getComputedStyle(el).paddingLeft));
        expect.soft(await textStart('.next-dialog-note'), `${tag}: note inset`).toBe(await textStart('.kit-group__title'));
        await check(page, testInfo, `edit-connection-${tag}`);
        await dialog.getByRole('button', { name: 'Cancel' }).click();
        await expect(dialog).toBeHidden();
      });
    }
  }

  test('Backends: the URL holds the view, Back works, and the choice is remembered', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, LIST);
    await page.getByRole('link', { name: new RegExp(`^${S3}`) }).click();
    await expect(page.getByRole('heading', { level: 1, name: S3 })).toBeVisible({ timeout: 30_000 });

    // The path bar and browser Back both return to the list.
    await page.getByRole('navigation', { name: 'Location' }).getByRole('link', { name: 'Backends' }).click();
    await expect(page).toHaveURL(/\/_\/admin\/storage\/backends\?ui=next$/);
    await page.goBack();
    await expect(page.getByRole('heading', { level: 1, name: S3 })).toBeVisible();
    await page.goBack();
    await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible();

    // A backend the server does not know is a page, not a crash.
    await page.goto('/_/admin/storage/backends/no-such-backend?ui=next');
    await expect(page.getByText('No Backend Named “no-such-backend”')).toBeVisible({ timeout: 30_000 });

    // The choice is remembered: the classic URL opens the new screen ...
    await page.goto('/_/admin/storage/backends');
    await expect(page).toHaveURL(/\?ui=next$/);
    await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });

    // ... until the main menu switches back, which is remembered too.
    await page.getByRole('button', { name: 'Main Menu' }).click();
    await page.getByRole('menuitemcheckbox', { name: 'Classic Interface' }).click();
    await expect(page).not.toHaveURL(/ui=next/);
    await page.goto('/_/admin/storage/backends');
    await expect(page).not.toHaveURL(/ui=next/);
    await expect(page.locator('.next-app')).toHaveCount(0);
  });

  test('Backends: a closed dialog gives focus back to its button', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, `/_/admin/storage/backends/${S3}?ui=next`);
    const edit = page.getByRole('button', { name: 'Edit Connection…' });
    await expect(edit).toBeVisible({ timeout: 30_000 });
    await edit.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('dialog', { name: `Edit Connection of ${S3}` })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expectFocused(edit, 'Edit Connection');
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Backends and Users states render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // Users with none declared (open access).
        await signIn(page, '/_/admin/access/users?ui=next');
        await expect(page.getByRole('main').getByText(/^No Users/)).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `users-empty-${tag}`);
        await page.goto('/_/admin/access/groups?ui=next');
        await expect(page.getByRole('main').getByText(/^No Groups/)).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `groups-empty-${tag}`);

        // Add Backend: a filesystem backend, then an S3 one; Add waits for valid fields.
        await page.goto(LIST);
        await page.getByRole('button', { name: 'Add Backend…' }).click();
        const add = page.getByRole('dialog', { name: 'Add Backend' });
        await expect(add.getByRole('textbox', { name: 'Name' })).toBeFocused();
        await expect(add.getByRole('button', { name: 'Add Backend' })).toBeDisabled();
        await check(page, testInfo, `add-backend-fs-${tag}`);
        await add.getByRole('textbox', { name: 'Name' }).fill('bad name');
        await page.keyboard.press('Tab');
        await add.getByText('S3-compatible', { exact: true }).click();
        await expect(add.getByRole('radio', { name: /^S3-compatible/ })).toBeChecked();
        await expect(add.getByRole('textbox', { name: 'Endpoint' })).toBeVisible();
        await check(page, testInfo, `add-backend-s3-${tag}`);
        await escapeDiscarding(page);
        await expect(add).toBeHidden();

        // The detail: Remove asks first; the default switch has a name (a click writes at once, so none here).
        await page.goto(`/_/admin/storage/backends/${S3}?ui=next`);
        await expect(page.getByRole('heading', { level: 1, name: S3 })).toBeVisible({ timeout: 30_000 });
        expect.soft(await keyboardDefects(page), `${tag}: backend detail tab stops`).toEqual([]);
        await page.getByRole('button', { name: 'Remove Backend…' }).click();
        await expect(page.getByRole('alertdialog')).toBeVisible();
        await check(page, testInfo, `remove-backend-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('alertdialog')).toHaveCount(0);
        await expect(page.getByRole('switch', { name: /^Default Backend/ })).not.toBeChecked();
      });
    }
  }

  test('Backends: a refused, a doubled and a slow write', async ({ page }) => {
    test.setTimeout(180_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, LIST);
    await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });
    const addFs = async (p: Page, run: string) => {
      await p.goto(LIST);
      await p.getByRole('button', { name: 'Add Backend…' }).click({ timeout: 30_000 });
      const dialog = p.getByRole('dialog', { name: 'Add Backend' });
      const field = dialog.getByRole('textbox', { name: 'Name' });
      await field.fill(`rc-w-${run}-${Date.now().toString(36)}`);
      await dialog.getByRole('textbox', { name: 'Data Directory' }).fill(dataDir('rc-fs-'));
      return { dialog, press: dialog.getByRole('button', { name: 'Add Backend' }), field };
    };
    await writeChecks(page, { name: 'Add Backend', path: /\/api\/admin\/backends$/, open: addFs });
    await writeChecks(page, {
      name: 'Remove Backend',
      path: /\/api\/admin\/backends\/[^/]+$/,
      storageRows: true,
      open: async (p, run) => {
        const made = await addFs(p, `x${run}`);
        const name = await made.field.inputValue();
        await made.press.click();
        await expect(p.getByText(`Backend ${name} added`)).toBeVisible({ timeout: 30_000 });
        await p.goto(`/_/admin/storage/backends/${name}?ui=next`);
        await p.getByRole('button', { name: 'Remove Backend…' }).click({ timeout: 30_000 });
        const dialog = p.getByRole('alertdialog', { name: `Remove Backend ${name}?` });
        return { dialog, press: dialog.getByRole('button', { name: 'Remove Backend' }) };
      },
    });
  });

  test('Backends: a failed connection test keeps the dialog; a new backend can be added and removed', async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, `/_/admin/storage/backends/${S3}?ui=next`);
    await page.getByRole('button', { name: 'Edit Connection…' }).click();
    const dialog = page.getByRole('dialog', { name: `Edit Connection of ${S3}` });
    await dialog.getByRole('textbox', { name: 'Endpoint' }).fill('http://127.0.0.1:9');
    await dialog.getByRole('button', { name: 'Save' }).click();
    // The test fails, the save goes through, or the tick dialog asks first: either way the user hears an outcome.
    await expect(dialog.locator('.kit-status, [role="alert"]').or(page.locator('.kit-toast-region').getByText(/./)).or(page.getByRole('alertdialog', { name: 'Apply the Change?' }))).toBeVisible({ timeout: 30_000 });
    await shoot(page, testInfo, 'edit-connection-outcome');
    await page.keyboard.press('Escape');

    // Add a filesystem backend, then remove it: each step ends in a toast, and focus stays in the page.
    const name = `rc-fs-${Date.now().toString(36)}`;
    await page.goto(LIST);
    await page.getByRole('button', { name: 'Add Backend…' }).click();
    const add = page.getByRole('dialog', { name: 'Add Backend' });
    await add.getByRole('textbox', { name: 'Name' }).fill(name);
    await add.getByRole('textbox', { name: 'Data Directory' }).fill(dataDir('rc-fs-'));
    await add.getByRole('button', { name: 'Add Backend' }).click();
    // 'rc-fs-…' sorts before the kept 'rc-s3', so the add names a storage row.
    await confirmStorage(page);
    await expect(page.getByText(`Backend ${name} added`)).toBeVisible({ timeout: 30_000 });
    await page.goto(`/_/admin/storage/backends/${name}?ui=next`);
    await page.getByRole('button', { name: 'Remove Backend…' }).click({ timeout: 30_000 });
    await page.getByRole('alertdialog').getByRole('button', { name: 'Remove Backend' }).click();
    await confirmStorage(page);
    await expect(page.getByText(`Backend ${name} removed`)).toBeVisible({ timeout: 30_000 });
    await expect.poll(() => page.evaluate(() => document.activeElement !== document.body)).toBe(true);
  });

  const SESSIONS = '/_/admin/access/sessions?ui=next';
  const AUDIT = '/_/admin/diagnostics/audit?ui=next';
  const EVENTS = '/_/admin/integrations/event-outbox?ui=next';

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Sessions, Audit Log and Event Log render cleanly: ${theme}, ${width}px`, async ({ page, baseURL }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        // Another session, so the list has one to sign out.
        const other = await admin(baseURL);

        // Sessions: this browser has no Sign Out; the others ask first.
        await signIn(page, SESSIONS);
        const table = page.getByRole('table', { name: 'Sessions' });
        await expect(table).toBeVisible({ timeout: 30_000 });
        await expect(table.getByText('This browser')).toBeVisible();
        await check(page, testInfo, `sessions-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: sessions tab stops`).toEqual([]);
        await page.getByRole('searchbox', { name: 'Filter sessions' }).focus();
        expect.soft(await focusRings(page), `${tag}: the filter's focus rings`).toEqual(['next-filter']);
        await table.getByRole('button', { name: /^Sign Out… Session / }).first().click();
        await expect(page.getByRole('alertdialog', { name: 'Sign Out This Session?' })).toBeVisible();
        await check(page, testInfo, `sign-out-session-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('alertdialog')).toHaveCount(0);
        await page.getByRole('textbox', { name: 'Identity' }).fill('AKNOBODY');
        await page.getByRole('button', { name: 'Sign Out Every Session…' }).click();
        await expect(page.getByRole('dialog', { name: 'Nothing to Sign Out' })).toBeVisible();
        await check(page, testInfo, `sign-out-identity-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('dialog')).toHaveCount(0);

        // Audit Log: the sign-ins above are entries.
        await page.goto(AUDIT);
        await expect(page.getByRole('table', { name: 'Audit entries' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `audit-${tag}`);
        await page.getByRole('searchbox', { name: 'Filter entries' }).fill('no-such-entry');
        await expect(page.getByText('No Entries Match')).toBeVisible();
        await check(page, testInfo, `audit-no-match-${tag}`);

        // Event Log: empty when this test runs alone; earlier tests in the file leave events.
        await page.goto(EVENTS);
        await expect(page.getByRole('heading', { level: 1, name: 'Event Log' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByRole('table', { name: 'Events' }).or(page.getByRole('main').getByRole('heading', { name: 'No Events' }))).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `events-${tag}`);
        await other.dispose();
      });
    }
  }

  test('Sessions: the URL holds the view, Back works, and a signed-out session hands focus to the next row', async ({ page, baseURL }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    const others = [await admin(baseURL), await admin(baseURL)];
    await signIn(page, `${SESSIONS}&q=bootstrap&sort=who-desc`);
    const table = page.getByRole('table', { name: 'Sessions' });
    await expect(table).toBeVisible({ timeout: 30_000 });
    await expect(page.getByRole('searchbox', { name: 'Filter sessions' })).toHaveValue('bootstrap');
    await expect(table.getByRole('columnheader', { name: /^Who/ })).toHaveAttribute('aria-sort', 'descending');
    await page.goto(AUDIT);
    await page.goBack();
    await expect(page.getByRole('searchbox', { name: 'Filter sessions' })).toHaveValue('bootstrap', { timeout: 30_000 });

    const signOut = table.getByRole('button', { name: /^Sign Out… Session / });
    const before = await signOut.count();
    await signOut.first().focus();
    await page.keyboard.press('Enter');
    const ask = page.getByRole('alertdialog', { name: 'Sign Out This Session?' });
    await page.keyboard.press('Escape');
    await expect(ask).toHaveCount(0);
    await expectFocused(signOut.first(), 'Sign Out, Esc');
    await page.keyboard.press('Enter');
    await ask.getByRole('button', { name: 'Sign Out' }).click();
    await expect(page.getByText(/^Session of .* signed out$/)).toBeVisible({ timeout: 30_000 });
    await expect(signOut).toHaveCount(before - 1, { timeout: 30_000 });
    await expect.poll(() => page.evaluate(() => (document.activeElement?.getAttribute('aria-label') ?? '').startsWith('Sign Out… Session'))).toBe(true);
    for (const o of others) await o.dispose();
  });

  test('Sessions: a refused, a doubled and a slow write', async ({ page, baseURL }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, SESSIONS);
    await expect(page.getByRole('table', { name: 'Sessions' })).toBeVisible({ timeout: 30_000 });
    await writeChecks(page, {
      name: 'Sign Out Session',
      path: /\/api\/admin\/sessions\/[^/]+$/,
      open: async (p) => {
        await (await admin(baseURL)).dispose();
        await p.goto(`${SESSIONS}&q=bootstrap`);
        await p.getByRole('button', { name: /^Sign Out… Session / }).first().click({ timeout: 30_000 });
        const dialog = p.getByRole('alertdialog', { name: 'Sign Out This Session?' });
        return { dialog, press: dialog.getByRole('button', { name: 'Sign Out' }) };
      },
    });
  });

  test('Sessions, Audit Log and Event Log: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const other = await admin(baseURL);
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, SESSIONS);
    await expect(page.getByRole('table', { name: 'Sessions' })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'sessions').toEqual([]);
    await page.goto(AUDIT);
    await expect(page.getByRole('table', { name: 'Audit entries' })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'audit').toEqual([]);
    await page.goto(EVENTS);
    await expect(page.getByRole('heading', { level: 1, name: 'Event Log' })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'events').toEqual([]);
    await ctx.close();
    await other.dispose();
  });
});

test.describe('Credentials and External Authentication', () => {
  const CREDS = '/_/admin/access/credentials?ui=next';
  const EXT = '/_/admin/access/external-auth?ui=next';
  const IDP = 'rc-idp';
  const GROUP = 'rc-auth-group';

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    const group = await ctx.post('/_/api/admin/groups', { data: { name: GROUP, description: '', permissions: [] } });
    expect(group.ok(), await group.text()).toBe(true);
    // Never contacted: the issuer host does not resolve.
    const idp = await ctx.post('/_/api/admin/ext-auth/providers', {
      data: { name: IDP, provider_type: 'oidc', enabled: true, display_name: 'Render Check IdP', client_id: 'rc-client', client_secret: 'rc-client-secret', issuer_url: 'https://idp.render-check.invalid', scopes: 'openid email' },
    });
    expect(idp.ok(), await idp.text()).toBe(true);
    const rule = await ctx.post('/_/api/admin/ext-auth/mappings', {
      data: { match_type: 'email_glob', match_field: 'email', match_value: '*@render-check.invalid', group_id: (await group.json()).id, provider_id: (await idp.json()).id },
    });
    expect(rule.ok(), await rule.text()).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(async ({ baseURL }) => {
    // Deleting a provider deletes its rules; deleting the group deletes the rest.
    const ctx = await admin(baseURL);
    for (const p of (await (await ctx.get('/_/api/admin/ext-auth/providers')).json()) as Array<{ id: number; name: string }>) {
      if (p.name.startsWith('rc-')) await ctx.delete(`/_/api/admin/ext-auth/providers/${p.id}`, { headers: { 'If-Match': '*' } });
    }
    for (const g of (await (await ctx.get('/_/api/admin/groups')).json()) as Array<{ id: number; name: string }>) {
      if (g.name.startsWith('rc-')) await ctx.delete(`/_/api/admin/groups/${g.id}`, { headers: { 'If-Match': '*' } });
    }
    await ctx.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Credentials and External Authentication screens render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // 1. Credentials & Mode, then each dialog; the bootstrap pair review step and the refused auth mode change (nothing is applied).
        await signIn(page, CREDS);
        await expect(page.getByRole('heading', { level: 1, name: 'Credentials & Mode' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByText('Open access', { exact: true })).toBeVisible();
        await check(page, testInfo, `credentials-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: credentials tab stops`).toEqual([]);
        const dialogs: [string, string][] = [
          ['Change IAM Mode…', 'Change IAM Mode'],
          ['Set Credentials…', 'Set Bootstrap Credentials'],
          ['Change Admin Password…', 'Change Admin Password'],
        ];
        for (const [button, title] of dialogs) {
          await page.getByRole('button', { name: button }).click();
          await expect(page.getByRole('dialog', { name: title })).toBeVisible();
          await check(page, testInfo, `${title.toLowerCase().replace(/ /g, '-')}-${tag}`);
          await page.keyboard.press('Escape');
          await expect(page.getByRole('dialog')).toHaveCount(0);
        }
        // The bootstrap pair to its review step (nothing is applied): a change that no lockout rule refuses.
        await page.getByRole('button', { name: 'Set Credentials…' }).click();
        const pair = page.getByRole('dialog', { name: 'Set Bootstrap Credentials' });
        await pair.getByRole('textbox', { name: 'Access Key ID' }).fill('RENDERCHECKKEY');
        await pair.getByRole('textbox', { name: 'Secret Access Key' }).fill('render-check-secret-0123456789');
        await pair.getByRole('button', { name: 'Continue' }).click();
        await expect(pair.getByRole('button', { name: 'Save Credentials' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `bootstrap-review-${tag}`);
        await page.keyboard.press('Escape');
        await expect(pair.getByRole('button', { name: 'Continue' })).toBeVisible();
        await escapeDiscarding(page);
        await expect(page.getByRole('dialog')).toHaveCount(0);
        // Open access with no IAM user: auto-detect would leave the proxy without authentication, so the server refuses it.
        await page.getByRole('button', { name: 'Change Authentication Mode…' }).click();
        const auth = page.getByRole('dialog', { name: 'Change Authentication Mode' });
        await auth.getByText('Auto-detect', { exact: true }).click();
        await auth.getByRole('button', { name: 'Continue' }).click();
        await expect(auth.getByRole('alert')).toContainText('leaves the proxy without authentication', { timeout: 30_000 });
        await expect(auth.getByRole('button', { name: 'Use Auto-Detect' })).toHaveCount(0);
        await expect(auth.getByRole('button', { name: 'Continue' })).toBeEnabled();
        expect(await auth.evaluate((d) => d.contains(document.activeElement)), `${tag}: focus stays in the refusal dialog`).toBe(true);
        await check(page, testInfo, `auth-mode-refused-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('dialog')).toHaveCount(0);

        // 2. External Authentication, then its dialogs and a confirmation.
        await page.goto(EXT);
        await expect(page.getByRole('heading', { level: 1, name: 'External Authentication' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByText('Render Check IdP', { exact: true })).toBeVisible();
        await check(page, testInfo, `external-auth-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: external auth tab stops`).toEqual([]);
        await page.getByRole('button', { name: 'Add Provider…' }).click();
        const add = page.getByRole('dialog', { name: 'Add Provider' });
        await expect(add.getByRole('textbox', { name: 'Display Name' })).toBeFocused();
        await expect(add.getByRole('button', { name: 'Add Provider' })).toBeDisabled();
        await check(page, testInfo, `add-provider-${tag}`);
        // The focused edge row takes the box's corners, so the box does not cut its inset ring.
        const corners = await add.getByRole('textbox', { name: 'Display Name' }).evaluate((input) => {
          const row = input.closest('.kit-row')!;
          const px = (el: Element, side: string) => parseFloat(getComputedStyle(el).getPropertyValue(`border-top-${side}-radius`));
          return { row: [px(row, 'left'), px(row, 'right')], box: [px(row.parentElement!, 'left'), px(row.parentElement!, 'right')] };
        });
        expect(corners.box[0], `${tag}: the box has round corners`).toBeGreaterThan(0);
        expect(corners.row, `${tag}: focused first row corners`).toEqual(corners.box.map((r) => r - 1));
        await page.keyboard.press('Escape');
        await expect(add).toBeHidden();
        await page.getByRole('button', { name: 'Render Check IdP Menu' }).click();
        await page.getByRole('menuitem', { name: 'Edit Provider…' }).click();
        const edit = page.getByRole('dialog', { name: `Edit Provider ${IDP}` });
        await expect(edit.getByRole('textbox', { name: 'Client Secret' })).toHaveValue('');
        await check(page, testInfo, `edit-provider-${tag}`);
        await page.keyboard.press('Escape');
        await expect(edit).toBeHidden();
        await page.getByRole('button', { name: 'Add Rule…' }).click();
        await expect(page.getByRole('dialog', { name: 'Add Rule' })).toBeVisible();
        await check(page, testInfo, `add-rule-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('dialog')).toHaveCount(0);
        await page.getByRole('button', { name: 'Render Check IdP Menu' }).click();
        await page.getByRole('menuitem', { name: 'Delete Provider…' }).click();
        await expect(page.getByRole('alertdialog', { name: 'Delete Provider Render Check IdP?' })).toBeVisible();
        await check(page, testInfo, `delete-provider-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('alertdialog')).toHaveCount(0);
      });
    }
  }

  test('Credentials and External Authentication: a refused, a doubled and a slow write', async ({ page }) => {
    test.setTimeout(180_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, CREDS);
    await expect(page.getByRole('heading', { level: 1, name: 'Credentials & Mode' })).toBeVisible({ timeout: 30_000 });
    const sites: WriteSite[] = [
      {
        // The dry run only: the slow run must not change the authentication of the proxy the other tests use.
        name: 'Change Authentication Mode (dry run)',
        path: /\/config\/section\/access\/validate$/,
        open: async (p) => {
          await p.goto(CREDS);
          await p.getByRole('button', { name: 'Change Authentication Mode…' }).click({ timeout: 30_000 });
          const dialog = p.getByRole('dialog', { name: 'Change Authentication Mode' });
          await dialog.getByText('Auto-detect', { exact: true }).click();
          return { dialog, press: dialog.getByRole('button', { name: 'Continue' }) };
        },
      },
      {
        name: 'Add Provider',
        path: /\/ext-auth\/providers$/,
        open: async (p, run) => {
          await p.goto(EXT);
          await p.getByRole('button', { name: 'Add Provider…' }).click({ timeout: 30_000 });
          const dialog = p.getByRole('dialog', { name: 'Add Provider' });
          const field = dialog.getByRole('textbox', { name: 'Provider Name' });
          await field.fill(`rc-p-${run}`);
          await dialog.getByRole('textbox', { name: 'Issuer URL' }).fill('https://idp.render-check.invalid');
          await dialog.getByRole('textbox', { name: 'Client ID' }).fill('rc-client');
          return { dialog, press: dialog.getByRole('button', { name: 'Add Provider' }), field };
        },
      },
      {
        name: 'Add Rule',
        path: /\/ext-auth\/mappings$/,
        open: async (p, run) => {
          await p.goto(EXT);
          await p.getByRole('button', { name: 'Add Rule…' }).click({ timeout: 30_000 });
          const dialog = p.getByRole('dialog', { name: 'Add Rule' });
          const field = dialog.getByRole('textbox', { name: 'Value' });
          await field.fill(`*@${run}.render-check.invalid`);
          // A rule needs an explicit group: Add Rule stays off until one is chosen.
          await dialog.getByRole('combobox', { name: 'Group' }).selectOption({ label: GROUP });
          return { dialog, press: dialog.getByRole('button', { name: 'Add Rule' }), field };
        },
      },
    ];
    for (const site of sites) await writeChecks(page, site);
  });

  test('Credentials and External Authentication: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, CREDS);
    await expect(page.getByRole('heading', { level: 1, name: 'Credentials & Mode' })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'credentials').toEqual([]);
    await page.goto(EXT);
    await expect(page.getByText('Render Check IdP', { exact: true })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'external auth').toEqual([]);
    for (const button of ['Add Provider…', 'Add Rule…']) {
      await page.getByRole('button', { name: button }).click();
      await expect(page.getByRole('dialog')).toBeVisible();
      expect.soft(await smallTouchTargets(page), button).toEqual([]);
      await page.keyboard.press('Escape');
      await expect(page.getByRole('dialog')).toHaveCount(0);
    }
    await ctx.close();
  });
});

test.describe('Request Rules', () => {
  const RULES = '/_/admin/access/admission?ui=next';
  const SECTION = '/_/api/admin/config/section/admission';
  // None matches the traffic of the other tests: TEST-NET-1 addresses and a bucket that does not exist.
  const SEEDED = [
    { name: 'rc-deny-test-net', match: { source_ip_list: ['192.0.2.0/24'] }, action: 'deny' },
    { name: 'rc-deny-one', match: { source_ip_list: ['198.51.100.7'] }, action: 'deny' },
    { name: 'rc-maint', match: { bucket: 'rc-adm-none' }, action: { type: 'reject', status: 503, message: 'Maintenance' } },
    { name: 'rc-zips', match: { bucket: 'rc-adm-none', path_glob: '*.zip' }, action: 'allow-anonymous' },
  ];
  let before: unknown = {};

  // Removing a deny rule while access is open lets more requests through: confirm with the token of the refusal.
  async function putRules(baseURL: string | undefined, body: unknown) {
    const ctx = await admin(baseURL);
    const res = await putConfirmingOpenAccess(ctx, SECTION, { data: body });
    expect(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
  }
  const names = async (baseURL: string | undefined) => {
    const ctx = await admin(baseURL);
    const body = (await (await ctx.get(SECTION)).json()) as { blocks?: Array<{ name: string }> };
    await ctx.dispose();
    return (body.blocks ?? []).map((b) => b.name);
  };
  const shown = (page: Page) => page.getByRole('button', { name: /^rc-.* Menu$/ }).evaluateAll((els) => els.map((e) => (e.getAttribute('aria-label') ?? '').replace(/ Menu$/, '')));

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    before = await (await ctx.get(SECTION)).json();
    await ctx.dispose();
    await putRules(baseURL, { blocks: SEEDED });
  });
  test.afterAll(async ({ baseURL }) => {
    await putRules(baseURL, { blocks: (before as { blocks?: unknown[] }).blocks ?? [] });
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Request Rules screens render cleanly: ${theme}, ${width}px`, async ({ page, baseURL }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await signIn(page, RULES);
        await expect(page.getByRole('heading', { level: 1, name: 'Request Rules' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByText('rc-maint', { exact: true })).toBeVisible();
        await check(page, testInfo, `request-rules-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: request rules tab stops`).toEqual([]);

        // Add Rule, then the same form with no condition (refused), then the key pattern ** (the warning and the destructive verb).
        await page.getByRole('button', { name: 'Add Rule…' }).click();
        const add = page.getByRole('dialog', { name: 'Add Rule' });
        await expect(add.getByRole('textbox', { name: 'Name' })).toBeFocused();
        await check(page, testInfo, `add-request-rule-${tag}`);
        await add.getByRole('textbox', { name: 'Name' }).fill('rc-everything');
        await expect(add.getByText(/^A rule that denies or rejects requests needs a condition/)).toBeVisible();
        await expect(add.getByRole('button', { name: 'Add Rule' })).toBeDisabled();
        await check(page, testInfo, `add-request-rule-no-condition-${tag}`);
        await add.getByRole('textbox', { name: 'Key Pattern' }).fill('**');
        await expect(add.getByText(/^Every S3 request gets a 403 Access Denied answer/)).toBeVisible();
        await check(page, testInfo, `add-request-rule-catch-all-${tag}`);
        await escapeDiscarding(page);
        await expect(add).toBeHidden();

        await page.getByRole('button', { name: 'rc-maint Menu' }).click();
        await page.getByRole('menuitem', { name: 'Edit Rule…' }).click();
        const edit = page.getByRole('dialog', { name: 'Edit Rule' });
        await expect(edit.getByRole('textbox', { name: 'Status Code' })).toHaveValue('503');
        await check(page, testInfo, `edit-request-rule-${tag}`);
        await page.keyboard.press('Escape');
        await expect(edit).toBeHidden();

        // A deny of every bucket above a reject of one bucket: the move changes the first match, so it asks.
        await page.getByRole('button', { name: 'rc-maint Menu' }).click();
        await page.getByRole('menuitem', { name: 'Move Up' }).click();
        await expect(page.getByRole('alertdialog', { name: 'Move rc-maint Up?' })).toBeVisible();
        await check(page, testInfo, `move-request-rule-${tag}`);
        await page.keyboard.press('Escape');
        await page.getByRole('button', { name: 'rc-zips Menu' }).click();
        await page.getByRole('menuitem', { name: 'Delete Rule…' }).click();
        await expect(page.getByRole('alertdialog', { name: 'Delete Rule rc-zips?' })).toBeVisible();
        await check(page, testInfo, `delete-request-rule-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('alertdialog')).toHaveCount(0);
        expect(await names(baseURL)).toEqual(SEEDED.map((b) => b.name));
      });
    }
  }

  test('Request Rules: the order changes by keyboard, focus stays on the moved rule, and the saved order is the shown order', async ({ page, baseURL }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, RULES);
    const menu = page.getByRole('button', { name: 'rc-deny-test-net Menu' });
    await expect(menu).toBeVisible({ timeout: 30_000 });
    await menu.focus();
    // Two denies: the order changes no answer, so it does not ask. Move Up is off for the first rule.
    await page.keyboard.press('Enter');
    await expect(page.getByRole('menuitem', { name: 'Edit Rule…' })).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect(page.getByRole('menuitem', { name: 'Move Down' })).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(page.getByText('rc-deny-test-net moved down')).toBeVisible();
    const moved = ['rc-deny-one', 'rc-deny-test-net', 'rc-maint', 'rc-zips'];
    await expect.poll(() => shown(page)).toEqual(moved);
    expect(await names(baseURL)).toEqual(moved);
    await expect(menu).toBeFocused();
    // And back, by keyboard: Move Up is the second item now.
    await page.keyboard.press('Enter');
    await expect(page.getByRole('menuitem', { name: 'Edit Rule…' })).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect(page.getByRole('menuitem', { name: 'Move Up' })).toBeFocused();
    await page.keyboard.press('Enter');
    await expect.poll(() => shown(page)).toEqual(SEEDED.map((b) => b.name));
    expect(await names(baseURL)).toEqual(SEEDED.map((b) => b.name));
    await expect(menu).toBeFocused();
  });

  test('Request Rules: a refused, a doubled and a slow write', async ({ page, baseURL }) => {
    test.setTimeout(180_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, RULES);
    await expect(page.getByRole('heading', { level: 1, name: 'Request Rules' })).toBeVisible({ timeout: 30_000 });
    await writeChecks(page, {
      name: 'Add Rule',
      path: /\/config\/section\/admission$/,
      open: async (p, run) => {
        await p.goto(RULES);
        await p.getByRole('button', { name: 'Add Rule…' }).click({ timeout: 30_000 });
        const dialog = p.getByRole('dialog', { name: 'Add Rule' });
        const field = dialog.getByRole('textbox', { name: 'Name' });
        await field.fill(`rc-w-${run}`);
        await dialog.getByRole('textbox', { name: 'Bucket' }).fill('rc-adm-none');
        return { dialog, press: dialog.getByRole('button', { name: 'Add Rule' }), field };
      },
    });
    await putRules(baseURL, { blocks: SEEDED });
  });

  test('Request Rules: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, RULES);
    await expect(page.getByText('rc-maint', { exact: true })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'request rules').toEqual([]);
    await page.getByRole('button', { name: 'Add Rule…' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    expect.soft(await smallTouchTargets(page), 'Add Rule').toEqual([]);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await ctx.close();
  });
});

test.describe('Event Delivery', () => {
  const DELIVERY = '/_/admin/integrations/event-delivery?ui=next';
  const SECTION = '/_/api/admin/config/section/advanced';
  // Delivery stays off: nothing is posted to these hosts, which do not resolve.
  const SEEDED = {
    enabled: false,
    destinations: [
      { name: 'rc-hook', type: 'webhook', url: 'https://hooks.render-check.invalid/dg?token=rc-token', headers: { Authorization: 'Bearer rc-secret' }, events: ['ObjectCreated'] },
      { name: 'rc-bot', type: 'slack', channel: '#rc-deploys', bot_token: 'xoxb-rc-token' },
    ],
  };
  type Wire = { enabled?: boolean; allow_local?: boolean; destinations?: Array<{ name?: string }> };
  let before: Wire = {};
  const isOurs = (d: { name?: string }) => (d.name ?? '').startsWith('rc-');

  /**
   * Puts `body` with the destinations that the test did not add. A GET masks stored secrets, and the
   * server keeps a masked value only for a destination stored under that name, so the list never leaves.
   */
  async function putDelivery(baseURL: string | undefined, body: Wire, ours: unknown[]) {
    const ctx = await admin(baseURL);
    const now = ((await (await ctx.get(SECTION)).json()) as { event_delivery?: Wire }).event_delivery ?? {};
    const res = await ctx.put(SECTION, { data: { event_delivery: { ...body, destinations: [...(now.destinations ?? []).filter((d) => !isOurs(d)), ...ours] } } });
    expect(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
  }
  const seed = (baseURL: string | undefined) => putDelivery(baseURL, { enabled: false }, SEEDED.destinations);

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    before = ((await (await ctx.get(SECTION)).json()) as { event_delivery?: Wire }).event_delivery ?? {};
    await ctx.dispose();
    await seed(baseURL);
  });
  test.afterAll(async ({ baseURL }) => {
    await putDelivery(baseURL, { enabled: before.enabled ?? false, allow_local: before.allow_local ?? false }, []);
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Event Delivery screens render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await signIn(page, DELIVERY);
        await expect(page.getByRole('heading', { level: 1, name: 'Event Delivery' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByText('rc-hook', { exact: true })).toBeVisible();
        // The URL token and the stored secrets never reach the page.
        const text = (await page.locator('main').textContent()) ?? '';
        for (const secret of ['rc-token', 'rc-secret', 'xoxb-rc-token']) expect(text, `${tag}: ${secret}`).not.toContain(secret);
        await check(page, testInfo, `delivery-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: delivery tab stops`).toEqual([]);

        await page.getByRole('button', { name: 'Add Destination…' }).click();
        const add = page.getByRole('dialog', { name: 'Add Destination' });
        await expect(add.getByRole('textbox', { name: 'Name' })).toBeFocused();
        await check(page, testInfo, `add-destination-${tag}`);
        await add.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: /^Slack/ }) }).click();
        await expect(add.getByRole('radio', { name: /^Slack/ })).toBeChecked();
        await add.getByRole('button', { name: 'Setup Steps' }).click();
        await expect(add.getByText('Create a Slack app')).toBeVisible();
        await check(page, testInfo, `add-destination-slack-${tag}`);
        await page.keyboard.press('Escape');
        await expect(add).toBeHidden();

        await page.getByRole('button', { name: 'rc-hook Menu' }).click();
        await page.getByRole('menuitem', { name: 'Edit Destination…' }).click();
        const edit = page.getByRole('dialog', { name: 'Edit Destination rc-hook' });
        await expect(edit.getByRole('textbox', { name: 'Authorization' })).toHaveValue('');
        await check(page, testInfo, `edit-destination-${tag}`);
        await page.keyboard.press('Escape');
        await expect(edit).toBeHidden();

        await page.getByRole('button', { name: /Delivery Tuning/ }).click();
        await expect(page.getByRole('dialog', { name: 'Delivery Tuning' })).toBeVisible();
        await check(page, testInfo, `delivery-tuning-${tag}`);
        await page.keyboard.press('Escape');

        await page.locator('label.kit-row').filter({ has: page.getByRole('switch', { name: /Send Events/ }) }).click();
        await expect(page.getByRole('alertdialog', { name: 'Turn Delivery On?' })).toBeVisible();
        await check(page, testInfo, `delivery-on-${tag}`);
        await page.keyboard.press('Escape');

        await page.getByRole('button', { name: 'rc-bot Menu' }).click();
        await page.getByRole('menuitem', { name: 'Delete Destination…' }).click();
        await expect(page.getByRole('alertdialog', { name: /rc-bot/ })).toBeVisible();
        await check(page, testInfo, `delete-destination-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('alertdialog')).toHaveCount(0);
      });
    }
  }

  test('Event Delivery: a refused, a doubled and a slow write', async ({ page, baseURL }) => {
    test.setTimeout(180_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, DELIVERY);
    await expect(page.getByRole('heading', { level: 1, name: 'Event Delivery' })).toBeVisible({ timeout: 30_000 });
    await writeChecks(page, {
      name: 'Add Destination',
      path: /\/config\/section\/advanced$/,
      open: async (p, run) => {
        await p.goto(DELIVERY);
        await p.getByRole('button', { name: 'Add Destination…' }).click({ timeout: 30_000 });
        const dialog = p.getByRole('dialog', { name: 'Add Destination' });
        const field = dialog.getByRole('textbox', { name: 'Name' });
        await field.fill(`rc-w-${run}`);
        await dialog.getByRole('textbox', { name: 'URL' }).fill(`https://hooks.render-check.invalid/${run}`);
        return { dialog, press: dialog.getByRole('button', { name: 'Add Destination' }), field };
      },
    });
    await seed(baseURL);
  });

  test('Event Delivery: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, DELIVERY);
    await expect(page.getByText('rc-hook', { exact: true })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'event delivery').toEqual([]);
    await page.getByRole('button', { name: 'rc-hook Menu' }).click();
    await page.getByRole('menuitem', { name: 'Edit Destination…' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    expect.soft(await smallTouchTargets(page), 'Edit Destination').toEqual([]);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);

    await page.getByRole('button', { name: 'Add Destination…' }).click();
    const add = page.getByRole('dialog', { name: 'Add Destination' });
    await add.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: /^Slack/ }) }).click();
    await expect(add.getByRole('radio', { name: /^Slack/ })).toBeChecked();
    expect.soft(await smallTouchTargets(page), 'Add Destination, Slack').toEqual([]);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);

    await page.getByRole('button', { name: /Delivery Tuning/ }).click();
    await expect(page.getByRole('dialog', { name: 'Delivery Tuning' })).toBeVisible();
    expect.soft(await smallTouchTargets(page), 'Delivery Tuning').toEqual([]);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);

    await page.locator('label.kit-row').filter({ has: page.getByRole('switch', { name: /Send Events/ }) }).click();
    await expect(page.getByRole('alertdialog', { name: 'Turn Delivery On?' })).toBeVisible();
    expect.soft(await smallTouchTargets(page), 'Turn Delivery On').toEqual([]);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('alertdialog')).toHaveCount(0);

    await page.getByRole('button', { name: 'rc-bot Menu' }).click();
    await page.getByRole('menuitem', { name: 'Delete Destination…' }).click();
    await expect(page.getByRole('alertdialog', { name: /rc-bot/ })).toBeVisible();
    expect.soft(await smallTouchTargets(page), 'Delete Destination').toEqual([]);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('alertdialog')).toHaveCount(0);
    await ctx.close();
  });
});

test.describe('Request Rule Tester and System Logs', () => {
  const TESTER = '/_/admin/diagnostics/trace?ui=next';
  const LOGS = '/_/admin/diagnostics/logs?ui=next';

  async function answer(page: Page) {
    await page.getByRole('textbox', { name: 'Bucket' }).fill('rc-trace-none');
    await page.getByRole('textbox', { name: 'Key' }).fill('a/b.txt');
    await page.getByRole('button', { name: 'Test Request' }).click();
    await expect(page.getByRole('status', { name: 'Test answer' }).getByRole('heading', { name: 'Answer' })).toBeVisible({ timeout: 15_000 });
  }

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Request Rule Tester and System Logs render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await signIn(page, TESTER);
        await expect(page.getByRole('heading', { level: 1, name: 'Request Rule Tester' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `trace-empty-${tag}`);
        await answer(page);
        await check(page, testInfo, `trace-answer-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: tester tab stops`).toEqual([]);

        await page.goto(LOGS);
        await expect(page.getByRole('heading', { level: 1, name: 'System Logs' })).toBeVisible({ timeout: 30_000 });
        const lines = page.getByRole('list', { name: 'Log lines' });
        await expect(lines).toBeVisible({ timeout: 15_000 });
        await check(page, testInfo, `logs-${tag}`);
        await lines.locator('summary').first().click();
        await check(page, testInfo, `logs-open-line-${tag}`);
        const wrap = page.getByRole('switch', { name: 'Wrap Lines' });
        await page.locator('label.kit-row').filter({ has: wrap }).click();
        await expect(wrap).toBeChecked();
        await check(page, testInfo, `logs-wrapped-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: logs tab stops`).toEqual([]);
      });
    }
  }

  test('Request Rule Tester and System Logs: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, TESTER);
    await expect(page.getByRole('heading', { level: 1, name: 'Request Rule Tester' })).toBeVisible({ timeout: 30_000 });
    await answer(page);
    expect.soft(await smallTouchTargets(page), 'tester').toEqual([]);
    await page.goto(LOGS);
    await expect(page.getByRole('list', { name: 'Log lines' })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'logs').toEqual([]);
    // A tablet: the log lines do not wrap, so their own height must reach 44 px (the shell is checked at phone width only).
    await page.setViewportSize({ width: 1024, height: 800 });
    expect.soft((await smallTouchTargets(page)).filter((t) => t.startsWith('summary ')), 'log lines, tablet').toEqual([]);
    await ctx.close();
  });

  test('System Logs: of 2,000 lines the browser draws the ones near the screen, and the others stay in the page', async ({ page }) => {
    const TOTAL = 2000;
    const entries = Array.from({ length: TOTAL }, (_, i) => ({
      seq: TOTAL - i,
      ts: new Date(1_800_000_000_000 - i * 1000).toISOString(),
      level: 'INFO',
      target: 'deltaglider_proxy::api::handlers',
      message: `request ${TOTAL - i} finished`,
      fields: { bucket: 'releases', key: `app/v${i}.tar.gz` },
    }));
    // Only the list: the stream and the rest of the admin API stay real.
    await page.route((url) => url.pathname === '/_/api/admin/logs', (route) =>
      route.fulfill({ json: { entries, limit: TOTAL, truncated: false, last_seq: TOTAL, boot_id: '00000000-0000-4000-8000-000000000000' } }),
    );
    await signIn(page, LOGS);
    const lines = page.getByRole('list', { name: 'Log lines' }).getByRole('listitem');
    await expect(lines).toHaveCount(TOTAL, { timeout: 30_000 });
    // checkVisibility with contentVisibilityAuto is false for what sits in the skipped content of a row.
    const skipped = () => lines.evaluateAll((rows) => rows.filter((r) => !(r.firstElementChild as HTMLElement).checkVisibility({ contentVisibilityAuto: true })).length);
    expect(await skipped(), 'rows the browser skips at the top of the list').toBeGreaterThan(TOTAL - 200);
    // A skipped row is still in the page: its text is there for find in page, and it draws when it scrolls in.
    const last = lines.last();
    await expect(last).toContainText('request 1 finished');
    await last.scrollIntoViewIfNeeded();
    expect(await last.evaluate((r) => (r.firstElementChild as HTMLElement).checkVisibility({ contentVisibilityAuto: true }))).toBe(true);
    expect(await skipped(), 'rows the browser skips at the bottom of the list').toBeGreaterThan(TOTAL - 200);
    // A row opens, and its fields show.
    await last.locator('summary').click();
    await expect(last.getByText('key=app/v1999.tar.gz').last()).toBeVisible();
  });
});

test.describe('Replication and Lifecycle', () => {
  const REPLICATION = '/_/admin/storage/replication?ui=next';
  const LIFECYCLE = '/_/admin/storage/lifecycle?ui=next';
  const SECTION = '/_/api/admin/config/section/storage';
  // Off, and the lifecycle bucket does not exist: no rule runs while the tests look at them. The source and the destination must exist.
  const REPL = { name: 'rc-repl', enabled: false, source: { bucket: 'rc-repl-src', prefix: '' }, destination: { bucket: 'rc-repl-dst', prefix: 'copy/' }, interval: '24h', batch_size: 100, replicate_deletes: true, conflict: 'newer-wins', include_globs: [], exclude_globs: [] };
  const EXPIRE = { name: 'rc-expire', enabled: false, bucket: 'rc-lc-none', prefix: 'logs/', action: 'delete', expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100 };
  let before: { replication?: { rules?: unknown[] }; lifecycle?: { rules?: unknown[] } } = {};

  async function putRules(baseURL: string | undefined, replication: unknown[], lifecycle: unknown[]) {
    const ctx = await admin(baseURL);
    for (const name of ['rc-repl-src', 'rc-repl-dst']) {
      const made = await ctx.post('/_/api/admin/buckets', { data: { name, backend_name: 'default' } });
      expect([200, 201, 409], await made.text()).toContain(made.status());
    }
    const res = await ctx.put(SECTION, { data: { replication: { rules: replication }, lifecycle: { rules: lifecycle } } });
    expect(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
  }
  const ruleNames = async (baseURL: string | undefined) => {
    const ctx = await admin(baseURL);
    const body = (await (await ctx.get(SECTION)).json()) as typeof before;
    await ctx.dispose();
    return { replication: (body.replication?.rules ?? []).map((r) => (r as { name: string }).name), lifecycle: (body.lifecycle?.rules ?? []).map((r) => (r as { name: string }).name) };
  };

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    before = await (await ctx.get(SECTION)).json();
    await ctx.dispose();
    await putRules(baseURL, [REPL], [EXPIRE]);
  });
  test.afterAll(async ({ baseURL }) => {
    await putRules(baseURL, before.replication?.rules ?? [], before.lifecycle?.rules ?? []);
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Replication and Lifecycle screens render cleanly: ${theme}, ${width}px`, async ({ page, baseURL }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await signIn(page, REPLICATION);
        await expect(page.getByRole('heading', { level: 1, name: 'Replication' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByText('rc-repl', { exact: true })).toBeVisible();
        await check(page, testInfo, `replication-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: replication tab stops`).toEqual([]);

        await page.getByRole('button', { name: 'Add Rule…' }).click();
        const add = page.getByRole('dialog', { name: 'Add Rule' });
        await expect(add.getByRole('textbox', { name: 'Name' })).toBeFocused();
        // An empty field shows the classic example, and its title stays above it.
        await expect(add.getByRole('combobox', { name: 'Bucket' }).first()).toHaveAttribute('placeholder', 'prod-artifacts');
        await expect(add.getByRole('textbox', { name: 'Include' })).toHaveAttribute('placeholder', '*.zip');
        await check(page, testInfo, `add-replication-rule-${tag}`);
        await page.keyboard.press('Escape');
        await expect(add).toBeHidden();

        // Deletes on, then a content-diff policy: the warning and the red verb.
        await page.getByRole('button', { name: 'rc-repl Menu' }).click();
        await page.getByRole('menuitem', { name: 'Edit Rule…' }).click();
        const edit = page.getByRole('dialog', { name: 'Edit Rule' });
        await edit.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: /Replace when the content differs/ }) }).click();
        await expect(edit.getByText(/also when the destination object is newer/).last()).toBeVisible();
        await check(page, testInfo, `edit-replication-rule-${tag}`);
        await page.keyboard.press('Escape');
        await expect(edit).toBeHidden();

        await page.getByRole('button', { name: 'rc-repl Menu' }).click();
        await page.getByRole('menuitem', { name: 'Runs…' }).click();
        const runs = page.getByRole('dialog', { name: 'Runs of rc-repl' });
        await expect(runs.getByText('No runs')).toBeVisible();
        await check(page, testInfo, `replication-runs-${tag}`);
        await page.keyboard.press('Escape');

        await page.getByRole('button', { name: 'rc-repl Menu' }).click();
        await page.getByRole('menuitem', { name: 'Delete Rule…' }).click();
        await expect(page.getByRole('alertdialog', { name: 'Delete Rule?' })).toBeVisible();
        await check(page, testInfo, `delete-replication-rule-${tag}`);
        await page.keyboard.press('Escape');

        await page.getByRole('button', { name: /^Check Every/ }).click();
        await expect(page.getByRole('dialog', { name: 'Check Every' })).toBeVisible();
        await check(page, testInfo, `replication-tick-${tag}`);
        await page.keyboard.press('Escape');

        await page.goto(LIFECYCLE);
        await expect(page.getByRole('heading', { level: 1, name: 'Lifecycle' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByText('rc-expire', { exact: true })).toBeVisible();
        await check(page, testInfo, `lifecycle-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: lifecycle tab stops`).toEqual([]);
        await page.getByRole('button', { name: 'Add Rule…' }).click();
        const lc = page.getByRole('dialog', { name: 'Add Rule' });
        await lc.getByRole('textbox', { name: 'Name' }).fill('rc-lc');
        await lc.getByRole('combobox', { name: 'Bucket' }).fill('rc-lc-none');
        // A new rule is off, as on the server: it asks nothing until it is turned on.
        await expect(lc.getByText(/A deleted object cannot be restored/)).toHaveCount(0);
        await lc.locator('label.kit-row').filter({ has: page.getByRole('switch', { name: 'Enabled' }) }).click();
        await expect(lc.getByText(/A deleted object cannot be restored/)).toBeVisible();
        await check(page, testInfo, `add-lifecycle-rule-${tag}`);
        await lc.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: /Keep the newest/ }) }).click();
        await check(page, testInfo, `add-lifecycle-retain-${tag}`);
        await escapeDiscarding(page);
        await expect(page.getByRole('dialog')).toHaveCount(0);
        expect(await ruleNames(baseURL)).toEqual({ replication: ['rc-repl'], lifecycle: ['rc-expire'] });
      });
    }
  }

  test('Replication: Verify the Copies runs on the new interface, with no link to the classic one', async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, REPLICATION);
    await page.getByRole('button', { name: 'rc-repl Menu' }).click({ timeout: 30_000 });
    await page.getByRole('menuitem', { name: 'Verify Copies…' }).click();
    await expect(page).toHaveURL(/verify=rc-repl/);
    expect(page.url()).not.toContain('ui=classic');
    await expect(page.getByRole('heading', { level: 1, name: 'Verify the Copies' })).toBeVisible({ timeout: 30_000 });
    await check(page, testInfo, 'verify-idle');
    await page.getByRole('button', { name: 'Run Audit' }).click();
    await expect(page.getByText('Result', { exact: true })).toBeVisible({ timeout: 60_000 });
    await check(page, testInfo, 'verify-result');
    expect(await page.locator('a[href*="ui=classic"]').count()).toBe(0);
  });

  test('Replication: a refused, a doubled and a slow write', async ({ page, baseURL }) => {
    test.setTimeout(180_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, REPLICATION);
    await expect(page.getByRole('heading', { level: 1, name: 'Replication' })).toBeVisible({ timeout: 30_000 });
    await writeChecks(page, {
      name: 'Add Rule',
      path: /\/config\/section\/storage$/,
      open: async (p, run) => {
        await p.goto(REPLICATION);
        await p.getByRole('button', { name: 'Add Rule…' }).click({ timeout: 30_000 });
        const dialog = p.getByRole('dialog', { name: 'Add Rule' });
        const field = dialog.getByRole('textbox', { name: 'Name' });
        await field.fill(`rc-w-${run}`);
        await dialog.locator('label.kit-row').filter({ has: p.getByRole('switch', { name: 'Enabled' }) }).click();
        await dialog.getByRole('combobox', { name: 'Bucket' }).first().fill('rc-repl-src');
        await dialog.getByRole('combobox', { name: 'Bucket' }).last().fill('rc-repl-dst');
        return { dialog, press: dialog.getByRole('button', { name: 'Add Rule' }), field };
      },
    });
    await putRules(baseURL, [REPL], [EXPIRE]);
  });

  test('Replication and Lifecycle: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, REPLICATION);
    await expect(page.getByText('rc-repl', { exact: true })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'replication').toEqual([]);
    await page.getByRole('button', { name: 'Add Rule…' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    expect.soft(await smallTouchTargets(page), 'Add Rule').toEqual([]);
    await page.keyboard.press('Escape');
    await page.goto(LIFECYCLE);
    await expect(page.getByText('rc-expire', { exact: true })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'lifecycle').toEqual([]);
    await ctx.close();
  });
});

test.describe('Jobs', () => {
  const JOBS = '/_/admin/jobs?ui=next';
  const started: number[] = [];
  /** A delete job of a folder that holds nothing: `delay` keeps it waiting, so it has a Stop. */
  async function deleteJob(baseURL: string | undefined, delay: number): Promise<number> {
    const ctx = await admin(baseURL);
    const res = await ctx.post('/_/api/admin/jobs', { data: { kind: 'delete', params: { bucket: BUCKET, prefixes: ['rc-jobs-none/'], keys: [], expected: 0, delay_secs: delay } } });
    expect(res.ok(), await res.text()).toBe(true);
    const id = ((await res.json()) as { job_id: number }).job_id;
    await ctx.dispose();
    started.push(id);
    return id;
  }

  test.beforeAll(async ({ baseURL }) => {
    await deleteJob(baseURL, 0);
  });
  test.afterAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    for (const id of started) await ctx.post(`/_/api/admin/jobs/maintenance%3A${id}/cancel`);
    await ctx.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Jobs screens render cleanly: ${theme}, ${width}px`, async ({ page, baseURL }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await signIn(page, JOBS);
        await expect(page.getByRole('heading', { level: 1, name: 'Jobs' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByRole('button', { name: /Delete · rc-jobs-none\// }).first()).toBeVisible();
        await check(page, testInfo, `jobs-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: jobs tab stops`).toEqual([]);

        // Made just before its detail opens, so its 60 s wait is still ahead there.
        const id = await deleteJob(baseURL, 60);
        await page.goto(`${JOBS}&job=maintenance%3A${id}`);
        await expect(page.getByRole('heading', { level: 1, name: /Delete · rc-jobs-none\// })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByText(/^Does not start before /)).toBeVisible();
        await check(page, testInfo, `job-detail-${tag}`);
        await page.getByRole('button', { name: 'Stop Job…' }).click();
        await expect(page.getByRole('alertdialog', { name: 'Stop the Delete Job on ' + BUCKET + '?' })).toBeVisible();
        await check(page, testInfo, `job-stop-${tag}`);
        await page.keyboard.press('Escape');

        await page.goto(`${JOBS}&job=maintenance%3A999999`);
        await expect(page.getByRole('heading', { level: 1, name: 'This Job Is No Longer Listed' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `job-gone-${tag}`);
      });
    }
  }

  test('Jobs: at 390 px the Status and Kind filters are one line each, the same height', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, JOBS);
    await expect(page.getByRole('heading', { level: 1, name: 'Jobs' })).toBeVisible({ timeout: 30_000 });
    const heights = await Promise.all(['Status', 'Kind'].map(async (name) => Math.round((await page.getByRole('combobox', { name, exact: true }).locator('xpath=ancestor::div[contains(@class,"kit-row")][1]').boundingBox())!.height)));
    // The Bucket row follows the bucket names: a long one drops the dropdown to its own line by design.
    expect(new Set(heights).size, `row heights ${heights}`).toBe(1);
    expect(heights[0], 'one line').toBeLessThan(60);
    await ctx.close();
  });

  test('Jobs: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, JOBS);
    await expect(page.getByRole('heading', { level: 1, name: 'Jobs' })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'jobs').toEqual([]);
    const id = await deleteJob(baseURL, 60);
    await page.goto(`${JOBS}&job=maintenance%3A${id}`);
    await expect(page.getByRole('button', { name: 'Stop Job…' })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'job detail').toEqual([]);
    await ctx.close();
  });
});

test.describe('Buckets', () => {
  const BUCKETS = '/_/admin/storage/buckets?ui=next';
  const bucketPage = (name: string) => `/_/admin/storage/buckets/${name}?ui=next`;
  // A bucket of its own with one object, a public prefix and a quota; removed in afterAll.
  const OWN = `rc-bk-${Date.now().toString(36)}`;
  const GiB = 1024 ** 3;
  const made: string[] = [];

  async function setPolicy(baseURL: string | undefined, name: string, policy: unknown) {
    const ctx = await admin(baseURL);
    const res = await ctx.put('/_/api/admin/config/section/storage', { data: { buckets: { [name]: policy } } });
    expect(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
  }

  /** An empty bucket of its own (S3 CreateBucket, open auth). */
  async function makeBucket(baseURL: string | undefined, prefix: string): Promise<string> {
    const name = `${prefix}-${Date.now().toString(36)}`;
    const api = await request.newContext({ baseURL });
    expect((await api.put(`/${name}`)).ok()).toBe(true);
    await api.dispose();
    made.push(name);
    return name;
  }

  test.beforeAll(async ({ baseURL }) => {
    const api = await request.newContext({ baseURL });
    expect((await api.put(`/${OWN}`)).ok()).toBe(true);
    expect((await api.put(`/${OWN}/docs/readme.md`, { data: Buffer.alloc(4_000, 7) })).ok()).toBe(true);
    await api.dispose();
    await setPolicy(baseURL, OWN, { public_prefixes: ['docs/'], quota_bytes: 10 * GiB });
  });

  test.afterAll(async ({ baseURL }) => {
    const api = await request.newContext({ baseURL });
    await api.delete(`/${OWN}/docs/readme.md`);
    for (const name of [OWN, ...made]) await api.delete(`/${name}`);
    await api.dispose();
    const ctx = await admin(baseURL);
    const read = await ctx.get('/_/api/admin/config/section/storage');
    const names = Object.keys(((await read.json()) as { buckets?: Record<string, unknown> }).buckets ?? {}).filter((n) => n.startsWith('rc-b'));
    if (names.length) await ctx.put('/_/api/admin/config/section/storage', { data: { buckets: Object.fromEntries(names.map((n) => [n, null])) } });
    await ctx.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Buckets screens render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // 1. The list, the filter, and a filter that matches nothing.
        await signIn(page, BUCKETS);
        await expect(page.getByRole('heading', { level: 1, name: 'Buckets' })).toBeVisible({ timeout: 30_000 });
        const table = page.getByRole('table', { name: 'Buckets' });
        await expect(table.getByRole('link', { name: OWN })).toBeVisible();
        await check(page, testInfo, `buckets-${tag}`);
        const filter = page.getByRole('searchbox', { name: 'Filter buckets' });
        await filter.fill('no-such-bucket');
        await expect(page.getByText('No Buckets Match')).toBeVisible();
        await check(page, testInfo, `buckets-no-match-${tag}`);
        await page.getByRole('button', { name: 'Clear Filter' }).click();
        await expect(table.getByRole('link', { name: OWN })).toBeVisible();

        // 2. New Bucket: Create waits for a valid, free name; Esc gives focus back.
        const newButton = page.getByRole('button', { name: 'New Bucket' });
        await newButton.click();
        const dialog = page.getByRole('dialog', { name: 'New Bucket' });
        await expect(dialog.getByRole('textbox', { name: 'Name' })).toBeFocused();
        await expect(dialog.getByRole('button', { name: 'Create Bucket' })).toBeDisabled();
        await dialog.getByRole('textbox', { name: 'Name' }).fill(OWN);
        await expect(dialog.getByRole('button', { name: 'Create Bucket' })).toBeDisabled();
        await check(page, testInfo, `new-bucket-${tag}`);
        await escapeDiscarding(page);
        await expect(dialog).toBeHidden();
        await expectFocused(newButton, 'New Bucket');

        // 3. The detail, its tab stops, then each of its dialogs.
        await table.getByRole('link', { name: OWN }).click();
        await expect(page.getByRole('heading', { level: 1, name: OWN })).toBeVisible();
        await expect(page.getByRole('heading', { level: 2, name: 'Public Prefixes' })).toBeVisible();
        await check(page, testInfo, `bucket-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: bucket detail tab stops`).toEqual([]);
        const add = page.getByRole('button', { name: 'Add Prefix…' });
        await add.click();
        const addDialog = page.getByRole('dialog', { name: `Add Public Prefix to ${OWN}` });
        await addDialog.getByRole('textbox', { name: 'Prefix' }).fill('docs');
        await expect(addDialog.getByRole('button', { name: 'Add Prefix' })).toBeDisabled();
        await check(page, testInfo, `add-prefix-${tag}`);
        await escapeDiscarding(page);
        await expectFocused(add, 'Add Prefix');
        const del = page.getByRole('button', { name: 'Delete Bucket…' });
        await del.click();
        const ask = page.getByRole('alertdialog', { name: `Delete Bucket ${OWN}?` });
        await expect(ask).toContainText('1 object', { timeout: 15_000 });
        await expect(ask.getByRole('button', { name: 'Delete Bucket' })).toBeDisabled();
        await check(page, testInfo, `delete-bucket-${tag}`);
        await page.keyboard.press('Escape');
        await expectFocused(del, 'Delete Bucket');
      });
    }
  }

  test('Buckets: an instant setting applies and survives a reload; Esc puts the stored quota back', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, bucketPage(OWN));
    const quota = page.getByRole('textbox', { name: 'Quota in GiB' });
    await expect(quota).toHaveValue('10', { timeout: 30_000 });
    await quota.fill('lots');
    await expect(quota).toHaveAttribute('aria-invalid', 'true');
    await page.keyboard.press('Escape');
    await expect(quota).toHaveValue('10');
    await quota.fill('12');
    await page.keyboard.press('Enter');
    await expect(page.getByText('Saved')).toBeVisible({ timeout: 15_000 });
    await page.getByRole('combobox', { name: 'Compression' }).selectOption('off');
    await expect(page.getByRole('textbox', { name: 'Delta Size Cutoff' })).toHaveCount(0, { timeout: 15_000 });
    await page.reload();
    await expect(page.getByRole('textbox', { name: 'Quota in GiB' })).toHaveValue('12', { timeout: 30_000 });
    await expect(page.getByRole('combobox', { name: 'Compression' })).toHaveValue('off');
  });

  test('Buckets: a refused, a doubled and a slow write', async ({ page, baseURL }) => {
    test.setTimeout(300_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    const sites: WriteSite[] = [
      {
        name: 'New Bucket',
        path: /(\/api\/admin\/buckets|\/rc-bn-[a-z0-9-]+\/?)$/,
        open: async (p, run) => {
          await p.goto(BUCKETS);
          await p.getByRole('button', { name: 'New Bucket' }).click({ timeout: 30_000 });
          const dialog = p.getByRole('dialog', { name: 'New Bucket' });
          const field = dialog.getByRole('textbox', { name: 'Name' });
          const name = `rc-bn-${run}-${Date.now().toString(36)}`;
          made.push(name);
          await field.fill(name);
          const press = dialog.getByRole('button', { name: 'Create Bucket' });
          await expect(press).toBeEnabled({ timeout: 15_000 });
          return { dialog, press, field };
        },
      },
      {
        name: 'Add Prefix',
        path: /\/api\/admin\/config\/section\/storage$/,
        open: async (p, run) => {
          await p.goto(bucketPage(OWN));
          await p.getByRole('button', { name: 'Add Prefix…' }).click({ timeout: 30_000 });
          const dialog = p.getByRole('dialog', { name: `Add Public Prefix to ${OWN}` });
          const field = dialog.getByRole('textbox', { name: 'Prefix' });
          await field.fill(`w-${run}-${Date.now().toString(36)}/`);
          return { dialog, press: dialog.getByRole('button', { name: 'Add Prefix' }), field };
        },
      },
      {
        name: 'Delete Bucket',
        path: /\/rc-bd-[a-z0-9-]+\/?$/,
        open: async (p, run) => {
          const name = await makeBucket(baseURL, `rc-bd-${run}`);
          await p.goto(bucketPage(name));
          await p.getByRole('button', { name: 'Delete Bucket…' }).click({ timeout: 30_000 });
          const dialog = p.getByRole('alertdialog', { name: `Delete Bucket ${name}?` });
          const press = dialog.getByRole('button', { name: 'Delete Bucket' });
          await expect(press).toBeEnabled({ timeout: 15_000 });
          return { dialog, press };
        },
      },
    ];
    await signIn(page, BUCKETS);
    await expect(page.getByRole('heading', { level: 1, name: 'Buckets' })).toBeVisible({ timeout: 30_000 });
    for (const site of sites) await writeChecks(page, site);
  });

  test('Buckets: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, BUCKETS);
    await expect(page.getByRole('table', { name: 'Buckets' }).getByRole('link', { name: OWN })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'buckets').toEqual([]);
    await page.goto(bucketPage(OWN));
    await expect(page.getByRole('heading', { level: 1, name: OWN })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'bucket').toEqual([]);
    await page.getByRole('button', { name: 'Add Prefix…' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    expect.soft(await smallTouchTargets(page), 'Add Prefix').toEqual([]);
    await ctx.close();
  });
});

test.describe('Migrate', () => {
  // A second filesystem backend and a bucket of its own; both removed in afterAll.
  const FS = `rc-mg-fs-${Date.now().toString(36)}`;
  const OWN = `rc-mg-${Date.now().toString(36)}`;
  const bucketPage = `/_/admin/storage/buckets/${OWN}?ui=next`;
  // A running job, shown through the jobs listing: a real one-object migrate ends too fast to see.
  const running = {
    id: 'maintenance:999', kind: 'migrate', name: OWN, scope: { bucket: OWN, target: FS }, trigger: 'oneoff',
    status: 'running', phase: 'copy', percent: 40, progress: { processed: 40, total: 100, bytes: 0, failed: 0, skipped: 0 }, detail: {},
  };

  async function openDialog(page: Page) {
    await page.getByRole('button', { name: 'Migrate Bucket…' }).click({ timeout: 30_000 });
    const dialog = page.getByRole('dialog', { name: `Migrate Bucket ${OWN}` });
    await dialog.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: new RegExp(`^${FS}\\b`) }) }).click();
    return dialog;
  }

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    // The name may sort before a kept backend: the request confirms that row.
    const res = await ctx.post('/_/api/admin/backends', { data: { name: FS, type: 'filesystem', path: dataDir('rc-mg-'), set_default: false }, headers: { 'x-dgp-confirm-storage-change': `backend:${FS}` } });
    expect(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
    const api = await request.newContext({ baseURL });
    expect((await api.put(`/${OWN}`)).ok()).toBe(true);
    expect((await api.put(`/${OWN}/a.txt`, { data: 'migrate me\n' })).ok()).toBe(true);
    await api.dispose();
  });

  test.afterAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    // A started migrate ends before the bucket and the backend go.
    await expect.poll(async () => {
      const jobs = ((await (await ctx.get('/_/api/admin/jobs')).json()) as { jobs: { name: string; kind: string; status: string }[] }).jobs;
      return jobs.filter((j) => j.kind === 'migrate' && j.name === OWN && ['queued', 'running', 'cancelling'].includes(j.status)).length;
    }, { timeout: 60_000 }).toBe(0);
    const api = await request.newContext({ baseURL });
    await api.delete(`/${OWN}/a.txt`);
    await api.delete(`/${OWN}`);
    await api.dispose();
    // The route and the backend leave: each request confirms its storage row.
    const unrouted = await ctx.put('/_/api/admin/config/section/storage', { data: { buckets: { [OWN]: null } }, headers: { 'x-dgp-confirm-storage-change': `bucket:${OWN}` } });
    expect.soft(unrouted.ok(), await unrouted.text()).toBe(true);
    const res = await ctx.delete(`/_/api/admin/backends/${FS}`, { headers: { 'x-dgp-confirm-storage-change': `backend:${FS}` } });
    expect.soft(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Migrate renders cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // 1. The dialog: Esc gives focus back to its button.
        await signIn(page, bucketPage);
        await expect(page.getByRole('heading', { level: 1, name: OWN })).toBeVisible({ timeout: 30_000 });
        const open = page.getByRole('button', { name: 'Migrate Bucket…' });
        await open.click({ timeout: 30_000 });
        const dialog = page.getByRole('dialog', { name: `Migrate Bucket ${OWN}` });
        await expect(dialog.getByRole('button', { name: 'Migrate Bucket' })).toBeDisabled();
        await dialog.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: new RegExp(`^${FS}\\b`) }) }).click();
        await expect(dialog.getByRole('button', { name: 'Migrate Bucket' })).toBeEnabled();
        await check(page, testInfo, `migrate-${tag}`);
        expect.soft(await keyboardDefects(page, 20), `${tag}: Migrate dialog tab stops`).toEqual([]);
        await page.keyboard.press('Escape');
        await expect(dialog).toBeHidden();
        await expectFocused(open, 'Migrate Bucket');

        // 2. A running job: progress and Stop; Esc on the stop question gives focus back.
        await page.route((url) => url.pathname === '/_/api/admin/jobs', (route) => route.request().method() === 'GET' ? route.fulfill({ json: { jobs: [running] } }) : route.fallback());
        await page.reload();
        await expect(page.getByRole('heading', { level: 2, name: `Migration to ${FS}` })).toBeVisible({ timeout: 30_000 });
        const bar = page.getByRole('progressbar', { name: `Migration to ${FS} progress` });
        await expect(bar).toBeVisible();
        const { fill, track } = await progressColours(bar, running.percent);
        expect.soft(contrast(fill, track), `${tag}: progress fill ${fill} on track ${track}`).toBeGreaterThanOrEqual(3);
        await expect(open).toBeDisabled();
        await check(page, testInfo, `migrate-job-${tag}`);
        const stop = page.getByRole('button', { name: 'Stop Migration…' });
        await stop.click();
        const ask = page.getByRole('alertdialog', { name: `Stop the Migration of ${OWN}?` });
        await expect(ask.getByRole('button', { name: 'Stop Migration' })).toBeVisible();
        await check(page, testInfo, `migrate-stop-${tag}`);
        await page.keyboard.press('Escape');
        await expectFocused(stop, 'Stop Migration');
      });
    }
  }

  // The server offers Re-Encrypt only for a bucket whose stored objects may not match its setting: the listing says so here.
  async function withReencrypt(page: Page) {
    await page.route((url) => url.pathname === '/_/api/admin/buckets', async (route) => {
      if (route.request().method() !== 'GET') return route.fallback();
      const res = await route.fetch();
      const body = (await res.json()) as { buckets: Array<{ name: string; effective_encryption?: Record<string, unknown> | null }> };
      for (const b of body.buckets) {
        if (b.name === OWN && b.effective_encryption) Object.assign(b.effective_encryption, { mode: 'aes256-gcm-proxy', source: 'bucket', has_key: true, encrypts: true, reencrypt: true, key_id: 'rc-k2', legacy_key_id: 'rc-k1' });
      }
      return route.fulfill({ response: res, json: body });
    });
  }

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Re-Encrypt renders cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        await withReencrypt(page);
        await signIn(page, bucketPage);
        const open = page.getByRole('button', { name: 'Re-Encrypt Bucket…' });
        await open.click({ timeout: 30_000 });
        const dialog = page.getByRole('dialog', { name: `Re-Encrypt Bucket ${OWN}` });
        await expect(dialog.getByRole('button', { name: 'Re-Encrypt Bucket' })).toBeEnabled();
        await check(page, testInfo, `reencrypt-${theme}-${width}`);
        expect.soft(await keyboardDefects(page, 10), `${theme}-${width}: Re-Encrypt dialog tab stops`).toEqual([]);
        await page.keyboard.press('Escape');
        await expect(dialog).toBeHidden();
        await expectFocused(open, 'Re-Encrypt Bucket');
      });
    }
  }

  test('Re-Encrypt: a refused, a doubled and a slow write', async ({ page }) => {
    test.setTimeout(120_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await withReencrypt(page);
    await signIn(page, bucketPage);
    await expect(page.getByRole('heading', { level: 1, name: OWN })).toBeVisible({ timeout: 30_000 });
    // The slow write reaches the real server, which finds nothing to change in a plaintext bucket.
    await writeChecks(page, {
      name: 'Re-Encrypt Bucket',
      path: /\/api\/admin\/jobs$/,
      open: async (p) => {
        await p.goto(bucketPage);
        await p.getByRole('button', { name: 'Re-Encrypt Bucket…' }).click({ timeout: 30_000 });
        const dialog = p.getByRole('dialog', { name: `Re-Encrypt Bucket ${OWN}` });
        return { dialog, press: dialog.getByRole('button', { name: 'Re-Encrypt Bucket' }) };
      },
    });
    // A job that the slow write started ends before the Migrate tests.
    await expect.poll(async () => ((await (await page.request.get(`/_/api/admin/jobs/bucket/${OWN}`)).json()) as { active: unknown }).active, { timeout: 60_000 }).toBeNull();
  });

  test('Migrate: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signIn(page, bucketPage);
    await expect(page.getByRole('heading', { level: 1, name: OWN })).toBeVisible({ timeout: 30_000 });
    await openDialog(page);
    expect.soft(await smallTouchTargets(page), 'Migrate').toEqual([]);
    await ctx.close();
  });

  test('Migrate: a refused, a doubled and a slow write', async ({ page }) => {
    test.setTimeout(180_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, bucketPage);
    await expect(page.getByRole('heading', { level: 1, name: OWN })).toBeVisible({ timeout: 30_000 });
    // The slow write starts the real migrate; it runs last.
    await writeChecks(page, {
      name: 'Migrate Bucket',
      path: /\/api\/admin\/jobs$/,
      open: async (p) => {
        await p.goto(bucketPage);
        const dialog = await openDialog(p);
        return { dialog, press: dialog.getByRole('button', { name: 'Migrate Bucket' }) };
      },
    });
  });
});

test.describe('Dashboard', () => {
  const DASHBOARD = '/_/admin/dashboard?ui=next';
  /** Serve METRICS_FIXTURE with counters that grow at each scrape, so the charts have changes to draw. */
  async function growingMetrics(page: Page) {
    let n = 0;
    await page.route('**/_/metrics', (route) => {
      n += 1;
      const body = METRICS_FIXTURE.replace('status="200"} 300', `status="200"} ${300 + 7 * n}`)
        .replace('cache_hits_total 75', `cache_hits_total ${75 + 3 * n}`)
        .replace('cache_misses_total 25', `cache_misses_total ${25 + (n % 2)}`);
      return route.fulfill({ status: 200, contentType: 'text/plain', body });
    });
  }

  test('Dashboard: the section titles share one left edge', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await growingMetrics(page);
    await signIn(page, DASHBOARD);
    await expect(page.getByRole('heading', { level: 2, name: 'Recent Activity' })).toBeVisible({ timeout: 30_000 });
    // The left edge of the title text itself, whatever box or padding holds it.
    const left = (name: string) => page.getByRole('heading', { level: 2, name, exact: true }).evaluate((h) => {
      const r = document.createRange();
      r.selectNodeContents(h);
      return Math.round(r.getBoundingClientRect().x);
    });
    expect(await left('Recent Activity'), 'Recent Activity and Updates').toBe(await left('Updates'));
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Dashboard renders cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await page.clock.install();
        await growingMetrics(page);
        // A bucket that holds an object and has no scan: the card asks for a scan and never says "No buckets".
        expect([200, 409]).toContain((await page.request.put('/dash-unscanned')).status());
        expect((await page.request.put('/dash-unscanned/a.txt', { data: 'a' })).ok()).toBe(true);
        // The largest counter of all, so other specs' buckets never push its row past the 8 bars.
        await page.route('**/_/api/admin/usage', async (route) => {
          const real = (await (await route.fetch()).json()) as { buckets: Array<Record<string, unknown>> };
          const mine = { bucket: 'dash-unscanned', object_count: 1, logical_bytes: 1e15, stored_bytes: 1e15, savings_percentage: null, last_scan_at: null, never_scanned: true, scan: null, running: null };
          return route.fulfill({ json: { ...real, buckets: [...real.buckets.filter((b) => b.bucket !== 'dash-unscanned'), mine] } });
        });
        await signIn(page, DASHBOARD);
        await expect(page.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible({ timeout: 30_000 });
        // A view of its own: the switcher marks it, and no Settings sidebar or drawer button.
        await expect(page.getByRole('navigation', { name: 'Views' }).getByRole('link', { name: 'Dashboard', exact: true })).toHaveAttribute('aria-current', 'page');
        await expect(page.getByRole('navigation', { name: 'Settings sections' })).toHaveCount(0);
        await expect(page.getByRole('button', { name: 'Settings Sections' })).toHaveCount(0);
        await expect(page.getByText(/^Collecting data: the trend lines start in a few seconds/)).toBeVisible();
        await expect(page.getByRole('heading', { level: 2, name: 'Savings by Bucket' }).or(page.getByText(/Usage figures need|^No buckets$/))).toBeVisible({ timeout: 30_000 });
        // Not scanned, not absent: the bucket's row, and the button that scans.
        await expect(page.getByText(/^No buckets$/)).toHaveCount(0);
        await expect(page.locator('section', { has: page.getByRole('heading', { level: 2, name: 'Savings by Bucket' }) })).toContainText(/dash-unscanned\s*Not scanned/);
        await expect(page.locator('section', { has: page.getByRole('heading', { level: 2, name: 'Storage Savings' }) }).getByRole('button', { name: /^(Scan all buckets|Scan the bucket|Scan \d+ more buckets?)$/ })).toBeVisible();
        await check(page, testInfo, `dashboard-waiting-${tag}`);
        // Three scrapes a second apart (the warm-up): the charts and their hidden tables. Page time moves 1 s per step.
        await expect(async () => {
          await page.clock.fastForward(1_000);
          await expect(page.getByRole('table', { name: 'Cache Lookups' })).toBeAttached({ timeout: 1_000 });
        }).toPass({ timeout: 30_000 });
        await expect(page.getByRole('table', { name: 'Requests' })).toBeAttached();
        // Every figure of the savings card is one line of text, whatever its words ("under $0.01/mo").
        const wrapped = await page.locator('.next-hero__figures .next-figure:not(.next-figure--wide) dd').evaluateAll((els) => els
          .filter((el) => el.getBoundingClientRect().height > parseFloat(getComputedStyle(el).lineHeight) * 1.5)
          .map((el) => el.textContent));
        expect(wrapped, `${tag}: figures that wrap`).toEqual([]);
        await check(page, testInfo, `dashboard-${tag}`);
        await page.getByRole('heading', { level: 2, name: 'Responses by Status' }).scrollIntoViewIfNeeded();
        await check(page, testInfo, `dashboard-meters-${tag}`);
        await page.getByRole('heading', { level: 2, name: 'Authentication' }).scrollIntoViewIfNeeded();
        await check(page, testInfo, `dashboard-telemetry-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: dashboard tab stops`).toEqual([]);

        // A failed scrape is one state with Retry; an empty scrape shows no values.
        // A newer route wins: no moment with no mock, where the real proxy would answer.
        await page.route('**/_/metrics', (route) => route.fulfill({ status: 500, body: 'boom' }));
        await page.reload();
        await expect(page.getByRole('heading', { name: 'Metrics Cannot Be Loaded' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `dashboard-failed-${tag}`);
        await page.route('**/_/metrics', (route) => route.fulfill({ status: 200, contentType: 'text/plain', body: '' }));
        await page.getByRole('button', { name: 'Retry' }).click();
        // No request since the start: one note, no tiles or traffic charts.
        await expect(page.getByText(/^No requests since the proxy started/)).toBeVisible({ timeout: 30_000 });
        await expect(page.getByRole('heading', { level: 2, name: 'Latency', exact: true })).toHaveCount(0);
        await check(page, testInfo, `dashboard-empty-${tag}`);
      });
    }
  }

  test('Dashboard: the switcher, Go To, Back, the keyboard and the remembered choice', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await growingMetrics(page);
    await signIn(page, '/_/admin/storage/backends?ui=next');
    await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });
    const views = page.getByRole('navigation', { name: 'Views' });
    await views.getByRole('link', { name: 'Dashboard', exact: true }).click();
    await expect(page).toHaveURL(/\/_\/admin\/dashboard\?ui=next$/);
    const title = page.getByRole('heading', { level: 1, name: 'Dashboard' });
    await expect(title).toBeVisible({ timeout: 30_000 });
    await expectFocused(title, 'a new view focuses its heading');
    // Settings goes to the first Settings page, and Back returns.
    await views.getByRole('link', { name: 'Settings', exact: true }).click();
    await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });
    await page.goBack();
    await expect(title).toBeVisible({ timeout: 30_000 });

    // The keyboard turns automatic refresh off and loads once with Refresh.
    const auto = page.getByRole('combobox', { name: 'Refresh automatically' });
    await auto.selectOption('off');
    await expect(auto).toHaveValue('off');
    const refresh = page.getByRole('main').getByRole('button', { name: 'Refresh', exact: true });
    await refresh.focus();
    await page.keyboard.press('Enter');
    await expectFocused(refresh, 'Refresh keeps its focus');

    // Go To finds the Dashboard as a page of the new interface.
    await page.locator('#settings-main').focus();
    await page.keyboard.press('Control+k');
    const dialog = page.getByRole('dialog', { name: 'Go To' });
    await page.keyboard.type('dashboard');
    await expect(dialog.getByRole('option', { name: /^Dashboard/ }).first()).toBeVisible({ timeout: 30_000 });
    await expect(dialog.getByRole('option', { name: /opens the classic interface/ })).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();

    // The choice is remembered: the classic URL opens the new view.
    await page.goto('/_/admin/dashboard');
    await expect(page).toHaveURL(/\?ui=next$/);
    await expect(title).toBeVisible({ timeout: 30_000 });
  });

  test('Dashboard: a stale scan never overrides the counter, and the hero lines up on a phone', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await growingMetrics(page);
    // Every bucket: a counter of 305 objects (66% saved) and a scan from 22 minutes ago that saw one object.
    await page.route('**/_/api/admin/usage', async (route) => {
      const real = (await (await route.fetch()).json()) as { buckets: Array<Record<string, unknown>> };
      const scan = {
        prefix: '', object_count: 1, logical_bytes: 2958, stored_bytes: 3072, reference_bytes: 0, savings_percentage: null, estimated: false,
        started_at: new Date(Date.now() - 23 * 60_000).toISOString(), scanned_at: new Date(Date.now() - 22 * 60_000).toISOString(), age_seconds: 1320, job_id: 1,
        totals: { original_bytes: 2958, stored_bytes: 3072, reference_bytes: 0, delta_stored_bytes: 0, passthrough_bytes: 3072, reference_count: 0, delta_count: 0, passthrough_count: 1 },
      };
      const buckets = real.buckets.map((b) => ({ ...b, object_count: 305, logical_bytes: 1_000_000, stored_bytes: 340_000, savings_percentage: 66, last_scan_at: 1, never_scanned: false, scan, running: null }));
      return route.fulfill({ json: { ...real, buckets } });
    });
    await signIn(page, DASHBOARD);
    const hero = page.locator('section', { has: page.getByRole('heading', { level: 2, name: 'Storage Savings' }) });
    await expect(hero.getByText('66.0%')).toBeVisible({ timeout: 30_000 });
    await expect(hero).toContainText('Newest scan 22m ago');
    await expect(page.locator('section', { has: page.getByRole('heading', { level: 2, name: 'Savings by Bucket' }) })).not.toContainText('None saved');
    // The ring is centred in its card, and the figures are two by two with the contents line across both.
    const card = (await hero.boundingBox())!;
    const ring = (await hero.locator('.kit-ring').boundingBox())!;
    expect(Math.abs(ring.x + ring.width / 2 - (card.x + card.width / 2)), 'the ring is centred').toBeLessThan(2);
    const figures = await hero.locator('.next-figure').evaluateAll((els) => els.map((el) => {
      const r = el.getBoundingClientRect();
      return { x: Math.round(r.x), y: Math.round(r.y), width: Math.round(r.width), height: Math.round(r.height), text: el.textContent ?? '' };
    }));
    const numeric = figures.filter((f) => !/Contents/.test(f.text));
    expect(new Set(numeric.map((f) => f.x)).size, 'two columns').toBe(2);
    expect(new Set(numeric.map((f) => f.y)).size, 'two rows of numbers').toBe(Math.ceil(numeric.length / 2));
    const contents = figures.find((f) => /Contents/.test(f.text))!;
    expect(contents.width, 'the contents line spans both columns').toBeGreaterThan(numeric[0].width * 1.8);
    expect(contents.height, 'the contents line is one line of text and a caption').toBeLessThan(48);
    // The main menu says who is signed in.
    await page.getByRole('button', { name: 'Main Menu' }).click();
    await expect(page.getByRole('menu', { name: 'Main Menu' })).toContainText('Open access');
    await expect(page.getByRole('menu', { name: 'Main Menu' })).toContainText('Authentication is off');
    await ctx.close();
  });

  test('Dashboard: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await growingMetrics(page);
    await signIn(page, DASHBOARD);
    await expect(page.getByRole('heading', { level: 2, name: 'Requests', exact: true })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'dashboard').toEqual([]);
    await ctx.close();
  });
});

// Last in the file: an IAM user turns the open proxy into an IAM proxy until the last user is deleted.
test.describe('Users', () => {
  test.describe.configure({ mode: 'serial' });
  const GROUP = 'rc-engineering';
  const CI = 'rc-ci-uploader';
  const LIST = '/_/admin/access/users?ui=next';
  // Fixed test keys of a throwaway admin user: once a user exists, sign-in asks for keys.
  const ADMIN_KEY = 'RCADMINKEY000001';
  const ADMIN_SECRET = 'rc-admin-secret-0123456789abcdef';
  // A bucket of the proxy: the Effective Access row lists it.
  const EA_BUCKET = 'rc-users-ea';

  async function signInWithKeys(page: Page, url: string) {
    await page.goto(url);
    await page.getByLabel(/^Access key ID$/i).fill(ADMIN_KEY);
    await page.getByLabel(/^Secret access key$/i).fill(ADMIN_SECRET);
    await page.getByRole('button', { name: /^Sign in$/i }).click();
  }

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    const made = await ctx.post('/_/api/admin/buckets', { data: { name: EA_BUCKET, backend_name: 'default' } });
    expect([200, 201, 409], await made.text()).toContain(made.status());
    const group = await ctx.post('/_/api/admin/groups', { data: { name: GROUP, description: '', permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] } });
    expect(group.ok(), await group.text()).toBe(true);
    const users = [
      { name: CI, enabled: true, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'write', 'list'], resources: ['releases/firmware/*'] }, { id: 0, effect: 'Deny', actions: ['delete'], resources: ['releases/*'] }] },
      { name: 'rc-backup-reader', enabled: false, permissions: [] },
      { name: 'rc-a-very-long-user-name-that-has-to-truncate-in-the-table', enabled: true, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] },
      { name: 'rc-admin', enabled: true, access_key_id: ADMIN_KEY, secret_access_key: ADMIN_SECRET, permissions: [{ id: 0, effect: 'Allow', actions: ['*'], resources: ['*'] }] },
    ];
    for (const u of users) {
      const res = await ctx.post('/_/api/admin/users', { data: u });
      expect(res.ok(), await res.text()).toBe(true);
      if (u.name === CI) {
        const g = (await group.json()) as { id: number; version: string };
        const add = await ctx.put(`/_/api/admin/groups/${g.id}`, { data: { add_member_ids: [(await res.json()).id] }, headers: { 'If-Match': `"${g.version}"` } });
        expect(add.ok(), await add.text()).toBe(true);
      }
    }
    await ctx.dispose();
  });

  test.afterAll(async ({ baseURL }) => {
    // Every user, also the ones the dialog created: no user returns the proxy to open access.
    const ctx = await admin(baseURL);
    for (const u of (await (await ctx.get('/_/api/admin/users')).json()) as Array<{ id: number }>) await deleteUserConfirmingOpenAccess(ctx, u.id);
    for (const g of (await (await ctx.get('/_/api/admin/groups')).json()) as Array<{ id: number; name: string }>) {
      if (g.name.startsWith('rc-')) await ctx.delete(`/_/api/admin/groups/${g.id}`, { headers: { 'If-Match': '*' } });
    }
    expect((await (await ctx.get('/_/api/whoami')).json()).mode).toBe('open');
    await ctx.dispose();
    // Open access again: the S3 delete needs no signature.
    const api = await request.newContext({ baseURL });
    await api.delete(`/${EA_BUCKET}`);
    await api.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Users screens render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // 1. The list.
        await signInWithKeys(page, LIST);
        await expect(page.getByRole('heading', { level: 1, name: 'Users' })).toBeVisible({ timeout: 30_000 });
        const table = page.getByRole('table', { name: 'Users' });
        await expect(table.getByRole('link', { name: CI })).toBeVisible();
        await expect(table.getByRole('row').filter({ hasText: 'rc-backup-reader' })).toContainText('Disabled');
        await check(page, testInfo, `users-${tag}`);
        // One row height in the list, whatever the access text ("Full access (admin)", "No access").
        const userRows = await rowHeights(page);
        expect.soft(new Set(userRows).size, `${tag}: user row heights ${userRows}`).toBe(1);
        await page.getByRole('searchbox', { name: 'Filter users' }).focus();
        expect.soft(await focusRings(page), `${tag}: the filter's focus rings`).toEqual(['next-filter']);

        // 2. The New User dialog, then its secret step in the same dialog.
        await page.getByRole('button', { name: 'New User' }).click();
        const dialog = page.getByRole('dialog', { name: 'New User' });
        const create = dialog.getByRole('button', { name: 'Create User' });
        await expect(create).toBeDisabled();
        const name = `rc-new-${tag}`;
        await dialog.getByRole('textbox', { name: 'Name' }).fill(name);
        await dialog.getByRole('combobox', { name: 'Group' }).selectOption(GROUP);
        await expect(dialog.getByText('Name is available')).toBeVisible();
        // An entry row shows focus as one ring on the row, not on its input.
        await dialog.getByRole('textbox', { name: 'Name' }).focus();
        expect.soft(await focusRings(page), `${tag}: the Name row's focus rings`).toEqual(['kit-row kit-erow']);
        // A selected radio has the box and the label position of an unselected one.
        const radios = await dialog.locator('.kit-row--choice').evaluateAll((rows) =>
          rows.map((r) => {
            const dot = r.querySelector('.kit-radio__dot')!.getBoundingClientRect();
            return `${dot.width}x${dot.height} label at ${r.querySelector('.kit-row__label')!.getBoundingClientRect().x}`;
          }),
        );
        expect.soft(new Set(radios).size, `${tag}: radios ${radios.join(' / ')}`).toBe(1);
        await check(page, testInfo, `new-user-${tag}`);
        await create.click();
        const secret = page.getByRole('dialog', { name: 'User Created' });
        await expect(secret.getByRole('button', { name: 'Show Secret Key' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByRole('dialog')).toHaveCount(1);
        await check(page, testInfo, `secret-step-${tag}`);
        // The client setup of another client: a script and a command, no wider than the dialog.
        const setup = secret.getByRole('region', { name: 'Client Setup' });
        await setup.getByText('boto3', { exact: true }).click();
        await expect(setup.getByText('deltaglider_client.py', { exact: true })).toBeVisible();
        await setup.getByRole('button', { name: 'Copy Command' }).scrollIntoViewIfNeeded();
        await check(page, testInfo, `client-setup-${tag}`);
        // Close asks once, in place; the second Close leaves.
        await secret.getByRole('button', { name: 'Close' }).click();
        const ask = page.getByRole('dialog', { name: 'Close Without the Secret Key?' });
        await expect(ask).toBeVisible();
        await ask.getByRole('button', { name: 'Close Without the Key' }).click();
        await expect(page.getByRole('dialog')).toHaveCount(0);
        await expect(table.getByRole('link', { name })).toBeVisible();

        // 3. The detail.
        await table.getByRole('link', { name: CI }).click();
        await expect(page).toHaveURL(new RegExp(`/_/admin/access/users/${CI}\\?ui=next$`));
        await expect(page.getByRole('heading', { level: 1, name: CI })).toBeVisible();
        await expect(page.getByRole('heading', { level: 2, name: 'Permissions' })).toBeVisible();
        await check(page, testInfo, `user-${tag}`);

        // 4. The Add Permission Rule dialog, with its sentence.
        await page.getByRole('button', { name: 'Add Permission Rule…' }).click();
        const rule = page.getByRole('dialog', { name: 'Add Permission Rule' });
        await rule.getByRole('textbox', { name: 'Bucket and Prefix' }).fill('releases/firmware/widget-3000/*');
        await rule.getByRole('checkbox', { name: /^Read/ }).focus();
        await page.keyboard.press('Space');
        await expect(rule).toContainText(`${CI} can read under releases/firmware/widget-3000/`);
        await check(page, testInfo, `add-rule-${tag}`);
        // A checked box has the size of an unchecked one.
        const boxes = await rule.locator('.kit-row--choice .kit-checkbox__box').evaluateAll((els) => els.map((b) => `${b.getBoundingClientRect().width}x${b.getBoundingClientRect().height}`));
        expect.soft(new Set(boxes).size, `${tag}: check boxes ${boxes.join(' / ')}`).toBe(1);
        // A placeholder is weaker than entered text and still readable (4.5:1 on the row).
        await rule.getByRole('button', { name: /^Conditions/ }).click();
        const listPrefix = rule.getByRole('textbox', { name: 'List Prefix', exact: true });
        await expect(listPrefix).toHaveAttribute('placeholder', 'releases/');
        const ink = await listPrefix.evaluate((el) => ({
          placeholder: getComputedStyle(el, '::placeholder').color,
          text: getComputedStyle(el).color,
          bg: getComputedStyle(el.closest('.kit-box')!).backgroundColor,
        }));
        expect.soft(contrast(ink.placeholder, ink.bg), `${tag}: placeholder ${ink.placeholder} on ${ink.bg}`).toBeGreaterThanOrEqual(4.5);
        expect.soft(contrast(ink.placeholder, ink.text), `${tag}: placeholder ${ink.placeholder} against text ${ink.text}`).toBeGreaterThanOrEqual(2);
        await cancelDiscarding(page, rule);
        await expect(rule).toBeHidden();
      });
    }
  }

  test('Users: the URL holds the view, and Back works', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signInWithKeys(page, `${LIST}&q=ci-up`);
    const table = page.getByRole('table', { name: 'Users' });
    await expect(table.getByRole('link', { name: CI })).toBeVisible({ timeout: 30_000 });
    await expect(table.getByRole('link', { name: 'rc-backup-reader' })).toHaveCount(0);
    await expect(page.getByRole('searchbox', { name: 'Filter users' })).toHaveValue('ci-up');

    await table.getByRole('link', { name: CI }).click();
    await expect(page.getByRole('heading', { level: 1, name: CI })).toBeVisible();
    await page.getByRole('navigation', { name: 'Location' }).getByRole('link', { name: 'Users' }).click();
    await expect(page).toHaveURL(/\/_\/admin\/access\/users\?ui=next$/);
    await page.goBack();
    await expect(page.getByRole('heading', { level: 1, name: CI })).toBeVisible();
    await page.goBack();
    await expect(page.getByRole('searchbox', { name: 'Filter users' })).toHaveValue('ci-up');

    // A user the server does not know is a page, not a crash.
    await page.goto('/_/admin/access/users/no-such-user?ui=next');
    await expect(page.getByText('No User Named “no-such-user”')).toBeVisible({ timeout: 30_000 });
  });

  test('Users: a closed dialog gives focus back, or to the user it created', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signInWithKeys(page, LIST);
    const table = page.getByRole('table', { name: 'Users' });
    await expect(table.getByRole('link', { name: CI })).toBeVisible({ timeout: 30_000 });

    // New User: Esc returns to its button.
    const newUser = page.getByRole('button', { name: 'New User' });
    await newUser.focus();
    await page.keyboard.press('Enter');
    const dialog = page.getByRole('dialog', { name: 'New User' });
    await expect(dialog.getByRole('textbox', { name: 'Name' })).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    await expectFocused(newUser, 'New User, Esc');

    // A created user: after the secret step, focus is on the new user's row.
    await newUser.focus();
    await page.keyboard.press('Enter');
    const name = 'rc-focus-user';
    await page.keyboard.type(name);
    await expect(dialog.getByText('Name is available')).toBeVisible();
    await page.keyboard.press('Enter');
    const secret = page.getByRole('dialog', { name: 'User Created' });
    await expect(secret.getByRole('button', { name: 'Show Secret Key' })).toBeVisible({ timeout: 30_000 });
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog', { name: 'Close Without the Secret Key?' })).toBeVisible();
    await page.getByRole('button', { name: 'Close Without the Key' }).focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expectFocused(table.getByRole('link', { name }), 'secret step');

    // A confirmation from a row menu returns to that menu's button.
    const rowMenu = page.getByRole('button', { name: `${name} Menu` });
    await rowMenu.focus();
    await page.keyboard.press('Enter');
    await page.getByRole('menuitem', { name: 'Delete User…' }).focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('alertdialog', { name: `Delete User ${name}?` })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('alertdialog')).toHaveCount(0);
    await expectFocused(rowMenu, 'Delete User confirmation');

    // The rule dialog returns to Add Permission Rule….
    await page.goto(`/_/admin/access/users/${CI}?ui=next`);
    const add = page.getByRole('button', { name: 'Add Permission Rule…' });
    await expect(add).toBeVisible({ timeout: 30_000 });
    await add.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('dialog', { name: 'Add Permission Rule' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expectFocused(add, 'rule dialog');
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Users states render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // New User with keys the admin enters.
        await signInWithKeys(page, LIST);
        await page.getByRole('button', { name: 'New User' }).click();
        const dialog = page.getByRole('dialog', { name: 'New User' });
        await dialog.getByText('Enter existing keys', { exact: true }).click();
        await expect(dialog.getByRole('textbox', { name: 'Access Key ID' })).toBeVisible();
        await check(page, testInfo, `new-user-keys-${tag}`);
        await page.keyboard.press('Escape');
        await expect(dialog).toBeHidden();

        // Selection mode: the count, the action bar, then the bulk Add to Group dialog.
        const pick = page.getByRole('checkbox', { name: `Select ${CI}` });
        await pick.focus();
        await page.keyboard.press('Space');
        await page.getByRole('checkbox', { name: 'Select rc-backup-reader' }).focus();
        await page.keyboard.press('Space');
        await expect(page.getByText('2 Selected')).toBeVisible();
        await expect(page.getByRole('toolbar', { name: 'Actions for Selection' })).toBeVisible();
        await check(page, testInfo, `users-selection-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: selection mode tab stops`).toEqual([]);
        await page.getByRole('button', { name: 'Add to Group…' }).click();
        const bulk = page.getByRole('dialog', { name: 'Add 2 Users to a Group' });
        await expect(bulk.getByRole('radio').first()).toBeFocused();
        await expect(bulk).toContainText(`${CI} is in it already`);
        await check(page, testInfo, `bulk-group-${tag}`);
        await page.keyboard.press('Escape');
        await expect(bulk).toBeHidden();
        await page.keyboard.press('Escape');
        await expect(page.getByText('2 Selected')).toBeHidden();
        await expectFocused(pick, 'selection mode, Esc');

        // Bulk Enable of the seeded disabled user: a toast with Undo; Undo disables it again.
        await page.getByRole('checkbox', { name: 'Select rc-backup-reader' }).focus();
        await page.keyboard.press('Space');
        const backupRow = page.getByRole('row', { name: /rc-backup-reader/ });
        await expect(backupRow).toContainText('Disabled');
        await page.getByRole('button', { name: 'Enable' }).click();
        await expect(page.getByText('1 user enabled')).toBeVisible();
        await expect(backupRow).toContainText('Enabled');
        await check(page, testInfo, `bulk-enabled-${tag}`);
        await page.getByRole('button', { name: 'Undo' }).click();
        await expect(backupRow).toContainText('Disabled');

        // The detail of a user: a Deny rule, Add to Group, Rotate and Delete.
        await page.goto(`/_/admin/access/users/rc-backup-reader?ui=next`);
        await expect(page.getByRole('heading', { level: 1, name: 'rc-backup-reader' })).toBeVisible({ timeout: 30_000 });
        expect.soft(await keyboardDefects(page), `${tag}: user detail tab stops`).toEqual([]);
        await page.getByRole('button', { name: 'Add Permission Rule…' }).click({ timeout: 30_000 });
        const rule = page.getByRole('dialog', { name: 'Add Permission Rule' });
        await rule.getByText('Deny', { exact: true }).click();
        await expect(rule.getByRole('radio', { name: 'Deny' })).toBeChecked();
        await rule.getByRole('textbox', { name: 'Bucket and Prefix' }).fill('releases/*');
        await expect(rule).toContainText('A deny rule wins over an allow rule');
        await check(page, testInfo, `deny-rule-${tag}`);
        await escapeDiscarding(page);
        await expect(rule).toBeHidden();
        await page.getByRole('button', { name: 'Add to Group…' }).click();
        const group = page.getByRole('dialog', { name: /^Add .* to a Group$/ });
        await expect(group.getByRole('radio').first()).toBeFocused();
        await check(page, testInfo, `add-to-group-${tag}`);
        await page.keyboard.press('Escape');
        for (const action of ['Rotate Secret Key…', 'Delete User…']) {
          await page.getByRole('button', { name: action }).click();
          await expect(page.getByRole('alertdialog')).toBeVisible();
          await check(page, testInfo, `${action.split(' ')[0].toLowerCase()}-user-${tag}`);
          await page.keyboard.press('Escape');
          await expect(page.getByRole('alertdialog')).toHaveCount(0);
        }

        // Effective Access: the proxy's answer, with the rules that decided and their source.
        await page.goto(`/_/admin/access/users/${CI}?ui=next`);
        await expect(page.getByRole('heading', { level: 2, name: 'Effective Access' })).toBeVisible({ timeout: 30_000 });
        // The proxy holds a bucket, so the row is a dropdown as soon as the list is in.
        const bucketPick = page.getByRole('combobox', { name: 'Bucket' });
        await expect(bucketPick).toBeEnabled();
        await bucketPick.selectOption(EA_BUCKET);
        await page.getByRole('textbox', { name: 'Key' }).fill('firmware/v1.bin');
        const answer = page.getByRole('status', { name: 'Effective access answer' });
        await expect(answer).toContainText('Allowed');
        await expect(answer).toContainText(`From the group ${GROUP}`);
        await answer.scrollIntoViewIfNeeded();
        await check(page, testInfo, `effective-access-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: effective access tab stops`).toEqual([]);
      });
    }
  }

  test('Effective Access: the Bucket row is a disabled dropdown while the list loads, never a text field', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 800 });
    await signInWithKeys(page, LIST);
    await expect(page.getByRole('button', { name: 'New User' })).toBeVisible({ timeout: 30_000 });
    // Hold the list of buckets: the row waits for it.
    let release: () => void = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route((url) => url.pathname === '/_/api/admin/buckets', async (route) => {
      await held;
      await route.continue();
    });
    await page.goto(`/_/admin/access/users/${CI}?ui=next`);
    await expect(page.getByRole('heading', { level: 2, name: 'Effective Access' })).toBeVisible({ timeout: 30_000 });
    await expect(page.getByRole('combobox', { name: 'Bucket' })).toBeDisabled();
    await expect(page.getByRole('textbox', { name: 'Bucket' })).toHaveCount(0);
    release();
    await expect(page.getByRole('combobox', { name: 'Bucket' })).toBeEnabled();
    await expect(page.getByRole('textbox', { name: 'Bucket' })).toHaveCount(0);
    await page.unroute((url) => url.pathname === '/_/api/admin/buckets');
  });

  test('Users: a refused, a doubled and a slow write', async ({ page, baseURL }) => {
    test.setTimeout(240_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    /** A user of its own for each run (a slow write goes through). */
    const throwaway = async (run: string) => {
      const name = `rc-w-${run}-${Date.now().toString(36)}`;
      const ctx = await admin(baseURL);
      expect((await ctx.post('/_/api/admin/users', { data: { name, enabled: true, permissions: [] } })).ok()).toBe(true);
      await ctx.dispose();
      await page.goto(`/_/admin/access/users/${name}?ui=next`);
      await expect(page.getByRole('heading', { level: 1, name })).toBeVisible({ timeout: 30_000 });
      return name;
    };
    const sites: WriteSite[] = [
      {
        name: 'New User',
        path: /\/api\/admin\/users$/,
        open: async (p, run) => {
          await p.goto(LIST);
          await p.getByRole('button', { name: 'New User' }).click({ timeout: 30_000 });
          const dialog = p.getByRole('dialog', { name: 'New User' });
          const field = dialog.getByRole('textbox', { name: 'Name' });
          await field.fill(`rc-new-${run}-${Date.now().toString(36)}`);
          await expect(dialog.getByText('Name is available')).toBeVisible();
          return { dialog, press: dialog.getByRole('button', { name: 'Create User' }), field };
        },
      },
      {
        name: 'Add Permission Rule',
        path: /\/api\/admin\/users\/\d+$/,
        open: async (p, run) => {
          await throwaway(run);
          await p.getByRole('button', { name: 'Add Permission Rule…' }).click();
          const dialog = p.getByRole('dialog', { name: 'Add Permission Rule' });
          const field = dialog.getByRole('textbox', { name: 'Bucket and Prefix' });
          await field.fill('releases/write-test/*');
          await dialog.getByRole('checkbox', { name: /^Read/ }).focus();
          await p.keyboard.press('Space');
          return { dialog, press: dialog.getByRole('button', { name: 'Add Rule' }), field };
        },
      },
      {
        name: 'Add to Group',
        path: /\/api\/admin\/groups\/\d+$/,
        open: async (p, run) => {
          await throwaway(run);
          await p.getByRole('button', { name: 'Add to Group…' }).click();
          const dialog = p.getByRole('dialog', { name: /^Add .* to a Group$/ });
          await dialog.getByText(GROUP, { exact: true }).click();
          return { dialog, press: dialog.getByRole('button', { name: 'Add to Group' }) };
        },
      },
      {
        name: 'Rotate Secret Key',
        path: /\/api\/admin\/users\/\d+$/,
        open: async (p, run) => {
          await throwaway(run);
          await p.getByRole('button', { name: 'Rotate Secret Key…' }).click();
          const dialog = p.getByRole('alertdialog', { name: /^Rotate Secret Key of/ });
          return { dialog, press: dialog.getByRole('button', { name: 'Rotate Secret Key' }) };
        },
      },
      {
        name: 'Delete User',
        path: /\/api\/admin\/users\/\d+$/,
        open: async (p, run) => {
          await throwaway(run);
          await p.getByRole('button', { name: 'Delete User…' }).click();
          const dialog = p.getByRole('alertdialog', { name: /^Delete User/ });
          return { dialog, press: dialog.getByRole('button', { name: 'Delete User' }) };
        },
      },
    ];
    await signInWithKeys(page, LIST);
    await expect(page.getByRole('heading', { level: 1, name: 'Users' })).toBeVisible({ timeout: 30_000 });
    for (const site of sites) await writeChecks(page, site);
  });

  test('Users: a group added and removed with Undo, and a deleted user hands focus to the next row', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signInWithKeys(page, `/_/admin/access/users/rc-backup-reader?ui=next`);
    await page.getByRole('button', { name: 'Add to Group…' }).click({ timeout: 30_000 });
    const group = page.getByRole('dialog', { name: /^Add .* to a Group$/ });
    await group.getByText(GROUP, { exact: true }).click();
    await group.getByRole('button', { name: 'Add to Group' }).click();
    const remove = page.getByRole('button', { name: `Remove From ${GROUP}` });
    await expect(remove).toBeVisible({ timeout: 30_000 });
    await remove.click();
    await expect(remove).toHaveCount(0);
    await expect.poll(() => page.evaluate(() => document.activeElement !== document.body)).toBe(true);
    await page.getByRole('button', { name: 'Undo' }).click();
    await expect(remove).toBeVisible({ timeout: 30_000 });
    // The Settings shortcuts list names Ctrl+Z, and Ctrl+Z runs the notice's Undo.
    await remove.click();
    await expect(remove).toHaveCount(0);
    // Add to Group stays disabled during the undo window, so focus went to the next control (a select, which keeps its own keys).
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    await page.keyboard.press('Shift+?');
    const keys = page.getByRole('dialog', { name: 'Keyboard Shortcuts' });
    await expect(keys).toBeVisible({ timeout: 10_000 });
    expect(await keys.locator('.kit-row__label').allTextContents()).toEqual(['Go To…', 'Open Settings', 'Open Help', 'Show Keyboard Shortcuts', 'Undo the Last Removal']);
    await page.keyboard.press('Escape');
    await expect(keys).toBeHidden();
    await page.keyboard.press('Control+k');
    await expect(page.getByRole('dialog', { name: 'Go To' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog', { name: 'Go To' })).toBeHidden();
    // The palette gave focus back to the select; a press on the page heading takes it off the select, which keeps Ctrl+Z.
    await page.locator('main h1').first().click({ position: { x: 2, y: 2 } });
    await page.keyboard.press('Control+z');
    await expect(remove).toBeVisible({ timeout: 30_000 });

    // Delete from the list: focus goes to the next row's menu.
    const name = 'rc-delete-me';
    const ctx = await admin(new URL(page.url()).origin);
    await ctx.post('/_/api/admin/users', { data: { name, enabled: true, permissions: [] } });
    await ctx.dispose();
    await page.goto(LIST);
    const rowMenu = page.getByRole('button', { name: `${name} Menu` });
    await rowMenu.focus({ timeout: 30_000 });
    await page.keyboard.press('Enter');
    await page.getByRole('menuitem', { name: 'Delete User…' }).focus();
    await page.keyboard.press('Enter');
    await page.getByRole('alertdialog').getByRole('button', { name: 'Delete User' }).click();
    await expect(page.getByRole('link', { name, exact: true })).toHaveCount(0, { timeout: 30_000 });
    await expect.poll(() => page.evaluate(() => (document.activeElement?.getAttribute('aria-label') ?? '').endsWith(' Menu'))).toBe(true);
  });

  const GROUPS = '/_/admin/access/groups?ui=next';
  const groupPage = (name: string) => `/_/admin/access/groups/${name}?ui=next`;
  /** A group of its own (made through the API, removed in afterAll by its rc- prefix); returns its id. */
  async function makeGroup(baseURL: string | undefined, name: string): Promise<number> {
    const ctx = await admin(baseURL);
    const res = await ctx.post('/_/api/admin/groups', { data: { name, description: '', permissions: [] } });
    expect(res.ok(), await res.text()).toBe(true);
    const id = (await res.json()).id as number;
    await ctx.dispose();
    return id;
  }

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Groups screens render cleanly: ${theme}, ${width}px`, async ({ page, baseURL }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // 1. The list, the filter, and a filter that matches nothing.
        await signInWithKeys(page, GROUPS);
        await expect(page.getByRole('heading', { level: 1, name: 'Groups' })).toBeVisible({ timeout: 30_000 });
        const table = page.getByRole('table', { name: 'Groups' });
        await expect(table.getByRole('link', { name: GROUP })).toBeVisible();
        await check(page, testInfo, `groups-${tag}`);
        const filter = page.getByRole('searchbox', { name: 'Filter groups' });
        await filter.focus();
        expect.soft(await focusRings(page), `${tag}: the filter's focus rings`).toEqual(['next-filter']);
        await filter.fill('no-such-group');
        await expect(page.getByText('No Groups Match')).toBeVisible();
        await check(page, testInfo, `groups-no-match-${tag}`);
        await page.getByRole('button', { name: 'Clear Filter' }).click();
        await expect(table.getByRole('link', { name: GROUP })).toBeVisible();

        // 2. New Group: Create waits for a valid name.
        await page.getByRole('button', { name: 'New Group' }).click();
        const dialog = page.getByRole('dialog', { name: 'New Group' });
        await expect(dialog.getByRole('textbox', { name: 'Name' })).toBeFocused();
        await expect(dialog.getByRole('button', { name: 'Create Group' })).toBeDisabled();
        await dialog.getByRole('textbox', { name: 'Name' }).fill(GROUP);
        await expect(dialog.getByText('A group with this name exists')).toBeVisible();
        await expect(dialog.getByRole('button', { name: 'Create Group' })).toBeDisabled();
        await check(page, testInfo, `new-group-${tag}`);
        await escapeDiscarding(page);
        await expect(dialog).toBeHidden();

        // 3. The detail, then each of its dialogs.
        await table.getByRole('link', { name: GROUP }).click();
        await expect(page.getByRole('heading', { level: 1, name: GROUP })).toBeVisible();
        await expect(page.getByRole('heading', { level: 2, name: 'Members' })).toBeVisible();
        await check(page, testInfo, `group-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: group detail tab stops`).toEqual([]);
        const dialogs: [string, RegExp][] = [
          ['Add Permission Rule…', /^Add Permission Rule$/],
          ['Rename Group…', /^Rename Group /],
          ['Add Members…', /^Add Members to /],
        ];
        for (const [button, title] of dialogs) {
          await page.getByRole('button', { name: button }).click();
          await expect(page.getByRole('dialog', { name: title })).toBeVisible();
          await check(page, testInfo, `${button.split(' ')[0].toLowerCase()}-${button.split(' ')[1].toLowerCase().replace('…', '')}-group-${tag}`);
          await page.keyboard.press('Escape');
          await expect(page.getByRole('dialog')).toHaveCount(0);
        }
        await page.getByRole('button', { name: 'Delete Group…' }).click();
        await expect(page.getByRole('alertdialog', { name: `Delete Group ${GROUP}?` })).toBeVisible();
        await check(page, testInfo, `delete-group-${tag}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('alertdialog')).toHaveCount(0);

        // 4. A rule list that changed while the dialog was open: the banner offers Reload and Apply.
        const name = `rc-g-${tag}`;
        const id = await makeGroup(baseURL, name);
        await page.goto(groupPage(name));
        await page.getByRole('button', { name: 'Add Permission Rule…' }).click({ timeout: 30_000 });
        const rule = page.getByRole('dialog', { name: 'Add Permission Rule' });
        await rule.getByRole('textbox', { name: 'Bucket and Prefix' }).fill('releases/*');
        await rule.getByRole('checkbox', { name: /^Read/ }).focus();
        await page.keyboard.press('Space');
        const ctx = await admin(baseURL);
        const other = await ctx.put(`/_/api/admin/groups/${id}`, { headers: { 'If-Match': '*' }, data: { permissions: [{ id: 0, effect: 'Allow', actions: ['list'], resources: ['*'] }] } });
        expect(other.ok(), await other.text()).toBe(true);
        await ctx.dispose();
        await rule.getByRole('button', { name: 'Add Rule' }).click();
        const reapply = page.getByRole('button', { name: 'Reload and Apply' });
        await expect(reapply).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `group-conflict-${tag}`);
        await reapply.click();
        await expect(page.getByText('Change applied')).toBeVisible({ timeout: 30_000 });
        await expect(reapply).toHaveCount(0);
        await expect(page.getByRole('button', { name: /^Allow releases\/\*/ })).toBeVisible();
      });
    }
  }

  test('Groups: the URL holds the view, Back works, and a closed dialog gives focus back', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signInWithKeys(page, `${GROUPS}&q=rc-eng&sort=members-desc`);
    const table = page.getByRole('table', { name: 'Groups' });
    await expect(table.getByRole('link', { name: GROUP })).toBeVisible({ timeout: 30_000 });
    const filter = page.getByRole('searchbox', { name: 'Filter groups' });
    await expect(filter).toHaveValue('rc-eng');
    await expect(table.getByRole('columnheader', { name: /^Members/ })).toHaveAttribute('aria-sort', 'descending');

    await table.getByRole('link', { name: GROUP }).click();
    await expect(page.getByRole('heading', { level: 1, name: GROUP })).toBeVisible();
    await page.getByRole('navigation', { name: 'Location' }).getByRole('link', { name: 'Groups' }).click();
    await expect(page).toHaveURL(/\/_\/admin\/access\/groups\?ui=next$/);
    await page.goBack();
    await expect(page.getByRole('heading', { level: 1, name: GROUP })).toBeVisible();
    await page.goBack();
    await expect(filter).toHaveValue('rc-eng');

    // A group the server does not know is a page, not a crash.
    await page.goto(groupPage('no-such-group'));
    await expect(page.getByText('No Group Named “no-such-group”')).toBeVisible({ timeout: 30_000 });

    // New Group: Esc returns to its button; a created group opens its page with focus on the heading.
    await page.goto(GROUPS);
    const newGroup = page.getByRole('button', { name: 'New Group' });
    await newGroup.focus({ timeout: 30_000 });
    await page.keyboard.press('Enter');
    const dialog = page.getByRole('dialog', { name: 'New Group' });
    await expect(dialog.getByRole('textbox', { name: 'Name' })).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    await expectFocused(newGroup, 'New Group, Esc');
    await page.keyboard.press('Enter');
    const name = 'rc-focus-group';
    await page.keyboard.type(name);
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(new RegExp(`/_/admin/access/groups/${name}\\?ui=next$`), { timeout: 30_000 });
    await expectFocused(page.getByRole('heading', { level: 1, name }), 'created group');

    // The dialogs of the detail return to their buttons.
    for (const button of ['Add Permission Rule…', 'Rename Group…', 'Add Members…', 'Delete Group…']) {
      const opener = page.getByRole('button', { name: button });
      await opener.focus();
      await page.keyboard.press('Enter');
      await expect(page.locator('[role="dialog"], [role="alertdialog"]')).toHaveCount(1);
      await page.keyboard.press('Escape');
      await expect(page.locator('[role="dialog"], [role="alertdialog"]')).toHaveCount(0);
      await expectFocused(opener, button);
    }

    // Delete from the list: focus goes to the next row's menu.
    await page.goto(GROUPS);
    const rowMenu = page.getByRole('button', { name: `${name} Menu` });
    await rowMenu.focus({ timeout: 30_000 });
    await page.keyboard.press('Enter');
    await page.getByRole('menuitem', { name: 'Delete Group…' }).focus();
    await page.keyboard.press('Enter');
    await page.getByRole('alertdialog').getByRole('button', { name: 'Delete Group' }).click();
    await expect(page.getByRole('link', { name, exact: true })).toHaveCount(0, { timeout: 30_000 });
    await expect.poll(() => page.evaluate(() => (document.activeElement?.getAttribute('aria-label') ?? '').endsWith(' Menu'))).toBe(true);
  });

  test('Groups: a member removed and added back with Undo; a removed rule comes back with Undo', async ({ page, baseURL }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    const name = 'rc-undo-group';
    const id = await makeGroup(baseURL, name);
    const ctx = await admin(baseURL);
    const users = (await (await ctx.get('/_/api/admin/users')).json()) as Array<{ id: number; name: string }>;
    const ci = users.find((u) => u.name === CI)!;
    expect((await ctx.put(`/_/api/admin/groups/${id}`, { headers: { 'If-Match': '*' }, data: { add_member_ids: [ci.id], permissions: [{ id: 0, effect: 'Allow', actions: ['read'], resources: ['undo/*'] }] } })).ok()).toBe(true);
    await ctx.dispose();

    await signInWithKeys(page, groupPage(name));
    const remove = page.getByRole('button', { name: `Remove ${CI}` });
    await expect(remove).toBeVisible({ timeout: 30_000 });
    await remove.click();
    await expect(remove).toHaveCount(0);
    await expect.poll(() => page.evaluate(() => document.activeElement !== document.body)).toBe(true);
    await page.getByRole('button', { name: 'Undo', exact: true }).click();
    await expect(remove).toBeVisible({ timeout: 30_000 });

    // The rule row opens its dialog; Remove Rule applies at once, and Ctrl+Z runs the notice's Undo.
    const ruleRow = page.getByRole('button', { name: /undo\/\*/ });
    await ruleRow.click();
    await page.getByRole('dialog', { name: /Permission Rule/ }).getByRole('button', { name: 'Remove Rule' }).click();
    await expect(ruleRow).toHaveCount(0, { timeout: 30_000 });
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await page.keyboard.press('Control+z');
    await expect(ruleRow).toBeVisible({ timeout: 30_000 });
  });

  test('Groups: a refused, a doubled and a slow write', async ({ page, baseURL }) => {
    test.setTimeout(300_000);
    await page.setViewportSize({ width: 1280, height: 800 });
    /** A group of its own for each run (a slow write goes through). */
    const throwaway = async (run: string) => {
      const name = `rc-gw-${run}-${Date.now().toString(36)}`;
      await makeGroup(baseURL, name);
      await page.goto(groupPage(name));
      await expect(page.getByRole('heading', { level: 1, name })).toBeVisible({ timeout: 30_000 });
      return name;
    };
    const sites: WriteSite[] = [
      {
        name: 'New Group',
        path: /\/api\/admin\/groups$/,
        open: async (p, run) => {
          await p.goto(GROUPS);
          await p.getByRole('button', { name: 'New Group' }).click({ timeout: 30_000 });
          const dialog = p.getByRole('dialog', { name: 'New Group' });
          const field = dialog.getByRole('textbox', { name: 'Name' });
          await field.fill(`rc-gn-${run}-${Date.now().toString(36)}`);
          return { dialog, press: dialog.getByRole('button', { name: 'Create Group' }), field };
        },
      },
      {
        name: 'Add Permission Rule',
        path: /\/api\/admin\/groups\/\d+$/,
        open: async (p, run) => {
          await throwaway(run);
          await p.getByRole('button', { name: 'Add Permission Rule…' }).click();
          const dialog = p.getByRole('dialog', { name: 'Add Permission Rule' });
          const field = dialog.getByRole('textbox', { name: 'Bucket and Prefix' });
          await field.fill('releases/write-test/*');
          await dialog.getByRole('checkbox', { name: /^Read/ }).focus();
          await p.keyboard.press('Space');
          return { dialog, press: dialog.getByRole('button', { name: 'Add Rule' }), field };
        },
      },
      {
        name: 'Add Members',
        path: /\/api\/admin\/groups\/\d+$/,
        open: async (p, run) => {
          await throwaway(run);
          await p.getByRole('button', { name: 'Add Members…' }).click();
          const dialog = p.getByRole('dialog', { name: /^Add Members to / });
          await dialog.getByText(CI, { exact: true }).click();
          return { dialog, press: dialog.getByRole('button', { name: 'Add Member' }) };
        },
      },
      {
        name: 'Rename Group',
        path: /\/api\/admin\/groups\/\d+$/,
        open: async (p, run) => {
          await throwaway(run);
          await p.getByRole('button', { name: 'Rename Group…' }).click();
          const dialog = p.getByRole('dialog', { name: /^Rename Group / });
          const field = dialog.getByRole('textbox', { name: 'Name' });
          await field.fill(`rc-gr-${run}-${Date.now().toString(36)}`);
          return { dialog, press: dialog.getByRole('button', { name: 'Rename' }), field };
        },
      },
      {
        name: 'Delete Group',
        path: /\/api\/admin\/groups\/\d+$/,
        open: async (p, run) => {
          await throwaway(run);
          await p.getByRole('button', { name: 'Delete Group…' }).click();
          const dialog = p.getByRole('alertdialog', { name: /^Delete Group/ });
          return { dialog, press: dialog.getByRole('button', { name: 'Delete Group' }) };
        },
      },
    ];
    await signInWithKeys(page, GROUPS);
    await expect(page.getByRole('heading', { level: 1, name: 'Groups' })).toBeVisible({ timeout: 30_000 });
    for (const site of sites) await writeChecks(page, site);
  });

  test('Users and Groups: with a touch screen every control has a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await signInWithKeys(page, LIST);
    await expect(page.getByRole('table', { name: 'Users' }).getByRole('link', { name: CI })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'users').toEqual([]);
    await page.goto(`/_/admin/access/users/${CI}?ui=next`);
    await expect(page.getByRole('heading', { level: 1, name: CI })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'user').toEqual([]);
    await page.goto(GROUPS);
    await expect(page.getByRole('table', { name: 'Groups' }).getByRole('link', { name: GROUP })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'groups').toEqual([]);
    await page.goto(groupPage(GROUP));
    await expect(page.getByRole('heading', { level: 1, name: GROUP })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'group').toEqual([]);
    for (const button of ['Rename Group…', 'Add Members…']) {
      await page.getByRole('button', { name: button }).click();
      await expect(page.getByRole('dialog')).toBeVisible();
      expect.soft(await smallTouchTargets(page), button).toEqual([]);
      await page.keyboard.press('Escape');
      await expect(page.getByRole('dialog')).toHaveCount(0);
    }
    await ctx.close();
  });
});

// After the Users tests: the proxy is open again, and this test makes the first user in the New User dialog.
test.describe('First user', () => {
  const KEY = 'RCFIRSTKEY000001';
  const SECRET = 'rc-first-secret-0123456789abcdef';

  test.afterAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    for (const u of (await (await ctx.get('/_/api/admin/users')).json()) as Array<{ id: number }>) await deleteUserConfirmingOpenAccess(ctx, u.id);
    await ctx.dispose();
  });

  test('the first user from New User: the Objects screen then leads to Sign In, and back to the same place', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    const url = `/_/browse/${BUCKET}/docs/?ui=next`;
    await page.goto(url);
    await expect(page.getByRole('link', { name: 'readme.md' })).toBeVisible({ timeout: 30_000 });

    // Settings with the admin password; the first user switches sign-in to access keys.
    await signIn(page, '/_/admin/access/users?ui=next');
    await page.getByRole('main').getByRole('button', { name: 'New User…' }).click();
    const dialog = page.getByRole('dialog', { name: 'New User' });
    await dialog.getByRole('textbox', { name: 'Name' }).fill('rc-first');
    await dialog.getByText('Enter existing keys').click();
    await dialog.getByRole('textbox', { name: 'Access Key ID' }).fill(KEY);
    await dialog.getByRole('textbox', { name: 'Secret Access Key' }).fill(SECRET);
    await dialog.getByRole('combobox', { name: 'Own rules' }).selectOption({ label: 'Full access (admin)' });
    await dialog.getByRole('button', { name: 'Create User' }).click();
    const secret = page.getByRole('dialog', { name: 'User Created' });
    await expect(secret.getByText('You now sign in with an access key')).toBeVisible({ timeout: 30_000 });
    // Keys the admin typed: no one-time warning, and Close does not ask.
    await expect(secret).not.toContainText('shows only now');
    await secret.getByRole('button', { name: 'Close' }).click();
    await expect(page.getByRole('dialog')).toHaveCount(0);

    // This page's open-access sign-in no longer lists: one message that says why, Sign In, no count.
    await page.goto(url);
    const signInButton = page.getByRole('button', { name: 'Sign In…' });
    await expect(signInButton).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText(/now asks for an access key/)).toHaveCount(1);
    await expect(page.getByText(/secret key is wrong/)).toHaveCount(0);
    await expect(page.getByRole('button', { name: /^Upload/ })).toHaveCount(0);
    await expect(page.locator('.kit-path__caption')).toHaveCount(0);
    await signInButton.click();
    await page.getByLabel(/^Access key ID$/i).fill(KEY);
    await page.getByLabel(/^Secret access key$/i).fill(SECRET);
    await page.getByRole('button', { name: /^Sign in$/i }).click();
    await expect(page.getByRole('link', { name: 'readme.md' })).toBeVisible({ timeout: 30_000 });
    expect(new URL(page.url()).pathname + new URL(page.url()).search).toBe(url);
  });
});

// #212: what an administrator sees of savings and backend health on the Objects screen.
const SV = `${BUCKET}-sv`;
const SV_BASE = Buffer.from(Array.from({ length: 300_000 }, (_, i) => (i * 131) % 251));

/** Sign in as the administrator through the Settings gate, then open `url`. */
async function adminAt(page: Page, url: string) {
  await signIn(page, '/_/admin/storage/backends?ui=next');
  await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });
  await page.goto(url);
}

/** Answer GET /backends with the real list, the backend `default` probed as unreachable (or healthy). */
async function backendHealth(page: Page, status: () => 'unreachable' | 'healthy') {
  // The host's own disk level must not add its banner.
  await page.route('**/_/api/admin/storage/status', (r) => r.fulfill({ json: { state: 'healthy', largest_file: 1000 } }));
  await page.route('**/_/api/admin/backends', async (route) => {
    const res = await route.fetch();
    const body = await res.json();
    for (const b of body.backends) if (b.name === 'default') b.health = status() === 'healthy' ? { status: 'healthy', probed_at: 1 } : { status: 'unreachable', detail: 'connect refused', probed_at: 1 };
    await route.fulfill({ response: res, json: body });
  });
}

test.describe('Savings and backend health', () => {
  test.beforeAll(async ({ playwright, baseURL }) => {
    const api = await playwright.request.newContext({ baseURL });
    expect((await api.put(`/${SV}`)).ok()).toBe(true);
    const v2 = Buffer.from(SV_BASE);
    v2[10] = 1;
    for (const [key, body] of [['app/v1.bin', SV_BASE], ['app/v2.bin', v2], ['lib/sub/v1.bin', SV_BASE], ['lib/sub/v2.bin', v2], ['notes.txt', Buffer.from('notes')]] as const) expect((await api.put(`/${SV}/${key}`, { data: body })).ok()).toBe(true);
    await api.dispose();
    // A snapshot of app/ (no subfolder) and of lib/ (one subfolder): the caption reads it, and no navigation starts one.
    const ctx = await admin(baseURL);
    for (const prefix of ['app/', 'lib/']) {
      expect((await ctx.post('/_/api/admin/jobs', { data: { kind: 'scan', params: { bucket: SV, prefix } } })).ok()).toBe(true);
      await expect.poll(async () => (await (await ctx.get(`/_/api/admin/usage/${SV}?prefix=${prefix}`)).json()).scan !== null, { timeout: 30_000 }).toBe(true);
    }
    await ctx.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Savings and the backend banner render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        const main = page.getByRole('main');
        const jobs: string[] = [];
        page.on('request', (r) => {
          if (r.method() === 'POST' && new URL(r.url()).pathname === '/_/api/admin/jobs') jobs.push(r.url());
        });

        // A folder with a snapshot and no subfolder: its sizes are in the list, so the line holds only the disk size, the saving and the age.
        await adminAt(page, `/_/browse/${SV}/app/?ui=next`);
        await expect(main.getByText(/^≈ .+ on disk · ≈ \d+% saved · scanned .+$/)).toBeVisible({ timeout: 30_000 });
        await expect(main.getByText(/^With subfolders/)).toHaveCount(0);
        await check(page, testInfo, `savings-${tag}`);
        // A folder with a subfolder: the line says that it counts the subfolders too.
        await page.goto(`/_/browse/${SV}/lib/?ui=next`);
        await expect(main.getByText(/^With subfolders: ≈ .+ on disk · ≈ \d+% saved · scanned .+$/)).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `savings-sub-${tag}`);
        // The bucket root reads the running counter: no snapshot line.
        await page.goto(`/_/browse/${SV}/?ui=next`);
        await expect(main.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
        await expect(main.getByText(/^With subfolders/)).toHaveCount(0);
        expect(jobs, 'no scan starts on navigation').toEqual([]);

        // The sidebar names each bucket's saving (a drawer on a narrow page).
        const drawer = page.getByRole('button', { name: 'Buckets', exact: true });
        if (await drawer.isVisible()) await drawer.click();
        await expect(page.getByRole('navigation', { name: 'Buckets' }).getByRole('link', { name: new RegExp(`^${SV}.*\\d+% saved`) })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `sidebar-savings-${tag}`);
        if (await drawer.isVisible()) await page.keyboard.press('Escape');

        // A delta object: the pane says what it is stored against.
        await page.goto(`/_/browse/${SV}/app/?object=app/v2.bin&ui=next`);
        const pane = page.getByRole('complementary', { name: 'v2.bin' });
        await expect(pane.getByText('Stored as a delta against this folder’s baseline')).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `details-delta-${tag}`);

        // The bucket's backend gates: one banner, its button on the keyboard path.
        await backendHealth(page, () => 'unreachable');
        await page.goto(`/_/browse/${SV}/app/?ui=next`);
        const banner = page.locator('.kit-banner');
        await expect(banner).toHaveText(/The backend of this bucket, “default”, does not answer/, { timeout: 30_000 });
        await expect(banner).toHaveCount(1);
        await check(page, testInfo, `backend-down-${tag}`);
        await page.locator('#objects-main').focus();
        await page.keyboard.press('Shift+Tab');
        expect.soft(await keyboardDefects(page, 60, 'Shift+Tab'), `${tag}: banner tab stops`).toEqual([]);
        await banner.getByRole('link', { name: 'Open Backends' }).click();
        await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });
      });
    }
  }

  test('the banner clears within 15 s of recovery; its button has a 44 px target on a touch screen', async ({ browser, baseURL }) => {
    test.setTimeout(120_000);
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await page.clock.install();
    let status: 'unreachable' | 'healthy' = 'unreachable';
    await backendHealth(page, () => status);
    await adminAt(page, `/_/browse/${SV}/?ui=next`);
    const banner = page.locator('.kit-banner');
    await expect(banner).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'banner').toEqual([]);
    status = 'healthy';
    // 15 s of page time: the banner's next look at the backends must come within it.
    await page.clock.fastForward(15_000);
    await expect(banner).toHaveCount(0, { timeout: 5_000 });
    await ctx.close();
  });

  test('a session that is not an administrator sends no /usage and no /backends request', async ({ page }) => {
    const admin: string[] = [];
    page.on('request', (r) => {
      if (/^\/_\/api\/admin\/(usage|backends)\b/.test(new URL(r.url()).pathname)) admin.push(r.url());
    });
    await page.goto(`/_/browse/${SV}/app/?ui=next`);
    await expect(page.getByRole('main').getByRole('link', { name: 'v1.bin' })).toBeVisible({ timeout: 30_000 });
    await page.goto(`/_/browse/${SV}/app/?object=app/v2.bin&ui=next`);
    await expect(page.getByRole('complementary', { name: 'v2.bin' })).toBeVisible({ timeout: 30_000 });
    await page.waitForTimeout(1_000);
    expect(admin).toEqual([]);
    await expect(page.getByText(/^With subfolders/)).toHaveCount(0);
    await expect(page.locator('.kit-tree__meta').getByText(/saved/)).toHaveCount(0);
  });
});

test.describe('Go To', () => {
  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Go To renders cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await page.goto(`/_/browse/${BUCKET}/?ui=next`);
        await expect(page.getByRole('main').getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
        await page.locator('#objects-main').focus();
        await page.keyboard.press('Control+k');
        const dialog = page.getByRole('dialog', { name: 'Go To' });
        const field = dialog.getByRole('combobox', { name: 'Go To' });
        await expect(field).toBeFocused();
        // An empty query lists only the first 8 buckets: the name is looked up below, by typing it.
        await expect(dialog.getByRole('option').first()).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `goto-${tag}`);
        await field.fill(BUCKET);
        await expect(dialog.getByRole('status')).toHaveText(/^\d+ results?$/);
        await expect(dialog.getByRole('option').first()).toHaveText(BUCKET);
        await check(page, testInfo, `goto-query-${tag}`);
        await field.fill('zzzz-nothing');
        // The field never names an active row that left the list, not even during react-aria's 500 ms delay.
        expect(await field.evaluate((el) => { const id = el.getAttribute('aria-activedescendant'); return id === null || document.getElementById(id) !== null ? null : id; }), `${tag}: aria-activedescendant names a removed row`).toBeNull();
        await expect(dialog.getByRole('status')).toHaveText(/^No (results|places match\. You can search the bucket)$/);
        await check(page, testInfo, `goto-none-${tag}`);
        // A path completes its child folders; Enter opens the active one.
        await field.fill(`${BUCKET}/`);
        const folders = dialog.getByRole('group', { name: 'Folders' });
        await expect(folders.getByRole('option', { name: `${BUCKET}/app/` })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `goto-path-${tag}`);
        await page.keyboard.type('ap');
        await expect(folders.getByRole('option')).toHaveText([`${BUCKET}/app/`]);
        await page.keyboard.press('Enter');
        await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/app/\\?ui=next$`));
        await expect(dialog).toBeHidden();
        // Esc closes it; focus is back where Ctrl+K was pressed.
        await page.locator('#objects-main').focus();
        await page.keyboard.press('Control+k');
        await expect(dialog.getByRole('group', { name: 'Recent' }).getByRole('option', { name: `${BUCKET}/app/` })).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(dialog).toBeHidden();
        await expect(page.locator('#objects-main')).toBeFocused();

        // An administrator also goes to settings pages; Enter opens the active one.
        await adminAt(page, `/_/browse/${BUCKET}/?ui=next`);
        await expect(page.getByRole('main').getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
        await page.locator('#objects-main').focus();
        await page.keyboard.press('Control+k');
        await expect(dialog.getByRole('group', { name: 'Settings' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `goto-admin-${tag}`);
        // An admin session finds backends (and users) by name.
        await page.keyboard.type('default');
        await expect(dialog.getByRole('group', { name: 'Backends' }).getByRole('option', { name: 'default' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `goto-backends-${tag}`);
        await dialog.getByRole('combobox', { name: 'Go To' }).fill('');
        await page.keyboard.type('backends');
        await page.keyboard.press('Enter');
        await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });
        // The place is the first recent one now.
        await page.locator('#settings-main').focus();
        await page.keyboard.press('Control+k');
        await expect(dialog.getByRole('group', { name: 'Recent' }).getByRole('option').first()).toHaveText('BackendsStorage');
        await page.keyboard.press('Escape');
      });
    }
  }

  test('a session that is not an administrator sends no users, groups or backends request from Go To', async ({ page }) => {
    const admin: string[] = [];
    page.on('request', (r) => {
      if (/^\/_\/api\/admin\/(users|groups|backends)\b/.test(new URL(r.url()).pathname)) admin.push(r.url());
    });
    await page.goto(`/_/browse/${BUCKET}/?ui=next`);
    await expect(page.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
    await page.locator('#objects-main').focus();
    await page.keyboard.press('Control+k');
    const dialog = page.getByRole('dialog', { name: 'Go To' });
    await expect(dialog.getByRole('option').first()).toBeVisible({ timeout: 30_000 });
    await page.keyboard.type('def');
    await page.waitForTimeout(1_000);
    expect(admin).toEqual([]);
    await expect(dialog.getByRole('group', { name: 'Backends' })).toHaveCount(0);
  });

  test('with a touch screen every row and the field have a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await page.goto(`/_/browse/${BUCKET}/?ui=next`);
    await expect(page.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Main Menu' }).click();
    await page.getByRole('menuitem', { name: 'Go To…' }).click();
    const dialog = page.getByRole('dialog', { name: 'Go To' });
    await expect(dialog.getByRole('option').first()).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'go to').toEqual([]);
    const field = await dialog.locator('.kit-palette__field').boundingBox();
    expect(field?.height).toBeGreaterThanOrEqual(44);
    await ctx.close();
  });
});

test.describe('Search Bucket', () => {
  const SEARCH = '**/_/api/admin/objects/search?*';
  /** Answer each search request with the next page; `hold` keeps a request open until released. */
  async function searchPages(page: Page, pages: (object | 'hold')[], seen: string[] = []) {
    const queue = [...pages];
    let release: () => void = () => undefined;
    const held = new Promise<void>((r) => (release = r));
    await page.route(SEARCH, async (route) => {
      seen.push(new URL(route.request().url()).searchParams.get('cursor') ?? '');
      const next = queue.shift() ?? 'hold';
      if (next === 'hold') {
        await held;
        return route.abort().catch(() => undefined);
      }
      const { status = 200, ...body } = next as { status?: number };
      await route.fulfill({ status, json: body });
    });
    return release;
  }
  const truncated = (cursor: string, scanned = 20_000) => ({ matches: [], scanned, cursor, complete: false });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Search Bucket renders cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        const searches: string[] = [];
        page.on('request', (r) => {
          if (new URL(r.url()).pathname === '/_/api/admin/objects/search') searches.push(r.url());
        });
        await page.goto(`/_/browse/${BUCKET}/app/?ui=next`);
        await page.getByRole('button', { name: 'Folder Menu', exact: true }).click({ timeout: 30_000 });
        await page.getByRole('menuitem', { name: 'Search Bucket…' }).click();
        await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/app/\\?ui=next&view=search$`));
        const field = page.getByRole('searchbox', { name: `Search objects in ${BUCKET}/app/, including subfolders` });
        // 1. Idle: the scope is stated and the field has focus.
        await expect(field).toBeFocused();
        await expect(page.getByText(`Every object in ${BUCKET}/app/, including subfolders`)).toBeVisible();
        await check(page, testInfo, `search-idle-${tag}`);

        // 2. Complete with results: Enter starts it; the full path shows.
        await page.keyboard.type('LINUX');
        await page.keyboard.press('Enter');
        const results = page.getByRole('table', { name: `Objects in ${BUCKET}/app/, including subfolders that hold “LINUX”` });
        // A cut name keeps a hidden whole copy: a link is named by its full path, once.
        await expect(results.getByRole('link')).toHaveCount(2, { timeout: 30_000 });
        await expect(results.getByRole('link').nth(0)).toHaveAccessibleName('app/v1.0.0/app-linux-x86_64.tar.gz');
        await expect(results.getByRole('link').nth(1)).toHaveAccessibleName('app/v1.0.1/app-linux-x86_64.tar.gz');
        await expect(page.getByRole('status').filter({ hasText: 'Search complete' })).toHaveText('Search complete: 2 matches in 2 objects');
        await expect(page).toHaveURL(/view=search&find=LINUX$/);
        await expect(field).toBeFocused();
        await check(page, testInfo, `search-results-${tag}`);
        expect.soft(await keyboardDefects(page), `${tag}: search tab stops`).toEqual([]);

        // A reload keeps the text and sends no request.
        const before = searches.length;
        await page.reload();
        await expect(field).toHaveValue('LINUX', { timeout: 30_000 });
        await expect(page.getByRole('heading', { name: 'Search Objects' })).toBeVisible();
        await page.waitForTimeout(500);
        expect(searches.length, 'a reload starts no scan').toBe(before);

        // 3. No results: said only when the scan is complete.
        await field.fill('zzzz-nothing');
        await page.keyboard.press('Enter');
        await expect(page.getByRole('heading', { name: 'No Results Found' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `search-none-${tag}`);

        // 4. Running, then Stop: partial, never "No Results Found"; focus stays on the field.
        const seen: string[] = [];
        const release = await searchPages(page, [truncated('c1'), 'hold'], seen);
        await field.fill('beta');
        await page.keyboard.press('Enter');
        await expect(page.getByRole('heading', { name: 'Searching…' })).toBeVisible();
        await expect(page.getByText('Searching… 20,000 objects scanned, 0 matches')).toBeVisible();
        await page.getByRole('button', { name: 'Stop' }).click();
        release();
        await expect(page.getByRole('heading', { name: 'No Match Yet' })).toBeVisible();
        await expect(page.getByText(/^Partial: stopped after 20,000 objects/)).toBeVisible();
        await expect(page.getByRole('heading', { name: 'No Results Found' })).toHaveCount(0);
        await expect(field).toBeFocused();
        // The click after Stop starts no new scan.
        expect(seen).toEqual(['', 'c1']);
        await check(page, testInfo, `search-partial-${tag}`);
        await page.unroute(SEARCH);

        // 5. A refused call: a clear state, and Retry resumes from the last cursor.
        const cursors: string[] = [];
        await searchPages(page, [truncated('c1'), { status: 403, error: 'forbidden', message: 'AccessDenied: no list here' }, { matches: [], scanned: 5, cursor: null, complete: true }], cursors);
        await field.fill('gamma');
        await page.keyboard.press('Enter');
        await expect(page.getByRole('heading', { name: 'The Search Stopped' })).toBeVisible();
        await check(page, testInfo, `search-failed-${tag}`);
        await page.getByRole('button', { name: 'Retry' }).click();
        await expect(page.getByRole('heading', { name: 'No Results Found' })).toBeVisible();
        expect(cursors).toEqual(['', 'c1', 'c1']);
        await page.unroute(SEARCH);

        // A result opens the object's details in its folder.
        await field.fill('linux');
        await page.keyboard.press('Enter');
        await page.getByRole('link', { name: 'app/v1.0.1/app-linux-x86_64.tar.gz' }).click({ timeout: 30_000 });
        await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/app/v1.0.1/\\?object=app%2Fv1.0.1%2Fapp-linux-x86_64.tar.gz&ui=next$`));
        await expect(page.getByRole('complementary', { name: 'app-linux-x86_64.tar.gz' })).toBeVisible({ timeout: 30_000 });
        // Back shows the last scan again, with no new request.
        const atBack = searches.length;
        await page.goBack();
        await expect(page.getByRole('link', { name: 'app/v1.0.1/app-linux-x86_64.tar.gz' })).toBeVisible({ timeout: 30_000 });
        expect(searches.length).toBe(atBack);
        // Esc closes the view.
        await field.focus();
        await page.keyboard.press('Escape');
        await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/app/\\?ui=next$`));
        await expect(page.getByRole('table', { name: 'Objects in app/' })).toBeVisible();
      });
    }
  }

  test('the live progress is announced at most every 3 seconds', async ({ page }) => {
    // The text is in the URL already: Enter starts the scan in this view, with no new mount.
    await page.goto(`/_/browse/${BUCKET}/?ui=next&view=search&find=delta`);
    const pages = Array.from({ length: 60 }, (_, i) => truncated(`c${i + 1}`, 1_000));
    const queue = [...pages, { matches: [], scanned: 0, cursor: null, complete: true }];
    await page.route(SEARCH, async (route) => {
      await new Promise((r) => setTimeout(r, 100));
      await route.fulfill({ json: queue.shift() });
    });
    const status = page.locator('.next-search [role="status"]');
    await expect(status).toBeAttached({ timeout: 30_000 });
    await status.evaluate((el) => {
      const w = window as unknown as { said: [number, string][] };
      w.said = [];
      new MutationObserver(() => w.said.push([performance.now(), el.textContent ?? ''])).observe(el, { childList: true, characterData: true, subtree: true });
    });
    await page.getByRole('searchbox', { name: /^Search objects in/ }).press('Enter');
    await expect(status).toHaveText(/^Search complete: 0 matches in 60,000 objects$/, { timeout: 30_000 });
    const said = await page.evaluate(() => (window as unknown as { said: [number, string][] }).said.filter(([, t]) => t !== ''));
    const progress = said.filter(([, t]) => t.startsWith('Searching…'));
    expect(progress.length, JSON.stringify(said)).toBeGreaterThan(0);
    for (let i = 1; i < progress.length; i++) expect(progress[i][0] - progress[i - 1][0]).toBeGreaterThanOrEqual(2_900);
    // 60 pages, one announcement per 3 s, not one per page.
    expect(progress.length).toBeLessThan(10);
  });

  test('with a touch screen the search controls have a 44 px target', async ({ browser, baseURL }) => {
    const ctx = await browser.newContext({ baseURL, viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true });
    const page = await ctx.newPage();
    await page.goto(`/_/browse/${BUCKET}/?ui=next&view=search`);
    const field = page.getByRole('searchbox', { name: /^Search objects in/ });
    await expect(field).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'search idle').toEqual([]);
    await field.fill('linux');
    await page.keyboard.press('Enter');
    await expect(page.getByRole('link', { name: 'app/v1.0.0/app-linux-x86_64.tar.gz' })).toBeVisible({ timeout: 30_000 });
    expect.soft(await smallTouchTargets(page), 'search results').toEqual([]);
    expect((await page.locator('.next-search .next-filter').boundingBox())?.height).toBeGreaterThanOrEqual(44);
    await ctx.close();
  });
});

test.describe('System and Compression Health', () => {
  const SYSTEM = '/_/admin/system?ui=next';
  const CMP_BUCKET = `rc-cmp-${Date.now().toString(36)}`;
  const COMPRESSION = `/_/admin/diagnostics/delta-efficiency?ui=next&bucket=${CMP_BUCKET}&min=1`;
  const DIALOGS = [
    'Change Largest File…',
    'Change Listen Address…',
    'Change TLS…',
    'Change Caches…',
    'Change Log Level…',
    'Change Sync Bucket…',
    'Show Section YAML…',
    'Export Settings YAML…',
    'Import Settings YAML…',
    'Export Full IAM…',
    'Import Full IAM…',
  ];

  test.beforeAll(async ({ playwright, baseURL }) => {
    const api = await playwright.request.newContext({ baseURL });
    expect((await api.put(`/${CMP_BUCKET}`)).ok()).toBe(true);
    // Four versions of one file: the first is the reference, the others are deltas.
    for (let i = 0; i < 4; i++) {
      const body = Buffer.alloc(300_000, 7);
      body.write(`version-${i}`, 1000 + i * 50);
      expect((await api.put(`/${CMP_BUCKET}/app/app-1.${i}.zip`, { data: body })).ok()).toBe(true);
    }
    await api.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`System and Compression Health render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        await signIn(page, SYSTEM);
        await expect(page.getByRole('heading', { level: 1, name: 'System' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByRole('main').getByRole('heading', { name: 'Storage' })).toBeVisible();
        await check(page, testInfo, `system-${tag}`);
        expect.soft(await keyboardDefects(page, 120), `${tag}: system tab stops`).toEqual([]);
        for (const button of DIALOGS) {
          const opener = page.getByRole('button', { name: button });
          // A setting that a variable of the proxy's environment sets is off and says which variable (its dialog has a unit test).
          if (await opener.isDisabled()) {
            await expect(opener, `${button} is off for a reason`).toHaveAccessibleDescription(/DGP_|environment variable/i);
            continue;
          }
          await opener.click();
          const dialog = page.getByRole('dialog');
          await expect(dialog).toBeVisible();
          await check(page, testInfo, `system-${button.toLowerCase().replace(/[^a-z]+/g, '-')}-${tag}`);
          await page.keyboard.press('Escape');
          await expect(dialog).toHaveCount(0);
        }

        await page.goto(COMPRESSION);
        await expect(page.getByRole('heading', { level: 1, name: 'Compression Health' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByRole('heading', { name: 'No Scan Yet' })).toBeVisible();
        await check(page, testInfo, `compression-empty-${tag}`);
        await page.getByRole('button', { name: 'Scan', exact: true }).click();
        await expect(page.getByRole('heading', { name: 'Verdicts' })).toBeVisible({ timeout: 60_000 });
        await check(page, testInfo, `compression-result-${tag}`);
        expect.soft(await keyboardDefects(page, 120), `${tag}: compression tab stops`).toEqual([]);
        await page.getByRole('button', { name: /^Verify app/ }).first().click();
        await expect(page.getByText(/Verified with \d+ HEAD requests/).first()).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `compression-verified-${tag}`);
      });
    }
  }
});

test.describe('Setup Wizard, admin sign-in and docs', () => {
  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Setup Wizard, admin sign-in and docs render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // The gate screen of a Settings address: the flag stays on it and on the way back.
        await page.goto('/_/admin/setup?ui=next');
        await expect(page.getByRole('textbox', { name: 'Admin Password' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `gate-${tag}`);
        await page.getByRole('textbox', { name: 'Admin Password' }).fill(PASSWORD);
        await page.getByRole('button', { name: 'Sign In' }).click();
        await expect(page.getByRole('heading', { level: 1, name: 'Setup Wizard' })).toBeVisible({ timeout: 30_000 });
        expect(page.url()).toContain('ui=next');

        // Each step until the last one; the wizard never applies here.
        for (let step = 0; step < 6; step++) {
          await check(page, testInfo, `setup-${step}-${tag}`);
          const next = page.getByRole('button', { name: 'Next', exact: true });
          if (!(await next.isVisible()) || (await next.isDisabled())) break;
          await next.click();
        }
        expect.soft(await keyboardDefects(page, 120), `${tag}: wizard tab stops`).toEqual([]);

        // The docs viewer: index, an article, the search palette and a missing page.
        await page.goto('/_/docs?ui=next');
        await expect(page.getByRole('heading', { level: 1, name: 'DeltaGlider Proxy' })).toBeVisible({ timeout: 30_000 });
        // The loading gate has the same h1 and no groups: measure the index, not the gate.
        await expect(page.getByRole('main').getByRole('heading', { level: 2 }).first()).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `docs-index-${tag}`);
        await page.getByRole('main').getByRole('link').first().click();
        await expect(page.getByRole('main').getByRole('heading', { level: 1 })).toBeVisible({ timeout: 30_000 });
        expect(page.url()).toContain('ui=next');
        await check(page, testInfo, `docs-article-${tag}`);
        await page.getByRole('button', { name: 'Search the Docs' }).click();
        await page.keyboard.type('replication');
        await expect(page.getByRole('dialog').getByRole('option').first()).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `docs-search-${tag}`);
        await page.keyboard.press('Escape');
        await page.goto('/_/docs/no-such-page?ui=next');
        await expect(page.getByText(/There is no document at/)).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `docs-missing-${tag}`);
      });
    }
  }
});

test.describe('Objects listing notes', () => {
  test.beforeAll(async ({ playwright, baseURL }) => {
    const api = await playwright.request.newContext({ baseURL });
    for (const n of ['a', 'b', 'c']) expect((await api.put(`/${BUCKET}/packed/${n}.tar.xz`, { data: Buffer.alloc(30_000, n.charCodeAt(0)) })).ok()).toBe(true);
    await api.dispose();
  });

  for (const theme of THEMES) {
    for (const width of [390, 1280]) {
      test(`Objects listing notes render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;
        await page.goto(`/_/browse/${BUCKET}/packed/?ui=next`);
        await expect(page.getByText(/compressed files here are stored whole/)).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `notes-compressed-${tag}`);
        await page.getByRole('button', { name: 'Dismiss the compressed files note' }).click();
        await expect(page.getByText(/compressed files here are stored whole/)).toHaveCount(0);
        await page.goto(`/_/browse/${BUCKET}/no-such-folder/?ui=next`);
        await expect(page.getByRole('heading', { name: 'Nothing Is Stored Here' })).toBeVisible({ timeout: 30_000 });
        await check(page, testInfo, `notes-empty-${tag}`);
      });
    }
  }
});
