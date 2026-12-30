import { describe, expect, test } from 'vitest';
import type { AdmissionBlock, AuthProvider, IamGroup, IamPermission, LifecycleRuleConfig, MappingRule, ReplicationRuleConfig } from '../adminApi';
import { ADMISSION_FORM } from '../next/admissionView';
import { CONNECTION_FORM, type BackendEntry } from '../next/backendsView';
import { SECRET_MASK, type Destination } from '../next/deliveryView';
import { PROVIDER_FORM, ruleForm } from '../next/externalAuthView';
import { RENAME_FORM } from '../next/groupsView';
import { LIFECYCLE_FORM, REPLICATION_FORM } from '../next/rulesView';
import { destinationForm } from '../next/secretPrints';
import { editWrite, judgeEdit, openEdit, rebaseOnto, RowBase, tickBase, type EditBase, type RowForm } from '../next/settingWrite';
import { PERMISSION_FORM } from '../next/usersView';

// Two admins edit one row; after the refused save the form shows what the next save writes (S50).
const at0 = () => 0;

async function refused<R extends object, F>(binding: RowForm<R, F>, seed: R, theirs: (r: R) => R, mine: (f: F) => F) {
  // The stored row as the form saves it: no field the form drops.
  const origin = binding.rowOf(binding.formOf(seed), seed);
  const opened = openEdit(RowBase.of<R, string>({ value: [origin], version: 'v1' }, at0)!);
  const typed = mine(binding.formOf(opened.from));
  const sent = binding.rowOf(typed, opened.from);
  const r = await rebaseOnto(opened, { value: [theirs(origin)], version: 'v2' }, sent, 'row', 'The list changed', binding.merge);
  const edit = r!.edit as EditBase<R, string>;
  const form = binding.formOf(edit.shown, typed);
  const draft = binding.rowOf(form, edit.from);
  const judged = judgeEdit(edit, draft, [], binding.merge);
  const ticks = judged.pending.map((c) => ({ path: c.path, base: tickBase(edit.base!, c.path, binding.merge) }));
  return { text: r!.text, edit, form, draft, judged, written: editWrite(edit, draft, ticks, binding.merge).merged, ticks };
}

/** The invariant of every family: their field shows and is written with their value, asks a `mix` tick, and is never "You both changed". */
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- one check for rows of every family
function expectTheirsKept(out: Awaited<ReturnType<typeof refused<any, unknown>>>, path: string) {
  expect(out.text).not.toMatch(/You both changed/);
  expect(out.text).toMatch(/Their change stays: /);
  expect(out.judged.waits).toBe(true);
  expect(out.judged.pending.find((c) => c.path === path)).toMatchObject({ mix: true });
  // A field of yours in a unit where a secret may have changed unseen asks its tick as before (`maybe`).
  expect(out.judged.pending.filter((c) => !c.mix && !c.unseen && !c.maybe)).toEqual([]);
  // The form shows the row that the save writes.
  expect(out.written).toEqual(out.judged.merge!.merged);
  expect(out.draft).toEqual(out.judged.merge!.merged);
}

