import { expect, test } from 'vitest';
import { mergeEdit } from '../next/settingWrite';

// A rule merges as one unit: a change on each side of one rule waits for a tick (mergeUnits.ts).
type P = { id: number; effect: string; actions: string[]; resources: string[]; conditions?: Record<string, unknown> };
const rule = (actions: string[], resources: string[], extra: Partial<P> = {}): P => ({ id: 0, effect: 'Allow', actions, resources, ...extra });

test('permission rule: one admin widens the actions, the other the resources: the write holds both, named, and waits for a tick', () => {
  const m = mergeEdit(rule(['s3:GetObject'], ['logs/*']), rule(['s3:GetObject'], ['*']), rule(['*'], ['logs/*']));
  expect(m.merged).toEqual(rule(['*'], ['*']));
  expect(m.conflicts).toEqual([{ path: 'resources', label: 'Resources', mix: true }]);
});

test('permission rule: one admin changes the effect, the other the resources: two edits of one rule need a tick', () => {
  const m = mergeEdit(rule(['s3:DeleteObject'], ['prod/*'], { effect: 'Deny' }), rule(['s3:DeleteObject'], ['*'], { effect: 'Deny' }), rule(['s3:DeleteObject'], ['prod/*']));
  expect(m.conflicts.length).toBeGreaterThan(0);
});

test('permission rule: one admin removes a condition, the other changes the actions: two edits of one rule need a tick', () => {
  const ip = { IpAddress: { 'aws:SourceIp': ['10.0.0.0/8'] } };
  const m = mergeEdit(rule(['s3:GetObject'], ['*'], { conditions: ip }), rule(['s3:GetObject'], ['*']), rule(['*'], ['*'], { conditions: ip }));
  expect(m.conflicts.length).toBeGreaterThan(0);
});

test('mapping rule: one admin changes the match, the other the group: two edits of one rule need a tick', () => {
  const r = (match_value: string, group_id: number) => ({ id: 1, provider_id: null, priority: 0, match_type: 'email_exact', match_field: 'email', match_value, group_id, created_at: '' });
  const m = mergeEdit(r('alice@corp.com', 2), r('alice@corp.com', 9), { ...r('*@corp.com', 2), match_type: 'email_glob' });
  expect(m.conflicts.length).toBeGreaterThan(0);
});

test('permission rule: a rule only the other admin changed keeps theirs whole', () => {
  const m = mergeEdit(rule(['s3:GetObject'], ['logs/*']), rule(['s3:PutObject'], ['*'], { effect: 'Deny' }), rule(['s3:GetObject'], ['logs/*']));
  expect(m.merged).toEqual(rule(['s3:PutObject'], ['*'], { effect: 'Deny' }));
  expect(m.conflicts).toEqual([]);
});

test('destination: one admin widens the objects, the other changes the receiver: a tick', () => {
  const d = (select: object, channel: string) => ({ name: 'd', type: 'slack', channel, events: ['object_created'], select });
  const m = mergeEdit(d({ bucket: 'logs' }, '#ops'), d({ bucket: 'logs' }, '#public'), d({ bucket: '*' }, '#ops'));
  expect(m.conflicts).toEqual([{ path: 'channel', label: 'Channel', mix: true }]);
  expect(m.merged).toMatchObject({ channel: '#public', select: { bucket: '*' } });
});

test('backend: one admin moves the endpoint, the other changes the key id: a tick', () => {
  const b = (endpoint: string, access_key_id: string) => ({ name: 'b', endpoint, region: 'eu', access_key_id, secret_access_key: null });
  const m = mergeEdit(b('https://a', 'K1'), b('https://a', 'K2'), b('https://b', 'K1'));
  expect(m.conflicts).toEqual([{ path: 'access_key_id', label: 'Access key id', mix: true }]);
  expect(m.merged).toMatchObject({ endpoint: 'https://b', access_key_id: 'K2' });
});

test('provider: one admin turns it on, the other changes the issuer: a tick', () => {
  const p = (enabled: boolean, issuer_url: string) => ({ id: 1, enabled, issuer_url, client_id: 'c', scopes: 'openid' });
  const m = mergeEdit(p(false, 'https://idp-a'), p(false, 'https://idp-b'), p(true, 'https://idp-a'));
  expect(m.conflicts).toEqual([{ path: 'issuer_url', label: 'Issuer url', mix: true }]);
  expect(m.merged).toMatchObject({ enabled: true, issuer_url: 'https://idp-b' });
});

test('replication: one admin sets the conflict policy, the other moves the destination: a tick', () => {
  const r = (conflict: string, bucket: string) => ({ name: 'r', conflict, source: { bucket: 's', prefix: '' }, destination: { bucket, prefix: '' } });
  const m = mergeEdit(r('skip-if-dest-exists', 'mirror'), r('skip-if-dest-exists', 'prod'), r('source-wins', 'mirror'));
  expect(m.conflicts).toEqual([{ path: 'destination\u0000bucket', label: 'Destination bucket', mix: true }]);
  expect(m.merged).toMatchObject({ conflict: 'source-wins', destination: { bucket: 'prod' } });
});
