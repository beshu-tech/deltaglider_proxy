/**
 * `test` for every e2e spec. With E2E_PROXY_PER_WORKER=1 (scripts/e2e-smoke.sh
 * with more than one worker) each Playwright worker starts its own proxy
 * (scripts/e2e-worker-proxy.sh: a fresh data dir and port) and `baseURL` names
 * it: tests change global proxy state (IAM users, config sections, backends),
 * so two workers must never share one. Otherwise `baseURL` is the one proxy
 * of the Playwright config. A spec reaches the proxy of its worker through
 * `proxy` (never through `process.env`, which names no worker's proxy).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { test as base, expect, type Browser, type BrowserContext, type Page } from '@playwright/test';

export { expect, request } from '@playwright/test';
export type { Browser, BrowserContext, Locator, Page, Request, Response, Route, TestInfo } from '@playwright/test';

const LAUNCHER = fileURLToPath(new URL('../../../../scripts/e2e-worker-proxy.sh', import.meta.url));

/** The proxy a worker talks to: its URL and the data dirs of its filesystem backends. */
export interface Proxy {
  url: string;
  dataDir: string;
  targetDir: string;
}

let current: Proxy | undefined;
/**
 * The proxy of this worker, set before any hook or test of a spec runs. Read it inside a hook, a
 * test or a function, never at module level (the worker has no proxy yet when the file loads).
 */
export const proxy: Proxy = {
  get url() {
    return needProxy().url;
  },
  get dataDir() {
    return needProxy().dataDir;
  },
  get targetDir() {
    return needProxy().targetDir;
  },
};
function needProxy(): Proxy {
  if (!current) throw new Error('proxy is read before the worker set it: use it inside a hook, a test or a function');
  return current;
}

/** `make()` on first use: a module-level client must not read the proxy before the worker has set it. */
export function lazy<T extends object>(make: () => T): T {
  let value: T | undefined;
  const get = () => (value ??= make());
  return new Proxy({} as T, {
    get(_, key) {
      const v = Reflect.get(get(), key);
      return typeof v === 'function' ? v.bind(get()) : v;
    },
  });
}

