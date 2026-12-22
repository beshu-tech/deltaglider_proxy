import { describe, expect, test } from 'vitest';
import type { BackendInfo } from '../adminApi';
import { downBackends, downBackendsSentences, downBackendVerb } from '../backendHealth';
import type { BucketInfo } from '../types';

const backend = (name: string, status?: 'healthy' | 'unreachable' | 'auth-rejected' | 'erroring') =>
  ({ name, health: status && { status, detail: 'x', probed_at: 1 } }) as unknown as BackendInfo;
const flagged = (name: string, backendName: string, cause: string): BucketInfo => ({ name, creationDate: '', backend: { backendName }, unavailable: cause });

describe('downBackends: the one answer of every page', () => {
  test('the health of the backend list closes only unreachable and rejected credentials', () => {
    const list = [backend('a', 'healthy'), backend('b', 'unreachable'), backend('c', 'auth-rejected'), backend('d', 'erroring'), backend('e')];
    expect(downBackends(list, [])).toEqual([
      { name: 'b', status: 'unreachable' },
      { name: 'c', status: 'auth-rejected' },
    ]);
  });

  test('a flagged bucket names its backend before the health check has settled', () => {
    const list = [backend('a', 'healthy'), backend('b', 'healthy')];
    const rows = [flagged('x', 'b', 'endpoint unreachable (no connection) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.')];
    expect(downBackends(list, rows)).toEqual([{ name: 'b', status: 'unreachable' }]);
  });

  test('a rejected credential in the flag is told apart; a backend is named once, in the order of the list', () => {
    const list = [backend('a', 'unreachable'), backend('b', 'healthy'), backend('c', 'healthy')];
    const rows = [
      flagged('x', 'c', 'credentials rejected (InvalidAccessKeyId) — The backend refuses the access key or the secret key. Check access_key_id and secret_access_key.'),
      flagged('y', 'a', 'endpoint unreachable (x) — y'),
      flagged('z', 'a', 'endpoint unreachable (x) — y'),
    ];
    expect(downBackends(list, rows)).toEqual([
      { name: 'a', status: 'unreachable' },
      { name: 'c', status: 'auth-rejected' },
    ]);
  });

  test('a flagged bucket with no backend name adds nothing', () => {
    expect(downBackends([], [{ name: 'x', creationDate: '', unavailable: 'endpoint unreachable (x) — y' }])).toEqual([]);
  });

  test('one wording for every page', () => {
    expect(downBackendVerb('unreachable')).toBe('does not answer');
    expect(downBackendVerb('auth-rejected')).toBe('refuses the proxy’s credentials');
    expect(downBackendsSentences([{ name: 'a', status: 'unreachable' }, { name: 'b', status: 'auth-rejected' }])).toBe(
      'The backend “a” does not answer. The backend “b” refuses the proxy’s credentials.',
    );
  });
});
