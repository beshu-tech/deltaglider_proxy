import { describe, expect, test } from 'vitest';
import type { IamGroup, IamUser } from '../adminApi';
import { FULL_ACCESS_PRESET } from '../userPresets';
import {
  createGroupRequest,
  deleteGroupText,
  groupSortValue,
  mappedMembersOf,
  membersOf,
  newGroupErrors,
  nonMembersOf,
  parseGroupsQuery,
  renameError,
  rulesSummary,
  visibleGroups,
} from '../next/groupsView';

const group = (id: number, name: string, over: Partial<IamGroup> = {}): IamGroup => ({ id, name, description: '', permissions: [], member_ids: [], created_at: '', version: 'v1', ...over });
const user = (id: number, name: string, over: Partial<IamUser> = {}): IamUser => ({ id, name, access_key_id: `AK${id}`, enabled: true, created_at: '', version: 'v1', permissions: [], group_ids: [], ...over });

const ENG = group(1, 'engineering', { description: 'Build and release', member_ids: [3, 4], permissions: [{ id: 1, effect: 'Allow', actions: ['read'], resources: ['*'] }] });
const OPS = group(2, 'ops', { member_ids: [4] });
const ADMINS = group(3, 'admins', { permissions: [{ id: 2, effect: 'Allow', actions: ['*'], resources: ['*'] }] });

describe('the Groups list', () => {
  test('the filter and the sort live in the query string; the default sort leaves no trace', () => {
    expect(parseGroupsQuery('')).toEqual({ q: '', sort: { column: 'name', order: 'ascend' } });
    expect(parseGroupsQuery('?q=eng&sort=members-desc')).toEqual({ q: 'eng', sort: { column: 'members', order: 'descend' } });
    expect(parseGroupsQuery('?sort=bogus-desc').sort).toEqual({ column: 'name', order: 'ascend' });
    expect(groupSortValue({ column: 'name', order: 'ascend' })).toBe('');
    expect(groupSortValue({ column: 'members', order: 'ascend' })).toBe('members-asc');
  });

  test('the filter matches the name or the description; members sort by count, then by name', () => {
    expect(visibleGroups([OPS, ENG, ADMINS], 'release', { column: 'name', order: 'ascend' }, []).map((g) => g.name)).toEqual(['engineering']);
    expect(visibleGroups([OPS, ENG, ADMINS], '', { column: 'name', order: 'ascend' }, []).map((g) => g.name)).toEqual(['admins', 'engineering', 'ops']);
    expect(visibleGroups([OPS, ENG, ADMINS], '', { column: 'members', order: 'ascend' }, []).map((g) => g.name)).toEqual(['admins', 'ops', 'engineering']);
    expect(visibleGroups([OPS, ENG, ADMINS], '', { column: 'members', order: 'descend' }, []).map((g) => g.name)).toEqual(['engineering', 'ops', 'admins']);
  });

  test('the rules of a group in a few words', () => {
    expect(rulesSummary([])).toBe('No rules');
    expect(rulesSummary(ENG.permissions)).toBe('1 rule');
    expect(rulesSummary(ADMINS.permissions)).toBe(FULL_ACCESS_PRESET);
    expect(rulesSummary([{ id: 9, effect: 'Deny', actions: ['*'], resources: ['*'] }])).toBe('Everything denied');
  });
});

describe('members', () => {
  const users = [user(4, 'dana'), user(3, 'ci', { group_ids: [1] }), user(5, 'eve', { group_ids: [2] })];

  test('the members by name, from the group or from the user; the others are the ones to add', () => {
    expect(membersOf(ENG, users).map((u) => u.name)).toEqual(['ci', 'dana']);
    expect(membersOf(OPS, users).map((u) => u.name)).toEqual(['dana', 'eve']);
    expect(nonMembersOf(ENG, users).map((u) => u.name)).toEqual(['eve']);
  });

  test('a rule member is listed apart, read-only, and only when no admin added it', () => {
    const more = [...users, user(6, 'fay', { mapped_group_ids: [1] }), user(7, 'gus', { group_ids: [1], mapped_group_ids: [1] })];
    expect(mappedMembersOf(ENG, more).map((u) => u.name)).toEqual(['fay']);
    expect(membersOf(ENG, more).map((u) => u.name)).toEqual(['ci', 'dana', 'gus']);
  });
});

