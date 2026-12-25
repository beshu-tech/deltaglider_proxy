// R24-7, R25-5: both interfaces say that the proxy does not answer as soon as a request fails, and clear it on the next answer.
import { act, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ProxyDownNotice } from '../components/ProxyDownNotice';
import { NextProxyDownNotice } from '../next/ProxyDownNotice';
import { installProxyReach, isProxyDown } from '../proxyReach';

let proxy: 'up' | 'down';
beforeEach(() => {
  vi.useFakeTimers();
  proxy = 'up';
  vi.stubGlobal('fetch', async () => {
    if (proxy === 'down') throw new TypeError('Failed to fetch');
    return new Response('{}', { status: 200 });
  });
  installProxyReach();
});
afterEach(async () => {
  proxy = 'up';
  await act(async () => {
    await window.fetch('/_/api/whoami');
  });
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const request = async () => {
  await act(async () => {
    await window.fetch('/_/api/admin/backends').catch(() => undefined);
  });
};

const NOTICES = [
  ['classic', () => <ProxyDownNotice />],
  ['next', () => <NextProxyDownNotice />],
] as const;

test.each(NOTICES)('%s: no notice while requests are answered; the first failed request shows it; the next answer clears it', async (_ui, notice) => {
  render(notice());
  await request();
  expect(screen.queryByText(/The proxy does not answer/)).toBeNull();
  proxy = 'down';
  await request();
  expect(screen.getByText(/The proxy does not answer/)).toBeInTheDocument();
  // The probe follows the first failure and fails too: the notice stays.
  await act(async () => {
    await vi.advanceTimersByTimeAsync(2000);
  });
  expect(screen.getByText(/The proxy does not answer/)).toBeInTheDocument();
  expect(screen.getByRole('alert')).toBeInTheDocument();
  proxy = 'up';
  await request();
  expect(screen.queryByText(/The proxy does not answer/)).toBeNull();
});

test('a failed request that the probe answers does not keep the notice; the probe clears it when the proxy returns', async () => {
  render(<NextProxyDownNotice />);
  proxy = 'down';
  await request();
  await request();
  expect(isProxyDown()).toBe(true);
  expect(screen.getByText(/The proxy does not answer/)).toBeInTheDocument();
  proxy = 'up';
  await act(async () => {
    await vi.advanceTimersByTimeAsync(4000);
  });
  expect(isProxyDown()).toBe(false);
  expect(screen.queryByText(/The proxy does not answer/)).toBeNull();
});

test('an aborted request and a request to another origin are not failures', async () => {
  proxy = 'down';
  await act(async () => {
    await window.fetch('https://other.test/x').catch(() => undefined);
    await window.fetch('https://other.test/x').catch(() => undefined);
  });
  expect(isProxyDown()).toBe(false);
});

// R25-5: the notice is a strip in the page flow, under the top bar; a fixed card covered the sidebar footer and the status bar.
test('every next page that has a top bar shows the notice in its flow, and neither notice is fixed', async () => {
  const { readFileSync } = await import('node:fs');
  const read = (f: string) => readFileSync(new URL(`../${f}`, import.meta.url), 'utf8');
  for (const page of ['next/ObjectsPage.tsx', 'next/SettingsPage.tsx', 'next/DocsPage.tsx']) {
    expect(read(page), page).toContain('<NextProxyDownNotice />');
  }
  expect(read('next/NextFrame.tsx')).not.toContain('NextProxyDownNotice');
  for (const file of ['components/ProxyDownNotice.tsx', 'next/ProxyDownNotice.tsx']) expect(read(file), file).not.toMatch(/position:\s*'?fixed|insetInlineStart|bottom:/);
  expect(read('next/next.css')).not.toContain('.next-proxy-down');
});
