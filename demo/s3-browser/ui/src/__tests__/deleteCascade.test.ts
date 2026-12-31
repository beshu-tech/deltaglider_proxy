// The words a confirm uses for the rows that go with a delete, and the body that names them.
import { expect, test } from 'vitest';
import type { AuthProvider, ExternalIdentity, IamGroup, MappingRule } from '../adminApi';
import { cascadeBody, cascadeOf, cascadeSentences, cascadeToast } from '../next/deleteCascade';
import { deleteGroupText } from '../next/groupsView';

const GOOGLE = { id: 2, name: 'google', display_name: 'Google' } as AuthProvider;
const rule = (id: number, over: Partial<MappingRule> = {}): MappingRule => ({ id, provider_id: 2, priority: 0, match_type: 'email_domain', match_field: 'email', match_value: `d${id}.io`, group_id: 1, created_at: '', version: `v${id}`, ...over });
const link = (id: number, over: Partial<ExternalIdentity> = {}): ExternalIdentity => ({ id, user_id: 4, provider_id: 2, issuer: '', external_sub: `s${id}`, email: `p${id}@x.io`, created_at: '', ...over });
const group = (id: number, name: string, member_ids: number[]) => ({ id, name, member_ids }) as IamGroup;

test('a group names the rules that give it, three then "and N more"; the body sends each with its version', () => {
  const c = cascadeOf('group', 1, { rules: [rule(5), rule(3), rule(4), rule(6), rule(9, { group_id: 2 })] })!;
  expect(cascadeBody('group', c)).toEqual({ mapping_rules: [3, 4, 5, 6].map((id) => ({ id, version: `v${id}` })) });
  expect(deleteGroupText(group(1, 'eng', []), cascadeSentences('group', c, [GOOGLE]))).toBe(
    'The group has no members. 4 sign-in mapping rules that give this group are deleted with it: email domain is d3.io (Google), email domain is d4.io (Google), email domain is d5.io (Google) and 1 more. This cannot be undone',
  );
  expect(cascadeToast('group', c)).toBe(' with 4 mapping rules');
});

test('a group with no rules keeps its words; a rule of all providers says so', () => {
  expect(deleteGroupText(group(1, 'eng', [4]), cascadeSentences('group', cascadeOf('group', 1, { rules: [] })!, []))).toBe('Its 1 member loses the rules of this group. This cannot be undone');
  expect(cascadeSentences('group', cascadeOf('group', 1, { rules: [rule(1, { provider_id: null })] })!, [])).toEqual(['1 sign-in mapping rule that gives this group is deleted with it: email domain is d1.io (all providers)']);
  expect(cascadeToast('group', cascadeOf('group', 1, { rules: [] })!)).toBe('');
});

test('a user names its groups and its sign-in links; the body sends their ids', () => {
  const c = cascadeOf('user', 4, { groups: [group(1, 'eng', [4]), group(2, 'ops', [5])], identities: [link(7), link(8, { user_id: 5 })] })!;
  expect(cascadeBody('user', c)).toEqual({ groups: [1], identities: [7] });
  expect(cascadeSentences('user', c, [GOOGLE])).toEqual(['It leaves 1 group: eng', 'Its 1 sign-in link is deleted: p7@x.io (Google)']);
  expect(cascadeToast('user', c)).toBe(' with 1 sign-in link');
});

test('a provider names its rules and its sign-in links', () => {
  const c = cascadeOf('provider', 2, { rules: [rule(1), rule(2, { provider_id: null })], identities: [link(7), link(8, { provider_id: 3 })] })!;
  expect(cascadeBody('provider', c)).toEqual({ mapping_rules: [{ id: 1, version: 'v1' }], identities: [7] });
  expect(cascadeToast('provider', c)).toBe(' with 1 mapping rule and 1 sign-in link');
});

test('a list the page did not read: no cascade', () => {
  expect(cascadeOf('group', 1, {})).toBeNull();
  expect(cascadeOf('provider', 2, { rules: [] })).toBeNull();
  expect(cascadeOf('user', 4, { identities: [] })).toBeNull();
});