async function startProxy(workerIndex: number): Promise<{ proxy: Proxy; proc: ChildProcess }> {
  const logOut = process.env.E2E_LOG_OUT ? `${process.env.E2E_LOG_OUT}.w${workerIndex}` : '';
  const proc = spawn('bash', [LAUNCHER, process.env.E2E_AUTH ?? 'open'], {
    env: { ...process.env, E2E_PORT: '', E2E_LOG_OUT: logOut },
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  const dirs = { dataDir: '', targetDir: '' };
  for await (const line of createInterface({ input: proc.stdout! })) {
    const dir = /^E2E_(DATA|TARGET)_DIR=(.*)$/.exec(line);
    if (dir) dirs[dir[1] === 'DATA' ? 'dataDir' : 'targetDir'] = dir[2];
    const m = /^E2E_BASE_URL=(.+)$/.exec(line);
    if (m) return { proxy: { url: m[1], ...dirs }, proc };
  }
  throw new Error(`worker ${workerIndex}: the proxy did not start (exit ${proc.exitCode})`);
}

const IGNORE_ERRORS = { behavior: 'ignoreErrors' } as const;

/**
 * Every context and page a spec makes (the `page` fixture, `browser.newContext()`, `browser.newPage()`) stops
 * its route handlers before it closes: a handler still running then (`route.fetch()` of a page that polls)
 * would throw "Response has been disposed" and fail the test that has already passed.
 */
function quietRoutesOnClose(browser: Browser): void {
  const unroute = (target: BrowserContext | Page) => target.unrouteAll(IGNORE_ERRORS).catch(() => {});
  const newContext = browser.newContext.bind(browser);
  browser.newContext = async (...args) => {
    const ctx = await newContext(...args);
    const closeContext = ctx.close.bind(ctx);
    ctx.close = async (...a) => {
      await Promise.all([unroute(ctx), ...ctx.pages().map(unroute)]);
      return closeContext(...a);
    };
    const newPage = ctx.newPage.bind(ctx);
    ctx.newPage = async () => {
      const page = await newPage();
      const closePage = page.close.bind(page);
      page.close = async (...a) => {
        await unroute(page);
        return closePage(...a);
      };
      return page;
    };
    return ctx;
  };
}

export const test = base.extend<{ apiTrail: void }, { workerProxy: Proxy | undefined; proxyOfWorker: void; browser: Browser }>({
  // The browser of Playwright, with `quietRoutesOnClose` applied once per worker.
  browser: [
    async ({ browser }, provide) => {
      quietRoutesOnClose(browser);
      await provide(browser);
    },
    { scope: 'worker' },
  ],
  workerProxy: [
    // Playwright reads the fixtures a function needs from its first parameter: none here.
    // eslint-disable-next-line no-empty-pattern
    async ({}, provide, workerInfo) => {
      if (process.env.E2E_PROXY_PER_WORKER !== '1') {
        await provide(undefined);
        return;
      }
      const started = await startProxy(workerInfo.workerIndex);
      await provide(started.proxy);
      const { proc } = started;
      const exited = proc.exitCode === null && proc.signalCode === null ? once(proc, 'exit') : Promise.resolve();
      proc.kill('SIGTERM');
      await exited;
    },
    { scope: 'worker' },
  ],
  // Auto: runs before the first hook of the worker, so `proxy` is set when a spec reads it.
  proxyOfWorker: [
    async ({ workerProxy }, provide, workerInfo) => {
      current = workerProxy ?? {
        url: workerInfo.project.use.baseURL ?? '',
        dataDir: process.env.QA_DATA_DIR ?? '',
        targetDir: process.env.QA_TARGET_DIR ?? '',
      };
      await provide();
    },
    { scope: 'worker', auto: true },
  ],
  // Auto: a failed test carries what its pages saw of the proxy (every /_/ answer but the assets), their text and shot, and the proxy's jobs and backends.
  apiTrail: [
    async ({ context }, provide, testInfo) => {
      const trail: string[] = [];
      const t0 = Date.now();
      const stamp = () => `+${((Date.now() - t0) / 1000).toFixed(1)}s`;
      context.on('response', (r) => {
        if (new URL(r.url()).pathname.startsWith('/_/') && !new URL(r.url()).pathname.startsWith('/_/assets/')) trail.push(`${stamp()} ${r.request().method()} ${r.status()} ${new URL(r.url()).pathname}`);
      });
      context.on('requestfailed', (r) => trail.push(`${stamp()} ${r.method()} FAILED ${new URL(r.url()).pathname} ${r.failure()?.errorText ?? ''}`));
      // The UIs never send a body field or query parameter that the proxy does not know (it answers 400 "… is not known here.").
      const unknown: Promise<string | null>[] = [];
      context.on('response', (r) => {
        if (r.status() !== 400 || !new URL(r.url()).pathname.startsWith('/_/api/')) return;
        unknown.push(r.text().then((t) => (t.includes('is not known here') ? `${r.request().method()} ${new URL(r.url()).pathname}: ${t}` : null), () => null));
      });
      await provide();
      const refused = (await Promise.all(unknown)).filter((t) => t !== null);
      if (testInfo.status === testInfo.expectedStatus) {
        expect(refused, 'the page sent a field the proxy does not know').toEqual([]);
        return;
      }
      trail.push(...refused.map((t) => `refused: ${t}`));
      // A file in the test output dir stays on disk for every reporter.
      const attachText = async (name: string, body: string) => {
        const path = testInfo.outputPath(name);
        writeFileSync(path, body);
        await testInfo.attach(name, { path, contentType: 'text/plain' });
      };
      await attachText('api-trail.txt', trail.join('\n') || 'no /_/ answer');
      let n = 0;
      for (const page of context.pages()) {
        n += 1;
        const text = await page.locator('body').innerText({ timeout: 2_000 }).catch((e: Error) => `no text: ${e.message}`);
        await attachText(`page-${n}-text.txt`, `${page.url()}\n\n${text}`);
        const shot = await page.screenshot({ timeout: 5_000 }).catch(() => null);
        if (shot) await testInfo.attach(`page-${n}.png`, { body: shot, contentType: 'image/png' });
      }
      const state: string[] = [];
      for (const path of ['/_/api/admin/jobs', '/_/api/admin/backends', '/_/api/admin/buckets']) {
        const res = await context.request.get(path, { timeout: 5_000 }).catch((e: Error) => e);
        state.push(`GET ${path} -> ${res instanceof Error ? res.message : `${res.status()} ${(await res.text()).slice(0, 3000)}`}`);
      }
      await attachText('proxy-state.txt', state.join('\n\n'));
    },
    { auto: true },
  ],
  baseURL: async ({ baseURL, workerProxy }, provide) => {
    await provide(workerProxy?.url ?? baseURL);
  },
});
