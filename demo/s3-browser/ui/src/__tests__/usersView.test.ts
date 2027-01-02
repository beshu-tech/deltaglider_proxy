import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, test } from 'vitest';
import type { IamGroup, IamUser } from '../adminApi';
import { iamNameError } from '../userName';
import { DEFAULT_PRESET, userPresets } from '../userPresets';
import {
  accessKeyIdError,
  accessSummary,
  bulkGroupPlan,
  bulkGroupSentence,
  bulkGroupTitle,
  bulkEnableToast,
  bulkGroupToast,
  createUserRequest,
  fieldSentence,
  groupsOf,
  mappedGroupsOf,
  keysEnvText,
  keysFile,
  newUserErrors,
  parseUsersQuery,
  placeWords,
  ruleActionsText,
  ruleProblems,
  ruleSentence,
  sameRules,
  secretCloseStep,
  sqliteUtc,
  startingAccessText,
  userSortValue,
  visibleUsers,
  withoutRule,
  withRuleAt,
  withRule,
  type NewUserForm,
  groupSubtitle,
} from '../next/usersView';

const user = (name: string, extra: Partial<IamUser> = {}): IamUser => ({
  id: name.length,
  name,
  access_key_id: `AK${name.toUpperCase()}`,
  enabled: true,
  created_at: '2026-12-01 10:00:00',
  version: 'v1',
  permissions: [],
  ...extra,
});
const form = (extra: Partial<NewUserForm> = {}): NewUserForm => ({ name: 'release-bot', keys: 'generate', accessKeyId: '', secretKey: '', groupId: '', preset: '', ...extra });

describe('New User validation', () => {
  test('the name follows the classic form: the same rule (iamNameError), as a field sentence', () => {
    for (const name of ['', 'ci bot', 'a'.repeat(65), '$x', '..', '.', 'ok@x.com', 'ci-uploader', 'bad/char']) {
      const classic = iamNameError(name.trim());
      expect(newUserErrors(form({ name }), []).name).toBe(classic === null ? undefined : fieldSentence(classic));
    }
    // The classic form calls the same function.
    expect(readFileSync(join(__dirname, '../components/UserForm.tsx'), 'utf8')).toMatch(/iamNameError\(/);
  });

  test('a field sentence has no final period; ". or .." keeps its dots', () => {
    expect(fieldSentence('Enter a name.')).toBe('Enter a name');
    expect(fieldSentence('A name cannot be . or ..')).toBe('A name cannot be . or ..');
  });

  test('a taken name, and existing keys that are missing, malformed or taken', () => {
    const users = [user('dana')];
    expect(newUserErrors(form({ name: 'dana' }), users).name).toBe('A user with this name exists');
    expect(newUserErrors(form({ keys: 'existing' }), users)).toEqual({ accessKeyId: 'Enter the access key ID', secretKey: 'Enter the secret access key' });
    expect(newUserErrors(form({ keys: 'existing', accessKeyId: 'AK X', secretKey: 's' }), users).accessKeyId).toMatch(/no spaces/);
    expect(newUserErrors(form({ keys: 'existing', accessKeyId: 'AKDANA', secretKey: 's' }), users).accessKeyId).toBe('Another user has this access key ID');
    expect(newUserErrors(form({ keys: 'existing', accessKeyId: 'AKNEW', secretKey: 's' }), users)).toEqual({});
  });

  test('the access key ID rule is the server one: ASCII, no whitespace, not empty', () => {
    for (const ok of ['AKIAEXAMPLE', 'ci-uploader', 'a', 'AK_1.2/x']) expect(accessKeyIdError(ok)).toBeNull();
    for (const bad of ['', 'AK EXAMPLE', 'AK\tX', 'AKé']) expect(accessKeyIdError(bad)).not.toBeNull();
  });

  test('the request: generated keys are left to the server; a preset gives its rules', () => {
    const presets = userPresets([]);
    expect(createUserRequest(form({ preset: DEFAULT_PRESET }), presets)).toEqual({
      name: 'release-bot',
      enabled: true,
      permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }],
    });
    expect(createUserRequest(form({ name: ' x ', keys: 'existing', accessKeyId: ' AK1 ', secretKey: 'sec ' }), presets)).toEqual({
      name: 'x',
      enabled: true,
      permissions: [],
      access_key_id: 'AK1',
      secret_access_key: 'sec',
    });
  });
});

