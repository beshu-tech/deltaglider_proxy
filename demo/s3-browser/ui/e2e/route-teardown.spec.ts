// A route handler still running when its page ends must not fail the test (the R10-3 CI failure).
import { expect, test } from './fixtures';

const WHOAMI = '**/_/api/whoami';

/** Route WHOAMI to a handler that reads the real answer, then keeps running for 1.5 s. */
async function slowHandler(route: { fetch(): Promise<{ text(): Promise<string> }>; fulfill(o: { body: string }): Promise<void> }, started: () => void) {
  const res = await route.fetch();
  started();
  await new Promise((r) => setTimeout(r, 1_500));
  await route.fulfill({ body: await res.text() });
}

test('a handler of the page fixture still running at the end of the test fails nothing', async ({ page, baseURL }) => {
  let started!: () => void;
  const running = new Promise<void>((r) => (started = r));
  await page.route(WHOAMI, (route) => slowHandler(route, started));
  void page.goto(`${baseURL}/_/api/whoami`).catch(() => {});
  await running;
});

test('a handler of a context made by hand still running at the end of the test fails nothing', async ({ browser, baseURL }) => {
  const ctx = await browser.newContext({ baseURL });
  const page = await ctx.newPage();
  let started!: () => void;
  const running = new Promise<void>((r) => (started = r));
  await ctx.route(WHOAMI, (route) => slowHandler(route, started));
  void page.goto(`${baseURL}/_/api/whoami`).catch(() => {});
  await running;
  await ctx.close();
  expect(page.isClosed()).toBe(true);
});
