import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { showText } from '../displayText';
import { Link } from 'react-aria-components';
import { useQueryClient, type QueryClient } from '@tanstack/react-query';
import { createGroup, type IamGroup } from '../adminApi';
import { BREAKPOINT } from '../components/shared-styles';
import { isSessionExpired } from '../errorHandling';
import { isGone } from '../adminFailure';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { withParams } from '../nextUi';
import { useIamMode } from '../queries/config';
import { useCloneGroup, useGroups } from '../queries/groups';
import { useDeleteCascade } from '../queries/cascade';
import { cascadeToast } from './deleteCascade';
import { qk } from '../queries/keys';
import { holdRow, iamRowRead, iamRowTarget, laneFor, membersMoved, permissionsRead, permissionsTarget, ruleOf, changeMembers, describeGroup, removeRow } from '../queries/rowWrites';
import { HeldDialog } from './HeldDialog';
import { RowStale, type Laned, type Mark, type RowRead } from './heldRow';
import { useHeldRow, type HeldRow } from './useHeldRow';
import { useUsers } from '../queries/users';
import { useIsNarrow } from '../useIsNarrow';
import { listCount } from '../utils';
import { RelativeTime } from '../components/RelativeTime';
import { ActionRow, BoxedGroup, ButtonRow, EmptyRow, EntryRow, PropertyRow } from '../kit/BoxedList';
import { Button, IconButton } from '../kit/Button';
import { DataTable, type Column } from '../kit/DataTable';
import { NO_VALUE, type MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { PathBar } from '../kit/PathBar';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { Badge } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { failureToast, failureSentence } from './errorText';
import { DuplicateDialog } from './DuplicateDialog';
import { AddMembersDialog, NewGroupDialog, RenameGroupDialog } from './GroupDialogs';
import {
  deleteGroupText,
  groupSortValue,
  mappedMembersOf,
  membersOf,
  nonMembersOf,
  parseGroupsQuery,
  rulesSummary,
  visibleGroups,
  type GroupColumn,
} from './groupsView';
import { FilterField } from './ListParts';
import { filterItems } from '../masterDetailFilter';
import { IamReadOnlyBanner, IamSourceNote } from './IamReadOnlyBanner';
import { byId, bySlot, openRow, readRowAgain, removedSentence, saveRow, type EditBase, type FieldWords, type RowWrite } from './settingWrite';
import { leafCaption, settingsHref } from './settingsNav';
import { PermissionRuleDialog } from './UserDialogs';
import { useRowDialog } from './rowDialog';
import { useInstantSetting, usePageWrites } from './useSettingWrite';
import { memberCount, ruleActionsText, ruleIndex, sameRules, sqliteUtc, withoutRule, withRule, withRuleAt, type RuleRow } from './usersView';
import { WriteBanner } from './WriteBanner';
import TruncatedName from '../components/TruncatedName';

interface PageProps {
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'groups' });
const USERS_HREF = settingsHref({ page: 'users' });
const groupHref = (name: string) => settingsHref({ page: 'group', name });

/** Refetch both IAM lists: a group write changes the users' inherited rules too. */
const refetchIam = (qc: QueryClient) =>
  Promise.all([qc.invalidateQueries({ queryKey: qk.users.list() }), qc.invalidateQueries({ queryKey: qk.groups.list() })]);

function LoadFailed({ error, onRetry, level }: { error: unknown; onRetry: () => void; level?: 1 | 2 }) {
  return (
    <Placeholder
      level={level}
      icon="warning"
      title="Groups Cannot Be Loaded"
      description={failureSentence(error, 'The groups did not load')}
      action={<Button variant="pill" onPress={onRetry}>Retry</Button>}
    />
  );
}