describe('the secret step', () => {
  test('Close and Esc always work: unsaved, the first request asks, the second closes', () => {
    expect(secretCloseStep({ saved: true, asked: false })).toBe('close');
    expect(secretCloseStep({ saved: false, asked: false })).toBe('ask');
    expect(secretCloseStep({ saved: false, asked: true })).toBe('close');
  });

  test('the copy and the download texts', () => {
    expect(keysEnvText('AK1', 's3cr3t')).toBe('AWS_ACCESS_KEY_ID=AK1\nAWS_SECRET_ACCESS_KEY=s3cr3t\n');
    expect(keysFile('ci', 'AK1', 's3cr3t', 'https://dgp.example.com')).toEqual({
      name: 'ci-credentials.ini',
      text: '[ci]\naws_access_key_id = AK1\naws_secret_access_key = s3cr3t\nendpoint_url = https://dgp.example.com\n',
    });
  });
});

describe('rules in words', () => {
  test('the row subtitle: actions, then conditions', () => {
    expect(ruleActionsText({ actions: ['read', 'write', 'list'] })).toBe('List, read, write');
    expect(ruleActionsText({ actions: ['delete'], conditions: { IpAddress: { 'aws:SourceIp': '10.0.0.0/8' } } })).toBe('Delete · only from 10.0.0.0/8');
    expect(ruleActionsText({ actions: ['*'] })).toBe('All actions');
    expect(ruleActionsText({ actions: ['list'], conditions: { StringLike: { 's3:prefix': ['releases/*', ''] }, Bool: { 'aws:x': 'true' } } })).toBe(
      'List · lists only releases/*, the bucket root · 1 more condition',
    );
  });

  test('places', () => {
    expect(placeWords('*')).toBe('in every bucket');
    expect(placeWords('releases')).toBe('in releases');
    expect(placeWords('releases/*')).toBe('in releases');
    expect(placeWords('releases/firmware/*')).toBe('under releases/firmware/');
    expect(placeWords('releases/fw*')).toBe('on names that start with releases/fw');
    expect(placeWords('releases/a.bin')).toBe('on releases/a.bin');
  });

  test('the live summary sentence', () => {
    const rule = { effect: 'Allow', actions: ['read', 'write', 'list'], resources: ['releases/firmware/widget-3000/*'] };
    expect(ruleSentence('ci-uploader', rule)).toBe('ci-uploader can list, read and write under releases/firmware/widget-3000/');
    expect(ruleSentence('ci', { effect: 'Deny', actions: ['delete'], resources: ['a/*'], conditions: { IpAddress: { 'aws:SourceIp': '10.0.0.0/8' } } })).toBe(
      'ci cannot delete in a, only from 10.0.0.0/8',
    );
    expect(ruleSentence('ci', { actions: ['*'], resources: ['*', 'b'] })).toBe('ci can do everything in every bucket and in b');
    expect(ruleSentence('ci', { actions: ['read'], resources: ['a', 'b', 'c'] })).toBe('ci can read in 3 places');
    expect(ruleSentence('ci', { actions: [], resources: [''] })).toBe('Enter a bucket or prefix and select what the rule allows');
    expect(ruleSentence('ci', { actions: [], resources: ['a'] })).toBe('Select at least one action');
  });

  test('what blocks a save: a missing half or a pattern the server refuses', () => {
    expect(ruleProblems({ actions: ['read'], resources: ['a/*'] })).toEqual({ patterns: [], complete: true });
    expect(ruleProblems({ actions: [], resources: ['a/*'] }).complete).toBe(false);
    expect(ruleProblems({ actions: ['read'], resources: ['a/*/b'] }).patterns).toHaveLength(1);
  });

  test('add, edit and remove keep the classic normalization; sameRules ignores ids and order of actions', () => {
    const perms = [{ id: 7, effect: 'Allow', actions: ['read'], resources: ['a/*'] }];
    const added = withRule(perms, null, { id: 0, effect: 'Deny', actions: ['delete'], resources: ['a/x'] });
    expect(added.map((p) => [p.effect, p.resources])).toEqual([['Allow', ['a/*']], ['Deny', ['a/x']]]);
    expect(withRule(perms, 0, { id: 0, effect: 'Allow', actions: ['list'], resources: ['b'] })[0].resources).toEqual(['b']);
    expect(withoutRule(added, 0)).toEqual([{ id: 0, effect: 'Deny', actions: ['delete'], resources: ['a/x'] }]);
    // Undo of a removal puts the rule back at its place.
    expect(sameRules(withRuleAt(withoutRule(added, 0), 0, perms[0]), added)).toBe(true);
    expect(withRuleAt(withoutRule(added, 0), 0, perms[0]).map((p) => p.effect)).toEqual(['Allow', 'Deny']);
    expect(withRuleAt([], 5, perms[0])).toHaveLength(1);
    expect(sameRules([{ id: 1, actions: ['read', 'list'], resources: ['*'] }], [{ id: 9, effect: 'Allow', actions: ['list', 'read'], resources: ['*'] }])).toBe(true);
  });
});

