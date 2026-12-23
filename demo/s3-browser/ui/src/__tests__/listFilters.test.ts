import assert from 'node:assert/strict';
import { test } from 'vitest';
import type { AdmissionBlock } from '../adminApi';
import { filterDestinations, filterRequestRules } from '../listFilters';

// R18-2: the filter of the two lists that had none.
const rules: AdmissionBlock[] = [
  { name: 'block-scanners', match: { source_ip_list: ['10.0.0.0/8'], method: ['GET'] }, action: 'deny' },
  { name: 'public-docs', match: { bucket: 'downloads', path_glob: 'docs/*' }, action: 'allow-anonymous' },
  { name: 'slow-down', match: {}, action: { type: 'reject', status: 429 } },
];

test('a rule is found by name, action, bucket, pattern, method, address or status', () => {
  const names = (q: string) => filterRequestRules(rules, q).map((r) => r.name);
  assert.deepEqual(names(''), ['block-scanners', 'public-docs', 'slow-down']);
  assert.deepEqual(names(' SCAN '), ['block-scanners']);
  assert.deepEqual(names('deny'), ['block-scanners']);
  assert.deepEqual(names('downloads'), ['public-docs']);
  assert.deepEqual(names('docs/'), ['public-docs']);
  assert.deepEqual(names('10.0.'), ['block-scanners']);
  assert.deepEqual(names('429'), ['slow-down']);
  assert.deepEqual(names('nothing'), []);
});

test('a destination is found by name, kind, channel, bucket, prefix or event kind, never by its URL', () => {
  const ds = [
    { name: 'audit-hook', type: 'webhook', url: 'https://example.test/secret-token', select: { bucket: 'releases', prefix: 'v1/' }, events: ['ObjectCreated'] },
    { name: 'ops-chat', type: 'slack', channel: '#ops' },
  ] as const;
  const names = (q: string) => filterDestinations([...ds], q).map((d) => d.name);
  assert.deepEqual(names('AUDIT'), ['audit-hook']);
  assert.deepEqual(names('slack'), ['ops-chat']);
  assert.deepEqual(names('#ops'), ['ops-chat']);
  assert.deepEqual(names('releases'), ['audit-hook']);
  assert.deepEqual(names('ObjectCreated'), ['audit-hook']);
  assert.deepEqual(names('secret-token'), []);
});
