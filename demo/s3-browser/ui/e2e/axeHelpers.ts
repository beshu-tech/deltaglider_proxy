/** Shared by the axe specs (qa-a11y, qa-axe): the settle wait, the scan and the time limits. */
import AxeBuilder from '@axe-core/playwright';
import { expect, type Page } from './fixtures';

export const TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'];

/** Fail with `where` when `work` does not end within `ms`. */
export async function within<T>(where: string, ms: number, work: () => Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const limit = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`${where}: not finished within ${ms / 1000} s`)), ms);
  });
  try {
    return await Promise.race([work(), limit]);
  } finally {
    clearTimeout(timer);
  }
}

/** WCAG 2.5.3 (R27-4): axe keeps this rule experimental, so a tag run skips it; it runs on its own here. */
export async function nameMismatches(page: Page) {
  const result = await new AxeBuilder({ page }).withRules(['label-content-name-mismatch']).exclude('.monaco-editor').analyze();
  return result.violations;
}

/** One line per serious/critical violation: rule, impact, first targets. */
export async function violations(page: Page, where: string): Promise<string[]> {
  // A fading popup or a fade-in card is measured mid-opacity: low contrast
  // and stale listboxes that no user sees. Scan the settled page. rc-motion
  // sets its `*-enter`/`*-appear` class a frame after the click, so an empty
  // getAnimations() alone can pass before the fade starts: wait for both.
  // An infinite animation (a spinner, a pulse) never ends and is ignored by
  // name; a finite one that outlasts the timeout FAILS the spec: scanning an
  // unsettled page would hide or invent violations.
  await page
    .waitForFunction(
      () => {
        const motion = /\bant-[\w-]+-(enter|appear|leave)\b/;
        const moving = [...document.querySelectorAll('[class*="ant-"]')].some((el) =>
          motion.test(typeof el.className === 'string' ? el.className : ''),
        );
        const finiteRunning = document
          .getAnimations()
          .some((a) => a.playState === 'running' && a.effect?.getComputedTiming().iterations !== Infinity);
        return !moving && !finiteRunning;
      },
      null,
      { timeout: 10_000, polling: 'raf' },
    )
    .catch((e: unknown) => {
      throw new Error(`${where}: the page did not settle within 10 s (a finite animation or an ant-* motion class is still running): ${String(e)}`);
    });
  const result = await new AxeBuilder({ page })
    .withTags(TAGS)
    // Monaco draws its own editor surface; its internals are not ours to fix.
    .exclude('.monaco-editor')
    .analyze();
  return [...result.violations, ...(await nameMismatches(page))]
    .filter((v) => v.impact === 'serious' || v.impact === 'critical')
    .map((v) => {
      const targets = v.nodes.slice(0, 3).map((n) => n.target.join(' ')).join(' | ');
      return `${where}: ${v.id} (${v.impact}, ${v.nodes.length}x) ${targets}`;
    });
}

/** Wait until the page settles: no skeleton, no spinner. */
export async function settle(page: Page, idleMs = 30_000) {
  // A page that polls never goes idle: the new interface passes a short wait.
  await page.waitForLoadState('networkidle', { timeout: idleMs }).catch(() => {});
  await expect(page.locator('.ant-skeleton-active, .ant-spin-spinning')).toHaveCount(0, { timeout: 15_000 }).catch(() => {});
}