describe('the list', () => {
  const engineering: IamGroup = { id: 1, name: 'Engineering', description: '', permissions: [], member_ids: [3], created_at: '', version: 'v1' };
  test('access in a few words; groups by membership', () => {
    expect(accessSummary(user('a'))).toBe('No access');
    expect(accessSummary(user('a', { group_ids: [1] }))).toBe('Group rules only');
    expect(accessSummary(user('a', { auth_source: 'external' }))).toBe('Set at sign-in');
    expect(accessSummary(user('a', { permissions: [{ id: 1, actions: ['*'], resources: ['*'] }] }))).toBe('Full access (admin)');
    expect(accessSummary(user('a', { permissions: [{ id: 1, effect: 'Deny', actions: ['*'], resources: ['*'] }] }))).toBe('Everything denied');
    expect(accessSummary(user('a', { permissions: [{ id: 1, actions: ['*'], resources: ['*'] }, { id: 2, effect: 'Deny', actions: ['*'], resources: ['*'] }] }))).toBe('Everything denied');
    expect(groupsOf(user('ci-uploader'), [engineering]).map((g) => g.name)).toEqual([]);
    expect(groupsOf(user('ana'), [engineering]).map((g) => g.name)).toEqual(['Engineering']);
  });

  test('a group from a mapping rule is listed apart, and only when no admin gave it', () => {
    const ops: IamGroup = { ...engineering, id: 2, name: 'Ops', member_ids: [] };
    expect(accessSummary(user('a', { mapped_group_ids: [2] }))).toBe('Group rules only');
    expect(mappedGroupsOf(user('a', { mapped_group_ids: [2] }), [engineering, ops]).map((g) => g.name)).toEqual(['Ops']);
    expect(mappedGroupsOf(user('a', { group_ids: [2], mapped_group_ids: [2] }), [engineering, ops])).toEqual([]);
  });

  // R34-6: a user made with a preset is listed by the preset name, as "Full access (admin)" is.
  test('rules that equal a preset read as its name; other rules are counted', () => {
    const presets = userPresets(undefined);
    const readOnly = [{ id: 7, actions: ['list', 'read'], resources: ['*'] }];
    expect(accessSummary(user('a', { permissions: readOnly }), presets)).toBe('Read only');
    expect(accessSummary(user('a', { permissions: [{ id: 7, actions: ['read', 'write', 'list'], resources: ['*'] }] }), presets)).toBe('Read/Write (no delete)');
    expect(accessSummary(user('a', { permissions: [{ id: 7, actions: ['read', 'list'], resources: ['releases/*'] }] }), presets)).toBe('1 rule');
    expect(accessSummary(user('a', { permissions: [...readOnly, { id: 8, actions: ['write'], resources: ['b/*'] }] }), presets)).toBe('2 rules');
  });

  test('filter and sort come from the URL; the default sort is not written', () => {
    expect(parseUsersQuery('?q=ci&sort=status-desc&ui=next')).toEqual({ q: 'ci', sort: { column: 'status', order: 'descend' } });
    expect(parseUsersQuery('')).toEqual({ q: '', sort: { column: 'name', order: 'ascend' } });
    expect(parseUsersQuery('?sort=bogus').sort).toEqual({ column: 'name', order: 'ascend' });
    expect(userSortValue({ column: 'name', order: 'ascend' })).toBe('');
    expect(userSortValue({ column: 'name', order: 'descend' })).toBe('name-desc');
  });

  test('rows: filter by name or key, sort by name or status', () => {
    const users = [user('dana', { enabled: false }), user('backup-bot'), user('ci-uploader')];
    expect(visibleUsers(users, '', { column: 'name', order: 'ascend' }).map((u) => u.name)).toEqual(['backup-bot', 'ci-uploader', 'dana']);
    expect(visibleUsers(users, 'AKCI', { column: 'name', order: 'ascend' }).map((u) => u.name)).toEqual(['ci-uploader']);
    expect(visibleUsers(users, '', { column: 'status', order: 'ascend' }).map((u) => u.name)).toEqual(['backup-bot', 'ci-uploader', 'dana']);
    expect(visibleUsers(users, '', { column: 'status', order: 'descend' }).map((u) => u.name)[0]).toBe('dana');
  });

  test('a SQLite time is read as UTC', () => {
    expect(sqliteUtc('2026-12-01 10:00:00')).toBe('2026-12-01T10:00:00Z');
    expect(sqliteUtc('2026-12-01T10:00:00Z')).toBe('2026-12-01T10:00:00Z');
  });

  test('the starting access reads as plain words', () => {
    const group = (n: number): IamGroup => ({ id: 1, name: 'rc-engineering', description: '', permissions: Array.from({ length: n }, (_, id) => ({ id, effect: 'Allow' as const, actions: ['read'], resources: ['*'] })), member_ids: [], created_at: '', version: 'v1' });
    expect(startingAccessText(group(1), 'Read only')).toBe('Group rc-engineering (1 rule) and Read only');
    expect(startingAccessText(group(0), '')).toBe('Group rc-engineering (no rules)');
    expect(startingAccessText(undefined, 'Read only')).toBe('Read only');
    expect(startingAccessText(undefined, '')).toBe('No access');
  });
});

