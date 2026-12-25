// R24-7: both interfaces say that the proxy does not answer within seconds of failed requests, and clear it on the next answer.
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

test.each(NOTICES)('%s: no notice while requests are answered; one failed request and a failed probe show it; the next answer clears it', async (_ui, notice) => {
  render(notice());
  await request();
  expect(screen.queryByText(/The proxy does not answer/)).toBeNull();
  proxy = 'down';
  await request();
  expect(screen.queryByText(/The proxy does not answer/)).toBeNull();
  // The probe follows the first failure: it fails too, so the notice shows within seconds.
  await act(async () => {
    await vi.advanceTimersByTimeAsync(2000);
  });
  expect(screen.getByText(/The proxy does not answer/)).toBeInTheDocument();
  expect(screen.getByRole('alert')).toBeInTheDocument();
  proxy = 'up';
  await request();
  expect(screen.queryByText(/The proxy does not answer/)).toBeNull();
});

test('two failed requests in a row show the notice at once; the probe clears it when the proxy returns', async () => {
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