/** Delete Group asks first: the members lose its rules, and a new group would have another id. Its words follow the held group. */
function DeleteGroupDialog({ held, onSessionExpired, after }: { held: HeldRow<IamGroup, unknown, void, Mark>; onSessionExpired: () => void; after: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const goes = useDeleteCascade('group', held.state?.held.row.id ?? null);
  const users = useUsers();
  const remove = async (h: Laned<IamGroup>) => {
    let went: string;
    try {
      const cascade = await goes.send((confirmed) => removeRow(qc, 'group', h, confirmed));
      went = cascade ? cascadeToast('group', cascade) : '';
    } finally {
      void refetchIam(qc);
    }
    after();
    toast({ title: `Group ${h.row.name} deleted${went}` });
  };
  const body = (group: IamGroup) => (goes.lines ? deleteGroupText(group, goes.lines, users.data) : 'The page is reading the sign-in mapping rules of this group');
  const fail = (e: unknown): string | null => {
    // Deleted elsewhere: the sentence, the dialog or page closes, the row goes.
    if (isGone(e)) {
      held.close();
      after();
      toast(failureToast(failureSentence(e, 'The proxy did not delete the group')));
      return null;
    }
    if (!isSessionExpired(e)) return failureSentence(e, 'The proxy did not delete the group');
    onSessionExpired();
    return null;
  };
  return (
    <HeldDialog
      held={held}
      spec={(group) => ({ title: `Delete Group ${group.name}?`, verb: 'Delete Group', busy: 'Deleting…', destructive: true, target: { kind: 'Group', name: group.name }, body: <p>{body(group)}</p> })}
      onAction={remove}
      options={{ gone: (message) => (after(), toast(failureToast(message))), fail }}
    />
  );
}

/** Settings › Groups: a filtered, sorted table of the groups; New Group… is in the top bar. */
export function GroupsList({ search, navigate, onSessionExpired, creating, onCreatingChange }: PageProps & {
  search: string;
  creating: boolean;
  onCreatingChange: (open: boolean) => void;
}) {
  const toast = useToast();
  const qc = useQueryClient();
  const groups = useGroups();
  const users = useUsers();
  const userList = useMemo(() => users.data ?? [], [users.data]);
  const { iamMode, readOnly, loadError } = useIamMode(onSessionExpired);
  useSessionExpiredOn(groups.error, onSessionExpired);
  const phone = useIsNarrow(BREAKPOINT.phone);
  // Delete and Duplicate send the group the dialog holds; a refusal holds the stored group.
  const deleting = useHeldRow<IamGroup>(laneFor(qc, 'group'));
  const duplicating = useHeldRow<IamGroup>(laneFor(qc, 'group'));
  const copyGroup = useCloneGroup();
  const { q, sort } = parseGroupsQuery(search);
  const all = useMemo(() => groups.data ?? [], [groups.data]);
  const rows = useMemo(() => visibleGroups(all, q, sort, userList), [all, q, sort, userList]);

  const setQuery = (next: { q?: string; sort?: typeof sort }) =>
    navigate(withParams(LIST_HREF, { q: (next.q ?? q) || null, sort: groupSortValue(next.sort ?? sort) || null }), { replace: true });

  const duplicate = (name: string, copyMembers: boolean) =>
    duplicating.press(
      async (h) => {
        const copy = await copyGroup.mutateAsync({ group: h, name, copyMembers });
        toast({ title: `Group ${copy.name} created` });
        navigate(groupHref(copy.name));
      },
      {
        gone: (message) => (void refetchIam(qc), toast(failureToast(message))),
        fail: (e) => {
          if (!isSessionExpired(e)) return failureSentence(e, 'The proxy did not duplicate the group');
          onSessionExpired();
          return null;
        },
      },
    );

  const columns: Column<IamGroup, GroupColumn | 'description' | 'rules' | 'menu'>[] = [
    {
      id: 'name',
      label: 'Name',
      sortable: true,
      grow: true,
      render: (g) => {
        const name = (
          <Link href={groupHref(g.name)} className="next-name">
            <TruncatedName className="kit-mono" text={g.name} />
          </Link>
        );
        // On a phone the rules go under the name: as columns they left the name no room.
        return phone ? (
          <span className="next-lines">
            {name}
            <span className="next-quiet kit-truncate" data-truncate="" title={showText(rulesSummary(g.permissions))}>{showText(rulesSummary(g.permissions))}</span>
          </span>
        ) : name;
      },
    },
    ...(phone
      ? []
      : [
          {
            id: 'description' as const,
            label: 'Description',
            render: (g: IamGroup) => (
              <span className="next-quiet kit-truncate next-cell-text" data-truncate="" title={showText(g.description || NO_VALUE)}>{showText(g.description || NO_VALUE)}</span>
            ),
          },
          { id: 'rules' as const, label: 'Rules', render: (g: IamGroup) => <span className="next-quiet">{rulesSummary(g.permissions)}</span> },
        ]),
    { id: 'members', label: 'Members', sortable: true, align: 'end', render: (g) => memberCount(g, userList) },
    ...(readOnly
      ? []
      : [
          {
            id: 'menu' as const,
            label: 'Actions',
            labelHidden: true,
            control: true,
            render: (g: IamGroup) => {
              const sections: MenuEntry[][] = [[{ id: 'duplicate', label: 'Duplicate Group…', onAction: () => duplicating.open(g, g.version) }, { id: 'delete', label: 'Delete Group…', onAction: () => deleting.open(g, g.version) }]];
              return <MenuButton label={`${g.name} Menu`} icon="more" sections={sections} />;
            },
          },
        ]),
  ];

  let content;
  if (groups.isLoading) content = <LoadingState label="Loading the groups" />;
  else if (!groups.data) content = <LoadFailed error={groups.error} onRetry={() => void groups.refetch()} />;
  else if (all.length === 0)
    content =
      iamMode === 'declarative' ? (
        <Placeholder icon="empty" title="No Groups Declared" description="Add them under access.iam_groups in the YAML configuration, and apply it" />
      ) : (
        <Placeholder
          icon="empty"
          title="No Groups"
          description="A group gives its permission rules to every user in it"
          action={readOnly ? undefined : <Button variant="pill" onPress={() => onCreatingChange(true)}>New Group…</Button>}
        />
      );
  else
    content = (
      <>
        <FilterField label="Filter groups" value={q} onChange={(v) => setQuery({ q: v })} />
        {rows.length === 0 ? (
          <Placeholder
            icon="search"
            title="No Groups Match"
            description={`No name or description contains “${q}”`}
            action={<Button onPress={() => setQuery({ q: '' })}>Clear Filter</Button>}
          />
        ) : (
          <>
            <DataTable label="Groups" columns={columns} rows={rows} rowKey={(g) => String(g.id)} sort={sort} onSort={(next) => setQuery({ sort: next as typeof sort })} />
            <p className="next-caption next-caption--list">{listCount(rows.length, all.length, 'group')}</p>
          </>
        )}
      </>
    );

  return (
    <>
      <IamReadOnlyBanner subject="groups" iamMode={iamMode} loadError={loadError} />
      <header className="next-pagehead">
        <div className="next-viewhead">
          <h1 className="next-title" tabIndex={-1}>Groups</h1>
        </div>
        <p className="next-caption">{leafCaption('access/groups')}</p>
        <IamSourceNote iamMode={iamMode} loadError={loadError} resource="groups" />
      </header>
      <div className="next-stack">{content}</div>
      {creating && !readOnly && groups.data && (
        <NewGroupDialog
          groups={all}
          onClose={() => onCreatingChange(false)}
          onSessionExpired={onSessionExpired}
          create={async (req) => {
            const created = await createGroup(req);
            await refetchIam(qc);
            onCreatingChange(false);
            toast({ title: `Group ${created.name} created` });
            navigate(groupHref(created.name));
          }}
        />
      )}
      {duplicating.state && !readOnly && (
        <DuplicateDialog
          noun="group"
          source={duplicating.state.held.row.name}
          existing={all.map((g) => g.name)}
          members={duplicating.state.held.row.member_ids.length}
          onConfirm={duplicate}
          onCancel={duplicating.close}
        />
      )}
      <DeleteGroupDialog held={deleting} onSessionExpired={onSessionExpired} after={() => undefined} />
    </>
  );
}

/** The description applies on Enter or when the field is left; Esc puts the stored text back. */
function DescriptionRow({ stored, setting, isDisabled, onStart, takeRefused }: { stored: string; onStart: () => void; setting: ReturnType<typeof useInstantSetting<string>>; isDisabled: boolean; takeRefused: () => string | null }) {
  const [draft, setDraft] = useState<string | null>(null);
  // The text of a failed save stays in the field: Retry or Enter sends it again, a blur does not (Retry would send it twice).
  const failed = useRef(false);
  const commit = () => {
    if (draft === null) return;
    const next = draft.trim();
    setDraft(null);
    failed.current = false;
    if (next !== stored) {
      void setting.set(next).then((ok) => {
        if (ok) return;
        const kept = takeRefused() ?? next;
        failed.current = true;
        setDraft((d) => d ?? kept);
      });
    }
  };
  return (
    <EntryRow
      label="Description"
      value={draft ?? setting.value}
      onChange={(text) => {
        if (draft === null) onStart();
        failed.current = false;
        setDraft(text);
      }}
      onBlur={() => {
        if (!failed.current) commit();
      }}
      onKeyDown={(e) => {
        if (e.key === 'Enter') commit();
        else if (e.key === 'Escape' && draft !== null) {
          e.stopPropagation();
          failed.current = false;
          setDraft(null);
        }
      }}
      isDisabled={isDisabled}
      placeholder="What the group is for"
      end={<span className="kit-row__status" role="status">{setting.status}</span>}
    />
  );
}

const CHANGED = 'It changed in another tab or by another admin, so nothing was saved';

// A rule dialog: its edit, or null for a new rule.
type RuleEdit = { edit: EditBase<RuleRow, RowRead | null> | null } | null;

/** Settings › Groups › one group: Group, Permissions, Members, Delete. */
export function GroupDetail({ name, navigate, onSessionExpired }: PageProps & { name: string }) {
  const toast = useToast();
  const qc = useQueryClient();
  const groups = useGroups();
  const users = useUsers();
  const { iamMode, readOnly, loadError } = useIamMode(onSessionExpired);
  useSessionExpiredOn(groups.error, onSessionExpired);
  useSessionExpiredOn(users.error, onSessionExpired);
  // A deleted group: its page goes back to the list.
  const page = usePageWrites(onSessionExpired, () => {
    void refetchIam(qc);
    navigate(LIST_HREF, { replace: true });
  }, 'group');
  const ruleDialog = useRowDialog<NonNullable<RuleEdit>>();
  const ruleEdit = ruleDialog.state;
  const editedRule = ruleEdit?.edit ?? null;
  const [adding, setAdding] = useState(false);
  const renameDialog = useRowDialog<{ edit: EditBase<IamGroup, RowRead | null> }>();
  const renaming = renameDialog.state;
  const deleting = useHeldRow<IamGroup>(laneFor(qc, 'group'));
  const [hidden, setHidden] = useState<Set<number>>(() => new Set());
  const [memberQ, setMemberQ] = useState('');
  const memberNote = useId();
  // The group the address names; once another admin renames it, the group of the same id.
  const groupId = useRef<number | null>(null);
  const byName = groups.data?.find((g) => g.name === name);
  if (byName) groupId.current = byName.id;
  const group = byName ?? groups.data?.find((g) => g.id === groupId.current);
  // Held where this render reads it: the description that the admin starts to type in this render goes on from it.
  const heldGroup = group ? holdRow(qc, 'group', group) : null;
  // The name this page gave the group itself: its own rename is no news.
  const ownName = useRef<string | null>(null);
  // The group as it was when the user began to type, marked in its write lane; a refusal moves it to the stored group.
  const described = useRef<Laned<IamGroup> | null>(null);
  // The text of a save that a stale version refused: the field shows it again.
  const refused = useRef<string | null>(null);
  const describing = useRef<Promise<unknown>>(Promise.resolve());
  const description = useInstantSetting(
    group?.description ?? '',
    page,
    async (text) => {
      if (!heldGroup) return null;
      // One save at a time: the next one goes on from the result of this one.
      const save = describing.current.then(async () => {
        const from = described.current ?? heldGroup;
        try {
          await describeGroup(qc, from, text);
        } catch (e) {
          if (e instanceof RowStale && e.fresh) {
            refused.current = text;
            if (described.current === from) described.current = holdRow(qc, 'group', e.fresh.row as IamGroup);
          }
          throw e;
        }
        const saved = qc.getQueryData<IamGroup[]>(qk.groups.list())?.find((g) => g.id === from.row.id);
        if (saved && described.current === from) described.current = holdRow(qc, 'group', saved);
      });
      describing.current = save.catch(() => undefined);
      try {
        await save;
      } finally {
        await qc.invalidateQueries({ queryKey: qk.groups.list() });
      }
    },
    'The proxy did not save the description',
  );
  // Renamed by another admin: the address follows once no dialog is open (an open one shows the refusal line).
  const renamedTo = group && group.name !== name && group.name !== ownName.current && !adding && !ruleEdit && !renaming && !deleting.state ? group.name : null;
  useEffect(() => {
    if (renamedTo === null) return;
    toast({ title: `Group ${name} was renamed to ${renamedTo} by another admin` });
    navigate(groupHref(renamedTo), { replace: true });
  }, [renamedTo, name, navigate, toast]);
  // Back must not land on the page of a deleted group.
  const afterDelete = () => navigate(LIST_HREF, { replace: true });

  if (groups.isLoading) return <LoadingState label="Loading the group" heading={name} />;
  if (!groups.data) return <LoadFailed level={1} error={groups.error} onRetry={() => void groups.refetch()} />;
  if (!group) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title={`No Group Named “${name}”`}
        description="It does not exist, or it was deleted"
        action={<Link className="kit-btn kit-btn--pill" href={LIST_HREF}>Show All Groups</Link>}
      />
    );
  }
  const userList = users.data ?? [];
  const members = membersOf(group, userList).filter((u) => !hidden.has(u.id));
  const shownMembers = filterItems(members, memberQ.trim(), (u) => [u.name]);
  const others = nonMembersOf(group, userList);
  const allMapped = mappedMembersOf(group, userList);
  const mapped = filterItems(allMapped, memberQ.trim(), (u) => [u.name]);
  const anyMember = members.length + allMapped.length > 0;
  const subject = `Members of ${group.name}`;
  const done = () => refetchIam(qc);
  const target = permissionsTarget(qc, 'group', group.id);
  const seen = permissionsRead(qc, 'group', group);
  // A dialog names a member change from the members it opened with.
  const membersWords = (opened: readonly number[] | undefined) => (path: string, base: object): FieldWords | undefined => {
    const moves = path === 'member_ids' && opened ? membersMoved(qc, opened, (base as { member_ids?: number[] }).member_ids ?? []) : '';
    return moves ? { label: `members: ${moves}`, owner: `group ${group.name}`, tick: `Save the rule for the new member set (${moves})` } : undefined;
  };
  const describe = membersWords(ruleEdit?.edit?.origin.row.member_ids);
  const ruleWrite: RowWrite<RuleRow, RowRead | null> = { target, noun: 'rule', changed: CHANGED, describe, write: (cur, base, merged) => withRule(cur, base.index, merged) };
  const renameWrite: RowWrite<IamGroup, RowRead | null> = { target: iamRowTarget(qc, 'group', group.id), noun: 'group', changed: CHANGED, describe: membersWords(renaming?.edit?.origin.row.member_ids) };
  // A rule list write that the proxy refused: what moved since the page read the group, from the read after the refusal.
  const rulesRefused = (what: string, rulesOnly: string) => () => {
    const now = qc.getQueryData<IamGroup[]>(qk.groups.list())?.find((g) => g.id === group.id);
    const moves = now ? membersMoved(qc, group.member_ids, now.member_ids) : '';
    if (!moves) return rulesOnly;
    const rules = now && !sameRules(now.permissions, group.permissions) ? ' and its permission rules' : '';
    return `${what}: the members of ${group.name}${rules} changed in another tab or by another admin (members: ${moves}). Reload and Apply saves it for the new member set`;
  };
  const conflictText = rulesRefused('This change is not saved', `This change is not saved: the permission rules of ${group.name} changed in another tab or by another admin`);

  const removeRule = async (held: RuleRow, dialogEdit: EditBase<RuleRow, RowRead | null>) => {
    ruleDialog.close();
    const index = ruleIndex(group.permissions, held);
    if (index === -1) {
      toast({ title: 'The rule changed or was removed since the dialog opened, so nothing was removed' });
      return;
    }
    const after = withoutRule(group.permissions, index);
    const ok = await page.list(target, seen, (cur) => (ruleIndex(cur, held) === -1 ? null : withoutRule(cur, ruleIndex(cur, held))), { failText: 'The proxy did not remove the rule', conflictText, goneText: (fresh) => removedSentence(dialogEdit, fresh, ruleWrite.noun), done });
    if (!ok) return;
    toast({
      title: 'Permission rule removed',
      action: {
        label: 'Undo',
        undo: true,
        onAction: () =>
          void page
            .list(target, { value: permissionsRead(qc, 'group', { ...group, permissions: after }).value, version: null }, (cur) => withRuleAt(cur, index, held), {
              failText: 'The proxy did not restore the rule',
              conflictText: rulesRefused('The rule is not restored yet', `The permission rules of ${group.name} changed since the removal, so the rule is not restored yet`),
              done,
            })
            .then((restored) => restored && toast({ title: 'Permission rule restored' })),
      },
    });
  };

  // Applies at once (the row goes); a refusal brings it back. Undo adds the member again.
  const removeMember = async (userId: number, userName: string) => {
    setHidden((s) => new Set(s).add(userId));
    const show = () => setHidden((s) => new Set([...s].filter((id) => id !== userId)));
    const ok = await page.run(
      async () => {
        await changeMembers(qc, group.id, { remove: [userId] });
        await refetchIam(qc);
      },
      { failText: 'The proxy did not remove the member', retry: () => void removeMember(userId, userName) },
    );
    show();
    if (ok) toast({ title: `${userName} removed from ${group.name}`, action: { label: 'Undo', undo: true, onAction: () => void addMembers([userId], false) } });
  };

  // From the dialog (a refusal stays in it) and from an Undo (a refusal is a toast with Retry).
  const addMembers = async (ids: number[], inDialog: boolean) => {
    const write = async () => {
      await changeMembers(qc, group.id, { add: ids });
      await refetchIam(qc);
    };
    if (inDialog) {
      try {
        await write();
      } catch (e) {
        // The group is gone: the page leaves it with the sentence; any other refusal stays in the dialog.
        if (page.settleGone(e, 'The proxy did not add the member')) return setAdding(false);
        throw e;
      }
    } else if (!(await page.run(write, { failText: 'The proxy did not add the member', retry: () => void addMembers(ids, false) }))) return;
    setAdding(false);
    const added = userList.filter((u) => ids.includes(u.id)).map((u) => u.name);
    toast({
      title: added.length === 1 ? `${added[0]} added to ${group.name}` : `${added.length} members added to ${group.name}`,
      action: inDialog ? { label: 'Undo', undo: true, onAction: () => void removeAdded(ids) } : undefined,
    });
  };
  const removeAdded = (ids: number[]) =>
    page.run(
      async () => {
        await changeMembers(qc, group.id, { remove: ids });
        await refetchIam(qc);
      },
      { failText: 'The proxy did not remove the members', retry: () => void removeAdded(ids) },
    );

  const created = sqliteUtc(group.created_at);
  return (
    <>
      <IamReadOnlyBanner subject="groups" iamMode={iamMode} loadError={loadError} />
      <WriteBanner page={page} />
      <header className="next-pagehead">
        <PathBar crumbs={[{ label: 'Groups', href: LIST_HREF }, { label: group.name, href: groupHref(group.name) }]} />
        <div className="next-viewhead">
          <h1 className="next-title kit-mono" tabIndex={-1}>{showText(group.name)}</h1>
        </div>
        {created && <p className="next-caption"><>Created <RelativeTime at={created} /></></p>}
      </header>

      <BoxedGroup level={2} title="Group">
        <DescriptionRow stored={group.description} setting={description} onStart={() => { described.current = heldGroup; }} takeRefused={() => { const t = refused.current; refused.current = null; return t; }} isDisabled={readOnly} />
        {!readOnly && <ActionRow label="Rename Group…" onPress={() => { const edit = openRow(iamRowRead(qc, 'group', group), byId(group.id), {}); if (edit) renameDialog.open({ edit }); }} />}
      </BoxedGroup>

      <BoxedGroup level={2} title="Permissions" caption={group.permissions.some((p) => p.effect === 'Deny') ? 'A deny rule wins over an allow rule' : 'Every member gets these rules, added to its own'}>
        {group.permissions.length === 0 && <EmptyRow>No rules</EmptyRow>}
        {group.permissions.map((p, i) => {
          const deny = p.effect === 'Deny';
          const where = p.resources.join(', ');
          return (
            <ButtonRow
              key={`${i}-${where}`}
              leading={<Badge tone={deny ? 'bad' : 'ok'}>{deny ? 'Deny' : 'Allow'}</Badge>}
              title={<span className="kit-mono">{where}</span>}
              subtitle={ruleActionsText(p)}
              onPress={() => ruleDialog.open({ edit: openRow(seen, bySlot(i, ruleOf), {}) })}
              isDisabled={readOnly}
            />
          );
        })}
        {!readOnly && <ActionRow icon="add" label="Add Permission Rule…" onPress={() => ruleDialog.open({ edit: null })} />}
      </BoxedGroup>

      {anyMember && <FilterField label="Filter members" value={memberQ} onChange={setMemberQ} />}
      <BoxedGroup
        level={2}
        title="Members"
        captionId={memberNote}
        caption={
          readOnly || others.length > 0 || !users.data ? undefined : userList.length === 0 ? (
            <>
              There are no users. Create one on the <Link className="kit-link" href={USERS_HREF}>Users page</Link>
            </>
          ) : (
            'Every user is a member'
          )
        }
      >
        {!anyMember && <EmptyRow>No members</EmptyRow>}
        {anyMember && shownMembers.length === 0 && mapped.length === 0 && <EmptyRow>{`No member matches “${memberQ.trim()}”`}</EmptyRow>}
        {shownMembers.map((u) => (
          <PropertyRow
            key={u.id}
            label={u.name}
            mono
            value={u.enabled ? undefined : 'Disabled'}
            action={readOnly ? undefined : <IconButton label={`Remove ${u.name}`} icon="dash" onPress={() => void removeMember(u.id, u.name)} />}
          />
        ))}
        {mapped.map((u) => (
          <PropertyRow key={`rule-${u.id}`} label={u.name} mono value="From a mapping rule" />
        ))}
        {!readOnly && (
          <ActionRow icon="add" label="Add Members…" onPress={() => setAdding(true)} isDisabled={others.length === 0} describedBy={others.length === 0 ? memberNote : undefined} />
        )}
      </BoxedGroup>

      {!readOnly && (
        <BoxedGroup level={2}>
          <ActionRow label="Delete Group…" destructive onPress={() => deleting.open(group, group.version)} />
        </BoxedGroup>
      )}

      {ruleEdit && (
        <PermissionRuleDialog
          subject={subject}
          edit={ruleEdit.edit}
          onCancel={ruleDialog.close}
          onSessionExpired={onSessionExpired}
          merge={{ describe }}
          onRemove={editedRule ? () => void removeRule(editedRule.origin.row, editedRule) : undefined}
          save={async (rule, ticks) => {
            const ed = ruleEdit.edit;
            const claim = ruleDialog.claim();
            if (!ed) {
              const ok = await page.list(target, seen, (cur) => withRule(cur, null, rule), { failText: 'The proxy did not save the rule', conflictText, done, inDialog: true });
              claim.close();
              if (ok) toast({ title: 'Permission rule added' });
              return;
            }
            try {
              await saveRow(ruleWrite, ed, rule, ticks, (edit) => claim.set({ edit }));
            } catch (e) {
              if (page.settleGone(e, 'The proxy did not save the rule')) return claim.close();
              throw e;
            }
            await done();
            claim.close();
            toast({ title: 'Permission rule saved' });
          }}
          reread={async (draft) => {
            const ed = ruleEdit.edit;
            const claim = ruleDialog.claim();
            return ed ? readRowAgain(ruleWrite, ed, draft, (edit) => claim.set({ edit })) : null;
          }}
        />
      )}
      {adding && <AddMembersDialog group={group} users={others} onClose={() => setAdding(false)} onSessionExpired={onSessionExpired} add={(ids) => addMembers(ids, true)} />}
      {renaming && (
        <RenameGroupDialog
          edit={renaming.edit}
          groups={groups.data}
          onClose={renameDialog.close}
          onSessionExpired={onSessionExpired}
          rename={async (next, draft, ticks) => {
            const claim = renameDialog.claim();
            try {
              await saveRow(renameWrite, renaming.edit, draft, ticks, (edit) => claim.set({ edit }));
            } catch (e) {
              if (page.settleGone(e, 'The proxy did not rename the group')) return claim.close();
              throw e;
            }
            ownName.current = next;
            await refetchIam(qc);
            const live = claim.live();
            claim.close();
            toast({ title: `Group renamed to ${next}` });
            if (live) navigate(groupHref(next), { replace: true });
          }}
          reread={(draft) => {
            const claim = renameDialog.claim();
            return readRowAgain(renameWrite, renaming.edit, draft, (edit) => claim.set({ edit }));
          }}
        />
      )}
      <DeleteGroupDialog held={deleting} onSessionExpired={onSessionExpired} after={afterDelete} />
    </>
  );
}