describe('New Group and Rename', () => {
  test('the name follows the IAM rule and must be free', () => {
    expect(newGroupErrors({ name: '', description: '' }, [ENG])).toEqual({ name: 'Enter a name' });
    expect(newGroupErrors({ name: 'eng team', description: '' }, [ENG]).name).toMatch(/^Remove the spaces/);
    expect(newGroupErrors({ name: 'engineering', description: '' }, [ENG])).toEqual({ name: 'A group with this name exists' });
    expect(newGroupErrors({ name: ' release ', description: '' }, [ENG])).toEqual({});
  });

  test('the create request trims, and starts with no rules', () => {
    expect(createGroupRequest({ name: ' release ', description: ' Ships builds ' })).toEqual({ name: 'release', description: 'Ships builds', permissions: [] });
  });

  test('a rename needs a new, free, valid name', () => {
    expect(renameError('engineering', ENG, [ENG, OPS])).toBe('Enter a new name');
    expect(renameError('ops', ENG, [ENG, OPS])).toBe('A group with this name exists');
    expect(renameError('eng-2', ENG, [ENG, OPS])).toBeNull();
  });
});

test('Delete Group says what members lose', () => {
  expect(deleteGroupText(ENG)).toBe('Its 2 members lose the rules of this group. This cannot be undone');
  expect(deleteGroupText(group(9, 'x', { member_ids: [1] }))).toBe('Its 1 member loses the rules of this group. This cannot be undone');
  expect(deleteGroupText(group(9, 'x'))).toBe('The group has no members. This cannot be undone');
});

test('R55-2 Delete Group names the members it counts, three then "and N more"; no users read: the count only', () => {
  const users = [1, 2, 3, 4, 5].map((id) => ({ id, name: `u${id}` }));
  expect(deleteGroupText(group(9, 'x', { member_ids: [2] }), [], users)).toBe('Its 1 member loses the rules of this group: u2. This cannot be undone');
  expect(deleteGroupText(group(9, 'x', { member_ids: [1, 2, 3] }), [], users)).toBe('Its 3 members lose the rules of this group: u1, u2, u3. This cannot be undone');
  expect(deleteGroupText(group(9, 'x', { member_ids: [1, 2, 3, 4, 5] }), [], users)).toBe('Its 5 members lose the rules of this group: u1, u2, u3 and 2 more. This cannot be undone');
  expect(deleteGroupText(group(9, 'x', { member_ids: [8] }), [], users)).toBe('Its 1 member loses the rules of this group: user 8. This cannot be undone');
  expect(deleteGroupText(group(9, 'x', { member_ids: [1, 2] }))).toBe('Its 2 members lose the rules of this group. This cannot be undone');
});

describe('members from a mapping rule count', () => {
  const SSO = group(9, 'sso-ro');
  const mapped = [user(11, 'alice', { mapped_group_ids: [9] }), user(12, 'bob', { mapped_group_ids: [9] })];
  test('the Members sort counts them', () => {
    expect(visibleGroups([SSO, OPS], '', { column: 'members', order: 'descend' }, mapped).map((g) => g.name)).toEqual(['sso-ro', 'ops']);
  });
});

test('R63-1 Delete Group counts and names the members a mapping rule gives', () => {
  const users = [user(11, 'alice', { mapped_group_ids: [9] }), user(12, 'bob', { mapped_group_ids: [9] }), user(13, 'carol', { group_ids: [9] }), user(14, 'dan')];
  expect(deleteGroupText(group(9, 'sso-ro'), [], users)).toBe('Its 3 members lose the rules of this group: carol, alice, bob (2 from a sign-in mapping rule). This cannot be undone');
  expect(deleteGroupText(group(9, 'sso-ro', { member_ids: [14] }), [], users.slice(0, 2).concat(users[3]))).toBe('Its 3 members lose the rules of this group: dan, alice, bob (2 from a sign-in mapping rule). This cannot be undone');
});