describe('each row dialog family: after a refusal their change stays in the form and in the write', () => {
  test('mapping rule: their group with my value', async () => {
    const groups = [{ id: 3, name: 'g1' }, { id: 4, name: 'g2' }] as IamGroup[];
    const seed = { id: 7, provider_id: 1, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@co.com', group_id: 3, created_at: '', version: 'r1' } as MappingRule;
    const out = await refused(ruleForm(groups), seed, (r) => ({ ...r, group_id: 4 }), (f) => ({ ...f, matchValue: 'mine.org' }));
    expectTheirsKept(out, 'group_id');
    expect(out.form).toMatchObject({ groupId: '4', matchValue: 'mine.org', providerId: '1' });
    expect(out.written).toMatchObject({ group_id: 4, match_value: 'mine.org' });
  });

  test('backend connection: their access key id with my endpoint', async () => {
    const seed: BackendEntry = { name: 'b', type: 's3', endpoint: 'https://a.example', region: 'eu', force_path_style: false, access_key_id: 'K1', secret_access_key: null };
    const out = await refused(CONNECTION_FORM, seed, (r) => ({ ...r, access_key_id: 'K2' }), (f) => ({ ...f, endpoint: 'https://b.example' }));
    expectTheirsKept(out, 'access_key_id');
    expect(out.form).toMatchObject({ accessKeyId: 'K2', endpoint: 'https://b.example' });
    expect(out.written).toMatchObject({ access_key_id: 'K2', endpoint: 'https://b.example' });
  });

  test('provider: their issuer with my client id; a typed secret stays typed', async () => {
    const seed = { id: 1, name: 'g', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'G', client_id: 'c1', client_secret: '****', issuer_url: 'https://a.example', scopes: 'openid', extra_config: {}, created_at: '', updated_at: '', version: 'p1' } as AuthProvider;
    const out = await refused(PROVIDER_FORM, seed, (r) => ({ ...r, issuer_url: 'https://b.example' }), (f) => ({ ...f, clientId: 'c2', clientSecret: 'typed' }));
    expect(out.text).not.toMatch(/You both changed: (Issuer|Client ID)/);
    expect(out.judged.pending.find((c) => c.path === 'issuer_url')).toMatchObject({ mix: true });
    expect(out.form).toMatchObject({ issuerUrl: 'https://b.example', clientId: 'c2', clientSecret: 'typed' });
    expect(out.written).toMatchObject({ issuer_url: 'https://b.example', client_id: 'c2' });
  });

  test('event destination: their channel with my event kinds (linked)', async () => {
    const seed: Destination = { name: 's', type: 'slack', channel: '#ops', bot_token: SECRET_MASK, events: ['ObjectCreated'] };
    const out = await refused(destinationForm([]), seed, (r) => ({ ...r, channel: '#public' }), (f) => ({ ...f, events: ['ObjectCreated', 'ObjectDeleted'] as typeof f.events }));
    expect(out.text).not.toMatch(/You both changed/);
    expect(out.judged.pending.find((c) => c.path === 'channel')).toMatchObject({ mix: true });
    expect(out.form).toMatchObject({ channel: '#public', events: ['ObjectCreated', 'ObjectDeleted'] });
    expect(out.written).toMatchObject({ channel: '#public', events: ['ObjectCreated', 'ObjectDeleted'], bot_token: SECRET_MASK });
  });

  test('replication: their destination with my mirror deletes (linked)', async () => {
    const seed: ReplicationRuleConfig = { name: 'r1', enabled: true, source: { bucket: 'src', prefix: '' }, destination: { bucket: 'dst', prefix: '' }, interval: '24h', batch_size: 100, replicate_deletes: false, conflict: 'newer-wins', include_globs: [], exclude_globs: [] };
    const out = await refused(REPLICATION_FORM, seed, (r) => ({ ...r, destination: { bucket: 'dst2', prefix: '' } }), (f) => ({ ...f, deletes: true }));
    expectTheirsKept(out, 'destination\u0000bucket');
    expect(out.form).toMatchObject({ dstBucket: 'dst2', deletes: true });
    expect(out.written).toMatchObject({ destination: { bucket: 'dst2' }, replicate_deletes: true });
  });

  test('lifecycle: their bucket with my prefix (one scope)', async () => {
    const seed: LifecycleRuleConfig = { name: 'l1', enabled: true, bucket: 'logs', prefix: '', action: 'delete', expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100 };
    const out = await refused(LIFECYCLE_FORM, seed, (r) => ({ ...r, bucket: 'prod' }), (f) => ({ ...f, prefix: 'tmp/' }));
    expectTheirsKept(out, 'bucket');
    expect(out.form).toMatchObject({ bucket: 'prod', prefix: 'tmp/' });
    expect(out.written).toMatchObject({ bucket: 'prod', prefix: 'tmp/' });
  });

  test('permission rule: their resources with my actions', async () => {
    const seed: IamPermission = { id: 0, effect: 'Allow', actions: ['read'], resources: ['logs/*'] };
    const out = await refused(PERMISSION_FORM, seed, (r) => ({ ...r, resources: ['*'] }), (f) => ({ ...f, actions: ['read', 'write'] }));
    expectTheirsKept(out, 'resources');
    expect(out.form).toMatchObject({ resources: ['*'], actions: ['read', 'write'] });
    expect(out.written).toMatchObject({ resources: ['*'], actions: ['read', 'write'] });
  });

  test('request rule: their answer with my match (linked)', async () => {
    const seed = { name: 'r1', match: { bucket: 'b1' }, action: 'deny' } as AdmissionBlock;
    const out = await refused(ADMISSION_FORM, seed, (r) => ({ ...r, action: 'allow-anonymous' as AdmissionBlock['action'] }), (f) => ({ ...f, bucket: 'b2' }));
    expectTheirsKept(out, 'action');
    expect(out.form).toMatchObject({ action: 'allow-anonymous', bucket: 'b2' });
    expect(out.written).toMatchObject({ action: 'allow-anonymous', match: { bucket: 'b2' } });
  });

  test('group rename: their description stays, my name is mine, no tick', async () => {
    const seed = { id: 3, name: 'eng', description: 'Build', permissions: [], member_ids: [], created_at: '', version: 'g1' } as unknown as IamGroup;
    const out = await refused(RENAME_FORM, seed, (r) => ({ ...r, description: 'Theirs' }), () => 'platform');
    expect(out.text).toMatch(/Their change stays: description/);
    expect(out.judged.waits).toBe(false);
    expect(out.form).toBe('platform');
    expect(out.written).toMatchObject({ name: 'platform', description: 'Theirs' });
  });
});

describe('the tick of their value', () => {
  const groups = [{ id: 3, name: 'g1' }, { id: 4, name: 'g2' }, { id: 5, name: 'g3' }] as IamGroup[];
  const seed = { id: 7, provider_id: 1, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@co.com', group_id: 3, created_at: '', version: 'r1' } as MappingRule;
  const binding = ruleForm(groups);

  test('a third admin who moves the group again makes the tick pending, and the next form shows their new group', async () => {
    const out = await refused(binding, seed, (r) => ({ ...r, group_id: 4 }), (f) => ({ ...f, matchValue: 'mine.org' }));
    const again = await rebaseOnto(out.edit, { value: [{ ...out.edit.base!.row, group_id: 5 }], version: 'v3' }, out.draft, 'row', 'The list changed');
    const edit = again!.edit as EditBase<MappingRule, string>;
    const form = binding.formOf(edit.shown, out.form);
    expect(form.groupId).toBe('5');
    const j = judgeEdit(edit, binding.rowOf(form, edit.from), out.ticks);
    expect(j.pending).toEqual([{ path: 'group_id', label: 'group id', mix: true }]);
    expect(j.merge!.merged).toMatchObject({ group_id: 5, match_value: 'mine.org' });
  });

  test('my own choice of the old group after I saw theirs is mine: the form and the write hold it', async () => {
    const out = await refused(binding, seed, (r) => ({ ...r, group_id: 4 }), (f) => ({ ...f, matchValue: 'mine.org' }));
    const draft = binding.rowOf({ ...out.form, groupId: '3' }, out.edit.from);
    const j = judgeEdit(out.edit, draft, []);
    expect(j.waits).toBe(false);
    expect(j.merge!.merged).toMatchObject({ group_id: 3, match_value: 'mine.org' });
  });

  test('with my change undone, their value needs no tick', async () => {
    const out = await refused(binding, seed, (r) => ({ ...r, group_id: 4 }), (f) => ({ ...f, matchValue: 'mine.org' }));
    const draft = binding.rowOf({ ...out.form, matchValue: '*@co.com' }, out.edit.from);
    expect(judgeEdit(out.edit, draft, []).waits).toBe(false);
  });
});
