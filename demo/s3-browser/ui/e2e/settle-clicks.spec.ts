/**
 * A click on a control that still moves is lost under load (stale-edit-merge-classic flaked 3 in 150 runs).
 * The shared fixture makes every pointer action wait until the page stops moving.
 */
import { test, expect, type Page } from './fixtures';

/** A button, plus a mover that stops after `ms`; the button records what moved when it got the click. */
async function pageWithMover(page: Page, mover: string, ms: number) {
  await page.setContent(`
    <style>@keyframes fade { from { opacity: 0 } to { opacity: 1 } } @keyframes spin { to { opacity: 0.5 } }</style>
    <button id="go">go</button>
    ${mover}
    <script>
      window.moving = () => !!document.querySelector('.ant-zoom-appear-active') || document.getAnimations().some((a) => a.playState === 'running' && a.effect.getComputedTiming().iterations !== Infinity);
      document.getElementById('go').onclick = () => { window.hit = window.moving() ? 'moving' : 'settled'; };
      setTimeout(() => { document.querySelectorAll('.ant-zoom-appear-active').forEach((e) => e.className = ''); document.querySelectorAll('.fade').forEach((e) => e.remove()); }, ${ms});
    </script>`);
}

test('a click waits for an AntD enter class to leave', async ({ page }) => {
  await pageWithMover(page, '<div class="ant-modal ant-zoom-appear ant-zoom-appear-active"></div>', 700);
  await page.locator('#go').click();
  expect(await page.evaluate(() => (window as unknown as { hit: string }).hit)).toBe('settled');
});

test('a click waits for a finite CSS animation to end', async ({ page }) => {
  await pageWithMover(page, '<div class="fade" style="animation: fade 700ms forwards">kit dialog</div>', 700);
  await page.locator('#go').click();
  expect(await page.evaluate(() => (window as unknown as { hit: string }).hit)).toBe('settled');
});

test('a click does not wait for a spinner that never ends', async ({ page }) => {
  await pageWithMover(page, '<div style="animation: spin 1s infinite">spinner</div>', 0);
  const start = Date.now();
  await page.locator('#go').click();
  expect(Date.now() - start).toBeLessThan(2_000);
  expect(await page.evaluate(() => (window as unknown as { hit: string }).hit)).toBe('settled');
});

test('a forced click does not wait', async ({ page }) => {
  await pageWithMover(page, '<div class="ant-modal ant-zoom-appear ant-zoom-appear-active"></div>', 1_500);
  await page.locator('#go').click({ force: true });
  expect(await page.evaluate(() => (window as unknown as { hit: string }).hit)).toBe('moving');
});
