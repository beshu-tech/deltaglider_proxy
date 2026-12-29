import { expect, test } from 'vitest';
import { mergeEdit } from '../next/settingWrite';
import { CONNECTION_MERGE } from '../next/backendsView';
import { PROVIDER_MERGE } from '../next/externalAuthView';

test('backend: B changes the access key id, A changes the endpoint: the secret nobody showed is not "You both changed"', () => {
  const b = (endpoint: string, ak: string) => ({ name: 'b', type: 's3', endpoint, region: 'eu', access_key_id: ak, secret_access_key: null });
  const m = mergeEdit(b('https://a', 'K1'), b('https://a', 'K2'), b('https://b', 'K1'), { ...CONNECTION_MERGE, secretsChanged: null });
  expect(m.conflicts.find((c) => c.path === 'secret_access_key')).toMatchObject({ unseen: true });
});

test('provider: B changes the issuer, A turns it on (linked): Client secret that A never typed is not "You both changed"', () => {
  const p = (issuer: string, enabled: boolean) => ({ id: 1, name: 'g', issuer_url: issuer, client_id: 'c', client_secret: null, enabled, version: 'v' });
  const m = mergeEdit(p('https://a', false), p('https://b', false), p('https://a', true), { ...PROVIDER_MERGE, secretsChanged: null });
  expect(m.conflicts.find((c) => c.path === 'client_secret')).toMatchObject({ unseen: true });
});
