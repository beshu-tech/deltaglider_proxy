/**
 * `test` for every e2e spec. With E2E_PROXY_PER_WORKER=1 (scripts/e2e-smoke.sh
 * with more than one worker) each Playwright worker starts its own proxy
 * (scripts/e2e-worker-proxy.sh: a fresh data dir and port) and `baseURL` names
 * it: tests change global proxy state (IAM users, config sections, backends),
 * so two workers must never share one. Otherwise `baseURL` is the one proxy
 * of PLAYWRIGHT_BASE_URL.
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { test as base } from '@playwright/test';

export { expect, request } from '@playwright/test';
export type { Locator, Page, Response, Route, TestInfo } from '@playwright/test';

const LAUNCHER = fileURLToPath(new URL('../../../../scripts/e2e-worker-proxy.sh', import.meta.url));

async function startProxy(workerIndex: number): Promise<{ url: string; proc: ChildProcess }> {
  const logOut = process.env.E2E_LOG_OUT ? `${process.env.E2E_LOG_OUT}.w${workerIndex}` : '';
  const proc = spawn('bash', [LAUNCHER, process.env.E2E_AUTH ?? 'open'], {
    env: { ...process.env, E2E_PORT: '', E2E_LOG_OUT: logOut },
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  for await (const line of createInterface({ input: proc.stdout! })) {
    const m = /^E2E_BASE_URL=(.+)$/.exec(line);
    if (m) return { url: m[1], proc };
  }
  throw new Error(`worker ${workerIndex}: the proxy did not start (exit ${proc.exitCode})`);
}

export const test = base.extend<object, { workerBaseURL: string | undefined }>({
  workerBaseURL: [
    // Playwright reads the fixtures a function needs from its first parameter: none here.
    // eslint-disable-next-line no-empty-pattern
    async ({}, provide, workerInfo) => {
      if (process.env.E2E_PROXY_PER_WORKER !== '1') {
        await provide(undefined);
        return;
      }
      const { url, proc } = await startProxy(workerInfo.workerIndex);
      await provide(url);
      const exited = proc.exitCode === null && proc.signalCode === null ? once(proc, 'exit') : Promise.resolve();
      proc.kill('SIGTERM');
      await exited;
    },
    { scope: 'worker' },
  ],
  baseURL: async ({ baseURL, workerBaseURL }, provide) => {
    await provide(workerBaseURL ?? baseURL);
  },
});