describe('bulk add to a group', () => {
  const g = { id: 1, name: 'Engineering', description: '', permissions: [], member_ids: [4], created_at: '', version: 'v1' };
  const pick = (...ids: number[]) => ids.map((id) => user(`u${id}`, { id }));
  test('the plan splits the selection into who joins and who is in the group already', () => {
    const plan = bulkGroupPlan(pick(3, 4, 5), g);
    expect(plan.joining.map((u) => u.id)).toEqual([3, 5]);
    expect(plan.already.map((u) => u.id)).toEqual([4]);
  });
  test('the sentence names a few members by name, more by count', () => {
    expect(bulkGroupSentence(bulkGroupPlan(pick(3, 5), g), g)).toBe('2 users join Engineering');
    expect(bulkGroupSentence(bulkGroupPlan(pick(3), g), g)).toBe('1 user joins Engineering');
    expect(bulkGroupSentence(bulkGroupPlan(pick(3, 4), g), g)).toBe('1 user joins Engineering; u4 is in it already');
    expect(bulkGroupSentence(bulkGroupPlan(pick(4), g), g)).toBe('u4 is in Engineering already');
    const big = { ...g, member_ids: [4, 5, 6] };
    expect(bulkGroupSentence(bulkGroupPlan(pick(3, 4, 5, 6), big), big)).toBe('1 user joins Engineering; 3 users are in it already');
    expect(bulkGroupSentence(bulkGroupPlan(pick(4, 5, 6), big), big)).toBe('All 3 users are in Engineering already');
  });
  test('the title and the notice count users', () => {
    expect(bulkGroupTitle(1)).toBe('Add 1 User to a Group');
    expect(bulkGroupTitle(3)).toBe('Add 3 Users to a Group');
    expect(bulkGroupToast(2, g)).toBe('2 users added to Engineering');
    expect(bulkGroupToast(1, g)).toBe('1 user added to Engineering');
    expect(bulkEnableToast(2, false)).toBe('2 users disabled');
    expect(bulkEnableToast(1, true)).toBe('1 user enabled');
  });
});

test('a group subtitle counts the members that a mapping rule gives it', () => {
  const sso: IamGroup = { id: 9, name: 'sso-ro', description: '', permissions: [], member_ids: [2], created_at: '', version: 'g9' };
  const u = (id: number, over: Partial<IamUser>): IamUser => ({ id, name: `u${id}`, access_key_id: `AK${id}`, enabled: true, created_at: '', permissions: [], group_ids: [], version: 'v', ...over });
  expect(groupSubtitle(sso, [u(1, { mapped_group_ids: [9] }), u(2, {}), u(3, { group_ids: [9], mapped_group_ids: [9] })])).toBe('0 rules · 3 members');
});
