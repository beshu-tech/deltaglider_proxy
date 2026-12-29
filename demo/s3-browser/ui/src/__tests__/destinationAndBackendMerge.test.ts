import { expect, test } from 'vitest';
import { byName, judgeEdit, mergeEdit, openEdit, rebaseOnto, RowBase } from '../next/settingWrite';
import { DESTINATION_MERGE } from '../next/secretPrints';
import { CONNECTION_MERGE } from '../next/backendsView';

const MASK = '••••';
const hook = (headers: Record<string, string>) => ({ name: 'ci-hook', type: 'webhook', url: MASK, headers, events: ['ObjectCreated'] });

test('webhook: one admin moves the URL, the other rotates the auth header: their URL stays, named, and waits for a tick', () => {
  // The other admin changed the URL (a secret: the prints show it); you typed a new Authorization value.
  const origin = hook({ Authorization: MASK });
  const draft = hook({ Authorization: 'Bearer NEW' });
  const m = mergeEdit(origin, hook({ Authorization: MASK }), draft, { ...DESTINATION_MERGE, secretsChanged: new Set(['url']) });
  expect(m.conflicts).toEqual([{ path: 'url', label: 'URL (a secret)', mix: true }]);
  expect(m.merged).toMatchObject({ url: MASK, headers: { Authorization: 'Bearer NEW' } });
});

test('slack: one admin changes the bot token, the other the channel: a tick', () => {
  const s = (channel: string, bot_token: string) => ({ name: 's', type: 'slack', channel, bot_token, events: ['ObjectCreated'] });
  const m = mergeEdit(s('#ops', MASK), s('#ops', MASK), s('#general', MASK), { ...DESTINATION_MERGE, secretsChanged: new Set(['bot_token']) });
  expect(m.conflicts).toEqual([{ path: 'bot_token', label: 'Bot token (a secret)', mix: true }]);
  expect(m.merged).toMatchObject({ channel: '#general', bot_token: MASK });
});

test('permission rule, real dialog draft (id 0, stored id 7): only the other admin changed it: theirs whole, no tick', () => {
  const r = (id: number, effect: string, actions: string[], resources: string[]) => ({ id, effect, actions, resources });
  const m = mergeEdit(r(7, 'Allow', ['read'], ['logs/*']), r(7, 'Deny', ['write'], ['*']), r(0, 'Allow', ['read'], ['logs/*']));
  expect(m.conflicts).toEqual([]);
  expect(m).toMatchObject({ merged: { effect: 'Deny', actions: ['write'], resources: ['*'] } });
});

type B = { name: string; type: string; endpoint: string; region: string; access_key_id: string; secret_access_key: null };
const backend = (endpoint: string): B => ({ name: 'b', type: 's3', endpoint, region: 'eu', access_key_id: 'K1', secret_access_key: null });

test('backend after a refusal that another backend caused: an endpoint edit keeps the secret tick, marked as a change no one can see', () => {
  const m = mergeEdit(backend('https://a'), backend('https://a'), backend('https://b'), { ...CONNECTION_MERGE, secretsChanged: null });
  expect(m.conflicts).toEqual([
    { path: 'endpoint', label: 'Endpoint', maybe: true },
    { path: 'secret_access_key', label: 'Secret Access Key (a secret)', maybe: true, unseen: true },
  ]);
});

test('backend: the line names a secret with no fingerprint as one it cannot show, never as one you both changed', async () => {
  const other = { name: 'other', type: 's3', endpoint: 'https://o', region: 'us', access_key_id: 'K9', secret_access_key: null };
  const edit = openEdit(RowBase.of<B, string>({ value: [backend('https://a')], version: 'v1' }, byName('b'))!);
  const r = await rebaseOnto(edit, { value: [backend('https://a'), { ...other, region: 'ap' }], version: 'v2' }, backend('https://b'), 'backend', 'The list changed', CONNECTION_MERGE);
  expect(r?.text).toContain('The proxy cannot show if another admin changed: Secret Access Key (a secret). It goes with your change: Endpoint. Tick each one');
  expect(r?.text).not.toContain('You both changed');
});

test('a destination that one admin turns on while the other moves its URL: their URL is named and Save waits for a tick', async () => {
  const off = { name: 'ci-hook', type: 'webhook', url: MASK, enabled: false, events: ['ObjectCreated'] };
  // A destination that is on has no `enabled` (destinationOf).
  const on: typeof off = { name: 'ci-hook', type: 'webhook', url: MASK, events: ['ObjectCreated'] } as unknown as typeof off;
  const printsOf = async (version: string) => new Map([['url', version === 'v1' ? 'fp1' : 'fp2']]);
  const opened = openEdit(RowBase.of<typeof off, string>({ value: [off], version: 'v1' }, byName('ci-hook'), printsOf)!);
  const r = await rebaseOnto(opened, { value: [off], version: 'v2' }, on, 'destination', 'The list changed', { ...DESTINATION_MERGE, printsOf });
  expect(r?.text).toContain('Their change and yours are parts of one setting, so the save writes them together: URL (a secret)');
  const j = judgeEdit(r!.edit, on, [], DESTINATION_MERGE);
  expect(j.pending).toEqual([{ path: 'url', label: 'URL (a secret)', mix: true }]);
  expect(j.waits).toBe(true);
});
