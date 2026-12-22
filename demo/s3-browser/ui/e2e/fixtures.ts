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
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { test as base, type Browser, type BrowserContext, type Page } from '@playwright/test';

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

export const test = base.extend<object, { workerProxy: Proxy | undefined; proxyOfWorker: void; browser: Browser }>({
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
  baseURL: async ({ baseURL, workerProxy }, provide) => {
    await provide(workerProxy?.url ?? baseURL);
  },
});
