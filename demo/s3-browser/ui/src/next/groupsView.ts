// Pure logic of Settings › Groups on the new interface: no React, no I/O.
import type { IamGroup, IamPermission, IamUser } from '../adminApi';
import type { RowForm } from './settingWrite';
import type { TableSort } from '../kit/logic';
import { filterItems, DENIED_LABEL } from '../masterDetailFilter';
import { accessState } from '../accessState';
import { iamNameError } from '../userName';
import { FULL_ACCESS_PRESET } from '../userPresets';
import { fieldSentence, grantsFullAdmin, memberCount } from './usersView';
import { quantity as plural } from '../utils';
import { listed } from './deleteCascade';


export type GroupColumn = 'name' | 'members';
const DEFAULT_SORT: TableSort<GroupColumn> = { column: 'name', order: 'ascend' };

/** The list state in a query string: the filter (`?q=`) and the sort (`?sort=members-desc`). */
export function parseGroupsQuery(search: string): { q: string; sort: TableSort<GroupColumn> } {
  const p = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  const [column, dir] = (p.get('sort') ?? '').split('-');
  const sort = column === 'name' || column === 'members' ? ({ column, order: dir === 'desc' ? 'descend' : 'ascend' } as const) : DEFAULT_SORT;
  return { q: p.get('q') ?? '', sort };
}

/** The `?sort=` value, or '' for the default (names A–Z). */
export function groupSortValue(sort: TableSort<GroupColumn>): string {
  if (sort.column === DEFAULT_SORT.column && sort.order === DEFAULT_SORT.order) return '';
  return `${sort.column}-${sort.order === 'descend' ? 'desc' : 'asc'}`;
}

/** The rows to show: filtered by name or description, then sorted (members: by count, then by name). */
export function visibleGroups(groups: IamGroup[], q: string, sort: TableSort<GroupColumn>, users: readonly IamUser[]): IamGroup[] {
  const shown = filterItems(groups, q.trim(), (g) => [g.name, g.description]);
  const byName = (a: IamGroup, b: IamGroup) => a.name.localeCompare(b.name);
  const cmp = sort.column === 'members' ? (a: IamGroup, b: IamGroup) => memberCount(a, users) - memberCount(b, users) || byName(a, b) : byName;
  const sorted = [...shown].sort(cmp);
  return sort.order === 'descend' ? sorted.reverse() : sorted;
}

/** The rules of a group in a few words. */
export function rulesSummary(perms: IamPermission[]): string {
  if (perms.length === 0) return 'No rules';
  if (accessState(perms) === 'denied') return DENIED_LABEL;
  return grantsFullAdmin(perms) ? FULL_ACCESS_PRESET : plural(perms.length, 'rule');
}

const isMember = (group: IamGroup, u: Pick<IamUser, 'id' | 'group_ids'>) => group.member_ids.includes(u.id) || (u.group_ids ?? []).includes(group.id);

/** The members by name: listed by the group, or by the user. */
export function membersOf(group: IamGroup, users: IamUser[]): IamUser[] {
  return users.filter((u) => isMember(group, u)).sort((a, b) => a.name.localeCompare(b.name));
}

/** The users that mapping rules put in the group and that no admin added, by name (read-only). */
export function mappedMembersOf(group: IamGroup, users: IamUser[]): IamUser[] {
  return users.filter((u) => !isMember(group, u) && (u.mapped_group_ids ?? []).includes(group.id)).sort((a, b) => a.name.localeCompare(b.name));
}

/** The users that Add Members offers, by name. */
export function nonMembersOf(group: IamGroup, users: IamUser[]): IamUser[] {
  return users.filter((u) => !isMember(group, u)).sort((a, b) => a.name.localeCompare(b.name));
}

export interface NewGroupForm {
  name: string;
  description: string;
}

/** Why New Group cannot be sent, per field: the classic name rule, and a free name. */
export function newGroupErrors(form: NewGroupForm, groups: Array<Pick<IamGroup, 'name'>>): Partial<Record<'name', string>> {
  const name = form.name.trim();
  const error = iamNameError(name);
  if (error) return { name: fieldSentence(error) };
  return groups.some((g) => g.name === name) ? { name: 'A group with this name exists' } : {};
}

/** The create request of a valid form: the rules come after, on the group page. */
export function createGroupRequest(form: NewGroupForm): { name: string; description: string; permissions: IamPermission[] } {
  return { name: form.name.trim(), description: form.description.trim(), permissions: [] };
}

/** Why a rename cannot be sent, or null. */
export function renameError(name: string, group: Pick<IamGroup, 'id' | 'name'>, groups: Array<Pick<IamGroup, 'id' | 'name'>>): string | null {
  const next = name.trim();
  if (next === group.name) return 'Enter a new name';
  const error = iamNameError(next);
  if (error) return fieldSentence(error);
  return groups.some((g) => g.id !== group.id && g.name === next) ? 'A group with this name exists' : null;
}

/** The body of Delete Group: what the members lose (named when `users` is read; a mapping rule's members count), then the rows that go with it (`cascadeSentences`). */
export function deleteGroupText(
  group: Pick<IamGroup, 'id' | 'member_ids'>,
  cascade: readonly string[] = [],
  users?: readonly Pick<IamUser, 'id' | 'name' | 'group_ids' | 'mapped_group_ids'>[],
): string {
  const given = [...new Set([...group.member_ids, ...(users ?? []).filter((u) => (u.group_ids ?? []).includes(group.id)).map((u) => u.id)])];
  const mapped = (users ?? []).filter((u) => !given.includes(u.id) && (u.mapped_group_ids ?? []).includes(group.id)).map((u) => u.id);
  const ids = [...given, ...mapped];
  const n = ids.length;
  const named = users ? `: ${listed(ids.map((id) => users.find((u) => u.id === id)?.name ?? `user ${id}`))}` : '';
  const fromRule = mapped.length > 0 ? ` (${mapped.length} from a sign-in mapping rule)` : '';
  const members = n === 0 ? 'The group has no members' : `Its ${plural(n, 'member')} ${n === 1 ? 'loses' : 'lose'} the rules of this group${named}${fromRule}`;
  return [members, ...cascade, 'This cannot be undone'].join('. ');
}

/** The form of Rename Group: the name only; the other fields stay as the base has them. */
export const RENAME_FORM: RowForm<IamGroup, string> = {
  formOf: (row) => row?.name ?? '',
  rowOf: (name, from) => ({ ...(from as IamGroup), name: name.trim() }),
};
