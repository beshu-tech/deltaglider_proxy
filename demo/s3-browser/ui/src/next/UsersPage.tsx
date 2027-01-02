import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { useRowDialog } from './rowDialog';
import { showText } from '../displayText';
import { Link } from 'react-aria-components';
import { useQueryClient } from '@tanstack/react-query';
import { getUsers, type IamGroup, type IamPermission, type IamUser } from '../adminApi';
import { isStaleVersion } from '../adminApi';
import { mayRetry } from './retryOffer';
import { BREAKPOINT } from '../components/shared-styles';
import { generateSecret } from '../credentialGeneration';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { withParams } from '../nextUi';
import { isGone, isGoneEntity } from '../adminFailure';
import { failureToast, failureSentence } from './errorText';
import { useDialogFailure } from './dialogFailure';
import { useCannedPolicies } from '../queries/cannedPolicies';
import { useAdminConfig, useIamMode, useSignedInKey } from '../queries/config';
import { isSignedInUser, OWN_USER_REASON } from '../signedInUser';
import { useGroups } from '../queries/groups';
import { qk } from '../queries/keys';
import { changeMembers, holdRow, laneFor, permissionsRead, permissionsTarget, removeRow, saveUser, switchRow, switchUsers } from '../queries/rowWrites';
import { useDeleteCascade } from '../queries/cascade';
import { cascadeToast } from './deleteCascade';
import { bySlot, openRow, readRowAgain, removedSentence, saveRow, type EditBase, type RowWrite } from './settingWrite';
import { useCloneUser, useCreateUser, useInvalidateIamLists, useUsers } from '../queries/users';
import { HeldDialog } from './HeldDialog';
import type { Laned, RowRead } from './heldRow';
import { useHeldRow } from './useHeldRow';
import { useExternalIdentities } from '../queries/externalIdentities';
import { linklessUserIds, NO_LINK_TITLE } from '../signInLinks';
import { getCredentials, setCredentials } from '../s3client';
import { useIsNarrow } from '../useIsNarrow';
import { userPresets } from '../userPresets';
import { listCount } from '../utils';
import { RelativeTime } from '../components/RelativeTime';
import { ActionRow, BoxedGroup, ButtonRow, EmptyRow, PropertyRow, SwitchRow } from '../kit/BoxedList';
import { Button, IconButton } from '../kit/Button';
import { Checkbox } from '../kit/Checkbox';
import { DataTable, type Column } from '../kit/DataTable';
import { Dialog } from '../kit/Dialog';
import { focusOpener, returnFocus } from '../kit/focus';
import { NO_VALUE, type MenuEntry } from '../kit/logic';
import { MenuButton, MenuGap } from '../kit/Menu';
import { PathBar } from '../kit/PathBar';
import { ActionBar, TopBar } from '../kit/Shell';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { Badge, StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { FilterField } from './ListParts';
import { IamReadOnlyBanner, IamSourceNote } from './IamReadOnlyBanner';
import { selectedTitle } from './objectsView';
import { leafCaption, settingsHref } from './settingsNav';
import { EffectiveAccess } from './EffectiveAccess';
import { DuplicateDialog } from './DuplicateDialog';
import { AddToGroupDialog, NewUserDialog, PermissionRuleDialog, SecretDialog, type CreatedKeys } from './UserDialogs';
import { useCopy } from './useObjectActions';
import { useInstantSetting, usePageWrites } from './useSettingWrite';
import { WriteBanner } from './WriteBanner';
import {
  accessSummary,
  bulkEnableToast,
  bulkGroupPlan,
  bulkGroupSentence,
  bulkGroupTitle,
  bulkGroupToast,
  groupsColumnText,
  hasStandInKey,
  STAND_IN_KEY_TEXT,
  groupsOf,
  groupSubtitle,
  mappedGroupsOf,
  normalizeRules,
  parseUsersQuery,
  ruleActionsText,
  ruleIndex,
  sameRules,
  sqliteUtc,
  startingAccessText,
  userSortValue,
  visibleUsers,
  withoutRule,
  withRule,
  type UserColumn,
} from './usersView';
import TruncatedName from '../components/TruncatedName';

interface PageProps {
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'users' });
const GROUPS_HREF = settingsHref({ page: 'groups' });
const userHref = (name: string) => settingsHref({ page: 'user', name });

/** The page states that are not the content: loading, a failed load. */
/** The status of a user in one word, coloured. */
function userStatus(u: IamUser) {
  return u.needs_new_secret ? (
    <StatusText tone="bad">Needs a new secret</StatusText>
  ) : hasStandInKey(u) ? (
    <StatusText tone="bad">Key signs nothing</StatusText>
  ) : u.enabled ? (
    <StatusText tone="ok">Enabled</StatusText>
  ) : (
    <StatusText tone="neutral">Disabled</StatusText>
  );
}

function LoadFailed({ error, onRetry, level }: { error: unknown; onRetry: () => void; level?: 1 | 2 }) {
  return (
    <Placeholder
      level={level}
      icon="warning"
      title="Users Cannot Be Loaded"
      description={failureSentence(error, 'The users did not load')}
      action={<Button variant="pill" onPress={onRetry}>Retry</Button>}
    />
  );
}

/** A write that failed: a toast with the reason, and Retry. */
function useFailed(onSessionExpired: () => void, onGone?: () => void) {
  const toast = useToast();
  const invalidate = useInvalidateIamLists();
  return (e: unknown, fallback: string, retry?: () => void) => {
    // A user that is gone leaves the list, and the page of that user.
    if (isGone(e)) {
      invalidate();
      if (isGoneEntity(e, 'user')) onGone?.();
    }
    if (isSessionExpired(e)) onSessionExpired();
    // A refusal, and a stale version, would come back the same: no Retry.
    else toast(failureToast(failureSentence(e, fallback), retry && mayRetry(e) ? { label: 'Retry', onAction: retry } : undefined));
  };
}

/** The keys a create or a rotation returned, to show one time. */
function keysOf(user: IamUser, extra: Omit<CreatedKeys, 'user' | 'accessKeyId' | 'secret'>): CreatedKeys {
  return { user: user.name, accessKeyId: user.access_key_id, secret: user.secret_access_key ?? '', ...extra };
}

const FIRST_USER_CREATED = 'You now sign in with an access key';

/** Settings › Users: a filtered, sorted table of the users; New User… is in the top bar. */
export function UsersList({ search, navigate, onSessionExpired, creating, onCreatingChange, selected = NO_SELECTION, onSelectedChange }: PageProps & {
  search: string;
  creating: boolean;
  onCreatingChange: (open: boolean) => void;
  /** The ids of the selected users: selection mode while not empty. */
  selected?: ReadonlySet<number>;
  onSelectedChange?: (next: Set<number>) => void;
}) {
  const toast = useToast();
  const copy = useCopy();
  const failed = useFailed(onSessionExpired);
  const failedText = useDialogFailure(onSessionExpired);
  const users = useUsers();
  const groups = useGroups();
  const canned = useCannedPolicies();
  const { iamMode, readOnly, loadError } = useIamMode(onSessionExpired);
  useSessionExpiredOn(users.error, onSessionExpired);
  const createUser = useCreateUser();
  const copyUser = useCloneUser();
  const invalidate = useInvalidateIamLists();
  const phone = useIsNarrow(BREAKPOINT.phone);
  const qc = useQueryClient();
  // Delete and Duplicate send the user the dialog holds; a refusal holds the stored user.
  const deleting = useHeldRow<IamUser>(laneFor(qc, 'user'));
  const userGoes = useDeleteUserWords(deleting.state?.held.row.id ?? null);
  const duplicating = useHeldRow<IamUser>(laneFor(qc, 'user'));
  // The keys of a copy: shown one time, in the dialog that follows the name.
  const [duplicated, setDuplicated] = useState<CreatedKeys | null>(null);
  const signedInKey = useSignedInKey();
  // A created user's row takes focus once it is in the table (the New User button stays the fallback).
  const [focusUser, setFocusUser] = useState<string | null>(null);
  const { q, sort } = parseUsersQuery(search);
  const all = useMemo(() => users.data ?? [], [users.data]);
  const isFirstUser = users.data !== undefined && all.length === 0;
  const bootstrapAccessKey = useAdminConfig({ enabled: isFirstUser }).data?.access_key_id ?? undefined;
  const groupList = groups.data ?? [];
  const rows = useMemo(() => visibleUsers(all, q, sort), [all, q, sort]);
  useEffect(() => {
    if (!focusUser || !rows.some((u) => u.name === focusUser)) return;
    document.querySelector<HTMLElement>(`a[href="${CSS.escape(userHref(focusUser))}"]`)?.focus();
    setFocusUser(null);
  }, [focusUser, rows]);

  const selecting = selected.size > 0;
  const canSelect = !readOnly && onSelectedChange !== undefined;
  const toggle = (id: number) => {
    const next = new Set(selected);
    if (!next.delete(id)) next.add(id);
    onSelectedChange?.(next);
  };
  const allSelected = rows.length > 0 && rows.every((u) => selected.has(u.id));

  const setQuery = (next: { q?: string; sort?: typeof sort }) =>
    navigate(withParams(LIST_HREF, { q: (next.q ?? q) || null, sort: userSortValue(next.sort ?? sort) || null }), { replace: true });

  // The Retry sends the same held row: it follows the writes of the page after the first press.
  const setEnabled = async (held: Laned<IamUser>, enabled: boolean) => {
    try {
      await switchRow(qc, 'user', held, { enabled });
      invalidate();
      toast({ title: `User ${held.row.name} ${enabled ? 'enabled' : 'disabled'}` });
    } catch (e) {
      failed(e, 'The proxy did not change the user', () => void setEnabled(held, enabled));
    }
  };

  const remove = async (h: Laned<IamUser>) => {
    const cascade = await userGoes.send((confirmed) => removeRow(qc, 'user', h, confirmed));
    await invalidate();
    toast({ title: `User ${h.row.name} deleted${cascade ? cascadeToast('user', cascade) : ''}` });
  };
  const gone = (message: string) => {
    invalidate();
    toast(failureToast(message));
  };

  const duplicate = (name: string) =>
    duplicating.press(
      async (h) => {
        const copy = await copyUser.mutateAsync({ user: h, name });
        // The result holds the secret: it leaves the mutation cache once the dialog has it.
        copyUser.reset();
        setDuplicated(keysOf(copy, { notes: [] }));
      },
      { gone, fail: (e) => failedText(e, 'The proxy did not duplicate the user', duplicating.close) },
    );

  const presets = userPresets(canned.data);
  const presetLabel = (perms: IamPermission[]) => presets.find((p) => sameRules(normalizeRules(p.permissions), perms))?.name ?? '';

  const create = async (req: Parameters<typeof createUser.mutateAsync>[0], group: IamGroup | undefined): Promise<CreatedKeys> => {
    const user = await createUser.mutateAsync(req);
    const notes = isFirstUser ? [FIRST_USER_CREATED] : [];
    // The access line names the group only when the user is in it.
    let joined = group;
    if (group) {
      try {
        await changeMembers(qc, group.id, { add: [user.id] }, 'add the user on its page');
      } catch (e) {
        joined = undefined;
        notes.push(`The user is not in ${group.name}: ${failureSentence(e, 'the proxy did not add it', 'Add it on the user page')}`);
      }
      invalidate();
    }
    return keysOf(user, { access: startingAccessText(joined, presetLabel(req.permissions)), notes, typed: req.secret_access_key !== undefined });
  };
  const columns: Column<IamUser, UserColumn | 'select' | 'access' | 'groups' | 'menu'>[] = [
    ...(canSelect
      ? [
          {
            id: 'select' as const,
            label: 'Select',
            control: true,
            header: (
              <Checkbox
                aria-label="Select all"
                isSelected={allSelected}
                isIndeterminate={selecting && !allSelected}
                onChange={() => onSelectedChange?.(allSelected ? new Set() : new Set(rows.map((u) => u.id)))}
              />
            ),
            render: (u: IamUser) => <Checkbox aria-label={`Select ${u.name}`} isSelected={selected.has(u.id)} onChange={() => toggle(u.id)} />,
          },
        ]
      : []),
    {
      id: 'name',
      label: 'Name',
      sortable: true,
      grow: true,
      render: (u) => {
        const text = <TruncatedName className="kit-mono" text={u.name} />;
        // While selecting, a press on the row selects it: the name is not a link.
        const name = selecting ? (
          <span className="next-name">{text}</span>
        ) : (
          <Link href={userHref(u.name)} className="next-name">
            {text}
          </Link>
        );
        // On a phone the access goes under the name: as a column it left the name no room.
        return phone ? (
          <span className="next-lines">
            {name}
            <span className="next-quiet kit-truncate" data-truncate="" title={showText(accessSummary(u, presets))}>{showText(accessSummary(u, presets))}</span>
            {userStatus(u)}
          </span>
        ) : name;
      },
    },
    ...(phone
      ? []
      : [
          { id: 'access' as const, label: 'Access', render: (u: IamUser) => <span className="next-quiet">{showText(accessSummary(u, presets))}</span> },
          { id: 'groups' as const, label: 'Groups', render: (u: IamUser) => <span className="next-quiet">{showText(groupsColumnText(u, groupList) || NO_VALUE)}</span> },
        ]),
    // On a phone the status goes under the name too: a third column left the name "D… …ak".
    ...(phone ? [] : [{ id: 'status' as const, label: 'Status', sortable: true, render: userStatus }]),
    {
      id: 'menu' as const,
      label: 'Actions',
      labelHidden: true,
      control: true,
      // Selecting must not move the columns: the cell keeps the button's size.
      render: (u: IamUser) => {
        if (selecting) return <MenuGap />;
        const sections: MenuEntry[][] = [
          [
            { id: 'copy', label: 'Copy Access Key ID', onAction: () => void copy(u.access_key_id, 'Access key ID copied') },
            ...(canSelect ? [{ id: 'select', label: 'Select', onAction: () => toggle(u.id) }] : []),
          ],
        ];
        if (!readOnly)
          sections.push([
            { id: 'duplicate', label: 'Duplicate User With Fresh Credentials…', onAction: () => duplicating.open(u, u.version) },
            { id: 'enable', label: u.enabled ? 'Disable' : 'Enable', onAction: () => void setEnabled(holdRow(qc, 'user', u), !u.enabled), disabledReason: u.enabled && isSignedInUser(signedInKey, u) ? OWN_USER_REASON.disable : undefined },
            { id: 'delete', label: 'Delete User…', onAction: () => deleting.open(u, u.version), disabledReason: isSignedInUser(signedInKey, u) ? OWN_USER_REASON.delete : undefined },
          ]);
        return <MenuButton label={`${u.name} Menu`} icon="more" sections={sections} />;
      },
    },
  ];

  let content;
  if (users.isLoading) content = <LoadingState label="Loading the users" />;
  else if (!users.data) content = <LoadFailed error={users.error} onRetry={() => void users.refetch()} />;
  else if (all.length === 0)
    content =
      iamMode === 'declarative' ? (
        <Placeholder icon="empty" title="No Users Declared" description="Add them under access.iam_users in the YAML configuration, and apply it" />
      ) : (
        <Placeholder
          icon="empty"
          title="No Users"
          description="A user has its own access keys and permissions. The first user switches sign-in from the admin password to access keys"
          action={readOnly ? undefined : <Button variant="pill" onPress={() => onCreatingChange(true)}>New User…</Button>}
        />
      );
  else
    content = (
      <>
        <FilterField label="Filter users" value={q} onChange={(v) => setQuery({ q: v })} />
        {rows.length === 0 ? (
          <Placeholder
            icon="search"
            title="No Users Match"
            description={`No name or access key ID contains “${q}”`}
            action={<Button onPress={() => setQuery({ q: '' })}>Clear Filter</Button>}
          />
        ) : (
          <>
            <DataTable
              label="Users"
              columns={columns}
              rows={rows}
              rowKey={(u) => String(u.id)}
              sort={sort}
              onSort={(next) => {
                if (next.column === 'name' || next.column === 'status') setQuery({ sort: next as typeof sort });
              }}
              rowProps={(u) => ({
                'data-selected': selected.has(u.id) || undefined,
                onClick: selecting
                  ? (e) => {
                      if (!(e.target as HTMLElement).closest('.kit-checkbox')) toggle(u.id);
                    }
                  : undefined,
              })}
            />
            <p className="next-caption next-caption--list">{listCount(rows.length, all.length, 'user')}</p>
          </>
        )}
      </>
    );

  return (
    <>
      <IamReadOnlyBanner subject="users" iamMode={iamMode} loadError={loadError} />
      <header className="next-pagehead">
        <div className="next-viewhead">
          <h1 className="next-title" tabIndex={-1}>Users</h1>
        </div>
        <p className="next-caption">{leafCaption('access/users')}</p>
        <IamSourceNote iamMode={iamMode} loadError={loadError} resource="users" />
      </header>
      <div className="next-stack">{content}</div>
      {creating && !readOnly && users.data && (
        <NewUserDialog
          users={all}
          groups={groupList}
          presets={presets}
          firstUser={isFirstUser ? { bootstrapAccessKey } : undefined}
          create={create}
          onClose={(created) => {
            // The create result holds the secret: it leaves the mutation cache with the dialog.
            createUser.reset();
            onCreatingChange(false);
            if (created) setFocusUser(created);
          }}
          onSessionExpired={onSessionExpired}
        />
      )}
      {duplicating.state && !readOnly && (
        <DuplicateDialog noun="user" source={duplicating.state.held.row.name} existing={all.map((u) => u.name)} onConfirm={duplicate} onCancel={duplicating.close} />
      )}
      {duplicated && (
        <SecretDialog
          title="User Duplicated"
          keys={duplicated}
          onClose={() => {
            setDuplicated(null);
            setFocusUser(duplicated.user);
          }}
        />
      )}
      <HeldDialog held={deleting} spec={userGoes.words} onAction={remove} options={{ gone, fail: (e) => failedText(e, 'The proxy did not delete the user', deleting.close) }} />
    </>
  );
}

const NO_SELECTION: ReadonlySet<number> = new Set();

/** The words of Delete User, from the user the dialog holds: its groups and sign-in links go with it (what the delete sends). */
function useDeleteUserWords(id: number | null) {
  const goes = useDeleteCascade('user', id);
  const words = (u: IamUser) => {
    const lines = goes.lines ?? ['The page is reading the groups and sign-in links of this user'];
    return {
      title: `Delete User ${u.name}?`,
      verb: 'Delete User',
      busy: 'Deleting…',
      target: { kind: 'User', name: u.name },
      destructive: true,
      body: <p>{['Its access keys stop working at once', ...lines, 'This cannot be undone'].join('. ')}</p>,
    };
  };
  return { words, send: goes.send };
}

/** The users the list shows for `search`, in its order: Select All selects these. */
function useShownUsers(search: string): IamUser[] {
  const users = useUsers();
  const { q, sort } = parseUsersQuery(search);
  return useMemo(() => visibleUsers(users.data ?? [], q, sort), [users.data, q, sort]);
}

/**
 * The top bar of selection mode: Cancel, the count, Select All. Esc ends the
 * mode; focus then goes back to what started it.
 */
export function UsersSelectionTopBar({ search, selected, onSelectedChange }: { search: string; selected: ReadonlySet<number>; onSelectedChange: (next: Set<number>) => void }) {
  const shown = useShownUsers(search);
  const allSelected = shown.length > 0 && shown.every((u) => selected.has(u.id));
  const clear = useRef(() => onSelectedChange(new Set()));
  clear.current = () => onSelectedChange(new Set());
  useEffect(() => {
    const opener = focusOpener();
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || document.querySelector('.kit-popover, .kit-scrim') !== null) return;
      e.preventDefault();
      e.stopPropagation();
      clear.current();
    };
    window.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      returnFocus(opener, () => {
        document.querySelector<HTMLElement>('#settings-main h1')?.focus();
        return true;
      });
    };
  }, []);
  return (
    <TopBar
      mode="selection"
      start={<Button variant="flat" onPress={() => clear.current()}>Cancel</Button>}
      center={<span className="kit-topbar__title" aria-live="polite">{selectedTitle(selected.size)}</span>}
      end={
        <Button variant="flat" onPress={() => onSelectedChange(allSelected ? new Set() : new Set(shown.map((u) => u.id)))}>
          {allSelected ? 'Select None' : 'Select All'}
        </Button>
      }
    />
  );
}

/** The action bar of selection mode: each action is one request for the whole selection. */
export function UsersSelectionBar({ selected, onSelectedChange, onSessionExpired }: { selected: ReadonlySet<number>; onSelectedChange: (next: Set<number>) => void; onSessionExpired: () => void }) {
  const toast = useToast();
  const users = useUsers();
  const groups = useGroups();
  const invalidate = useInvalidateIamLists();
  const qc = useQueryClient();
  const failedText = useDialogFailure(onSessionExpired);
  const failed = useFailed(onSessionExpired);
  const [adding, setAdding] = useState(false);
  const [switching, setSwitching] = useState(false);
  const chosen = (users.data ?? []).filter((u) => selected.has(u.id));
  const signedInKey = useSignedInKey();
  const ownChosen = chosen.some((u) => u.enabled && isSignedInUser(signedInKey, u));

  const setEnabled = async (rows: ReadonlyArray<Laned<IamUser>>, enabled: boolean, undoable: boolean) => {
    setSwitching(true);
    try {
      const { changed, held } = await switchUsers(qc, rows, enabled);
      invalidate();
      if (!undoable) return;
      onSelectedChange(new Set());
      // The Undo sends the rows the proxy answered, held at this write; with one missing it would be refused.
      const undo = held.filter((h) => changed.includes(h.row.id));
      if (undo.length < changed.length) {
        toast({ title: `${bulkEnableToast(changed.length, enabled)}. Undo is not available; reload the page` });
        return;
      }
      toast({ title: bulkEnableToast(changed.length, enabled), action: changed.length ? { label: 'Undo', undo: true, onAction: () => void setEnabled(undo, !enabled, false) } : undefined });
    } catch (e) {
      failed(e, enabled ? 'The proxy did not enable the users' : 'The proxy did not disable the users');
    } finally {
      setSwitching(false);
    }
  };

  const addAll = async (g: IamGroup): Promise<string | null> => {
    const plan = bulkGroupPlan(chosen, g);
    try {
      await changeMembers(qc, g.id, { add: chosen.map((u) => u.id) });
      invalidate();
      setAdding(false);
      onSelectedChange(new Set());
      toast({ title: bulkGroupToast(plan.joining.length, g) });
      return null;
    } catch (e) {
      return failedText(e, 'The proxy did not add the users to the group', () => setAdding(false));
    }
  };

  return (
    <>
      <ActionBar label="Actions for Selection">
        <Button isDisabled={(groups.data ?? []).length === 0} onPress={() => setAdding(true)}>Add to Group…</Button>
        <Button isDisabled={!chosen.some((u) => !u.enabled)} isPending={switching} onPress={() => void setEnabled(chosen.map((u) => holdRow(qc, 'user', u)), true, true)}>Enable</Button>
        <Button isDisabled={!chosen.some((u) => u.enabled) || ownChosen} reason={ownChosen ? OWN_USER_REASON.disable : null} isPending={switching} onPress={() => void setEnabled(chosen.map((u) => holdRow(qc, 'user', u)), false, true)}>Disable</Button>
      </ActionBar>
      {adding && (
        <AddToGroupDialog
          title={bulkGroupTitle(chosen.length)}
          groups={groups.data ?? []}
          users={users.data ?? []}
          note={(g) => {
            const plan = bulkGroupPlan(chosen, g);
            return { text: bulkGroupSentence(plan, g), blocked: plan.joining.length === 0 };
          }}
          onCancel={() => setAdding(false)}
          onAdd={addAll}
        />
      )}
    </>
  );
}

// The rule as it was when its dialog opened (null: a new rule).
type RuleEdit = { edit: EditBase<IamPermission, RowRead | null> | null } | null;

/** Settings › Users › one user: Account, Permissions, Groups, Delete. */
export function UserDetail({ name, navigate, onSessionExpired }: PageProps & { name: string }) {
  const toast = useToast();
  const copy = useCopy();
  const qc = useQueryClient();
  // A deleted user: its page goes back to the list.
  const leave = () => navigate(LIST_HREF, { replace: true });
  const failed = useFailed(onSessionExpired, leave);
  const failedText = useDialogFailure(onSessionExpired);
  const users = useUsers();
  const groups = useGroups();
  const links = useExternalIdentities({
    enabled: (users.data ?? []).some((u) => u.name === name && u.auth_source === 'external'),
  });
  const { iamMode, readOnly, loadError } = useIamMode(onSessionExpired);
  useSessionExpiredOn(users.error, onSessionExpired);
  const invalidate = useInvalidateIamLists();
  const [hiddenGroups, setHiddenGroups] = useState<Set<number>>(() => new Set());
  const ruleDialog = useRowDialog<NonNullable<RuleEdit>>();
  const ruleEdit = ruleDialog.state;
  const editedRule = ruleEdit?.edit ?? null;
  const [adding, setAdding] = useState(false);
  const [rotating, setRotating] = useState<'confirm' | (CreatedKeys & { newId: boolean }) | null>(null);
  const deleting = useHeldRow<IamUser>(laneFor(qc, 'user'));
  const userGoes = useDeleteUserWords(deleting.state?.held.row.id ?? null);
  const signedInKey = useSignedInKey();
  const groupNote = useId();
  const page = usePageWrites(onSessionExpired, () => {
    invalidate();
    leave();
  });
  const found = users.data?.find((u) => u.name === name);
  // Held where this render reads it: a Retry of the switch sends this render's held row.
  const foundHeld = found ? holdRow(qc, 'user', found) : null;
  const refresh = () => qc.invalidateQueries({ queryKey: qk.users.list() });
  // Applies at once; a refusal puts the switch back.
  const enabled = useInstantSetting(
    found?.enabled ?? false,
    page,
    async (on) => {
      if (!foundHeld) return null;
      await switchRow(qc, 'user', foundHeld, { enabled: on });
      await refresh();
    },
    'The proxy did not change the user',
  );

  if (users.isLoading) return <LoadingState label="Loading the user" heading={name} />;
  if (!users.data) return <LoadFailed level={1} error={users.error} onRetry={() => void users.refetch()} />;
  const user = found;
  if (!user) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title={`No User Named “${name}”`}
        description="It does not exist, or it was deleted"
        action={<Link className="kit-btn kit-btn--pill" href={LIST_HREF}>Show All Users</Link>}
      />
    );
  }
  const own = isSignedInUser(signedInKey, user);
  const groupList = groups.data ?? [];
  const member = groupsOf(user, groupList).filter((g) => !hiddenGroups.has(g.id));
  const others = groupList.filter((g) => !member.some((m) => m.id === g.id));
  const mapped = mappedGroupsOf(user, groupList);

  // `held` is the user whose rules `perms` was made from.
  const saveRules = async (perms: IamPermission[], held: Laned<IamUser>) => {
    try {
      await saveUser(qc, held, { permissions: perms });
    } catch (e) {
      if (isStaleVersion(e)) void refresh();
      throw e;
    }
    await refresh();
  };

  const ruleWrite: RowWrite<IamPermission, RowRead | null> = {
    target: permissionsTarget(qc, 'user', user.id),
    noun: 'rule',
    changed: 'It changed in another tab or by another admin, so nothing was saved',
    write: (cur, base, merged) => withRule(cur, base.index, merged),
  };

  // Undo is the inverse write, and only while the rules are still the ones the removal left.
  const restoreRules = async (before: IamPermission[], after: IamPermission[]) => {
    try {
      const now = (await qc.fetchQuery({ queryKey: qk.users.list(), queryFn: getUsers })).find((u) => u.id === user.id);
      if (!now || !sameRules(now.permissions, after)) {
        toast({ title: 'The rules changed since the removal, so nothing was restored' });
        return;
      }
      await saveRules(before, holdRow(qc, 'user', now));
      toast({ title: 'Permission rule restored' });
    } catch (e) {
      failed(e, 'The proxy did not restore the rule');
    }
  };

  // The Retry sends the user held at the first press: it follows the writes of the page after it.
  const removeRule = async (held: IamPermission, from: Laned<IamUser> = holdRow(qc, 'user', user), dialogEdit?: EditBase<IamPermission, RowRead | null>) => {
    ruleDialog.close();
    // The rule that the dialog opened on is gone from the stored rules: the toast names the removal, and the rules are read again.
    const removedBy = async () => {
      const text = dialogEdit ? removedSentence(dialogEdit, await ruleWrite.target.load().catch(() => undefined), ruleWrite.noun) : null;
      if (text) toast(failureToast(text));
      if (text) void refresh();
      return text !== null;
    };
    const index = ruleIndex(from.row.permissions, held);
    if (index === -1) {
      if (!(await removedBy())) toast({ title: 'The rule changed or was removed since the dialog opened, so nothing was removed' });
      return;
    }
    const before = normalizeRules(from.row.permissions);
    const after = withoutRule(from.row.permissions, index);
    try {
      await saveRules(after, from);
      toast({ title: 'Permission rule removed', action: { label: 'Undo', undo: true, onAction: () => void restoreRules(before, after) } });
    } catch (e) {
      if (isStaleVersion(e) && (await removedBy())) return;
      failed(e, 'The proxy did not remove the rule', () => void removeRule(held, from));
    }
  };

  // From the dialog (it stays open with a refusal) and from an Undo (a refusal is a notice).
  const addToGroup = async (g: IamGroup, inDialog = false): Promise<string | null> => {
    try {
      await changeMembers(qc, g.id, { add: [user.id] });
      setAdding(false);
      invalidate();
      toast({ title: `${user.name} added to ${g.name}` });
      return null;
    } catch (e) {
      if (inDialog) return failedText(e, 'The proxy did not add the user to the group', (gone) => {
        setAdding(false);
        if (isGoneEntity(gone, 'user')) leave();
      });
      failed(e, 'The proxy did not add the user to the group', () => void addToGroup(g));
      return null;
    }
  };

  // Applies at once (the row goes); a refusal brings the row back. Undo adds the membership again.
  const removeFromGroup = async (g: IamGroup) => {
    setHiddenGroups((s) => new Set(s).add(g.id));
    const show = () =>
      setHiddenGroups((s) => {
        const next = new Set(s);
        next.delete(g.id);
        return next;
      });
    try {
      await changeMembers(qc, g.id, { remove: [user.id] });
      await Promise.all([refresh(), qc.invalidateQueries({ queryKey: qk.groups.list() })]);
      show();
      toast({ title: `${user.name} removed from ${g.name}`, action: { label: 'Undo', undo: true, onAction: () => void addToGroup(g) } });
    } catch (e) {
      show();
      failed(e, 'The proxy did not remove the user from the group', () => void removeFromGroup(g));
    }
  };

  const rotate = async (): Promise<string | null> => {
    try {
      const rotated = await saveUser(qc, holdRow(qc, 'user', user), { secret_access_key: generateSecret() });
      // The key this browser signs with: sign with the new secret (as the classic form does).
      if (rotated.secret_access_key && getCredentials().accessKeyId === user.access_key_id) setCredentials(rotated.access_key_id, rotated.secret_access_key);
      await refresh();
      const newId = rotated.access_key_id !== user.access_key_id;
      setRotating({ ...keysOf(rotated, { notes: newId ? ['The access key ID is new too', 'The old keys no longer work'] : ['The old secret key no longer works'] }), newId });
      return null;
    } catch (e) {
      if (isStaleVersion(e)) void refresh();
      return failedText(e, 'The proxy did not rotate the secret key', () => (setRotating(null), leave()));
    }
  };

  const remove = async (h: Laned<IamUser>) => {
    const cascade = await userGoes.send((confirmed) => removeRow(qc, 'user', h, confirmed));
    await invalidate();
    // Back must not land on the page of a deleted user.
    navigate(LIST_HREF, { replace: true });
    toast({ title: `User ${h.row.name} deleted${cascade ? cascadeToast('user', cascade) : ''}` });
  };

  const created = sqliteUtc(user.created_at);
  const standIn = hasStandInKey(user);
  return (
    <>
      <IamReadOnlyBanner subject="users" iamMode={iamMode} loadError={loadError} />
      <WriteBanner page={page} />
      <header className="next-pagehead">
        <PathBar crumbs={[{ label: 'Users', href: LIST_HREF }, { label: user.name, href: userHref(user.name) }]} />
        <div className="next-viewhead">
          <h1 className="next-title kit-mono" tabIndex={-1}>{showText(user.name)}</h1>
        </div>
        <p className="next-caption">
          <>Created <RelativeTime at={created} /></>
          {user.auth_source === 'external' ? ' · Signs in with an external provider' : ''}
          {links.data && linklessUserIds([user], links.data).size > 0 && <span title={NO_LINK_TITLE}> · No sign-in link</span>}
        </p>
      </header>

      <BoxedGroup level={2} title="Account" caption={standIn ? <StatusText tone="bad">{STAND_IN_KEY_TEXT}</StatusText> : undefined}>
        <SwitchRow
          title="Enabled"
          subtitle={own && enabled.value ? OWN_USER_REASON.disable : 'A disabled user keeps its keys, and all its requests are denied'}
          isSelected={enabled.value}
          isDisabled={readOnly || (own && enabled.value)}
          isPending={enabled.isPending}
          onChange={(on) => void enabled.set(on)}
          status={enabled.status}
        />
        <PropertyRow
          label="Access Key ID"
          mono
          value={user.access_key_id}
          action={<IconButton label="Copy Access Key ID" icon="copy" onPress={() => void copy(user.access_key_id, 'Access key ID copied')} />}
        />
        {!readOnly && <ActionRow label="Rotate Secret Key…" onPress={() => setRotating('confirm')} />}
      </BoxedGroup>

      <BoxedGroup level={2} title="Permissions" caption={user.permissions.some((p) => p.effect === 'Deny') ? 'A deny rule wins over an allow rule' : undefined}>
        {user.permissions.length === 0 && <EmptyRow>No rules of its own</EmptyRow>}
        {user.permissions.map((p, i) => {
          const deny = p.effect === 'Deny';
          const where = p.resources.join(', ');
          return (
            <ButtonRow
              key={`${i}-${where}`}
              leading={<Badge tone={deny ? 'bad' : 'ok'}>{deny ? 'Deny' : 'Allow'}</Badge>}
              title={<span className="kit-mono">{where}</span>}
              subtitle={ruleActionsText(p)}
              onPress={() => ruleDialog.open({ edit: openRow(permissionsRead(qc, 'user', user), bySlot(i), {}) })}
              isDisabled={readOnly}
            />
          );
        })}
        {!readOnly && <ActionRow icon="add" label="Add Permission Rule…" onPress={() => ruleDialog.open({ edit: null })} />}
      </BoxedGroup>

      <BoxedGroup
        level={2}
        title="Groups"
        captionId={groupNote}
        caption={
          readOnly || others.length > 0 ? undefined : groupList.length === 0 ? (
            <>
              There are no groups. Create one on the <Link className="kit-link" href={GROUPS_HREF}>Groups page</Link>
            </>
          ) : (
            'The user is in every group'
          )
        }
      >
        {member.length === 0 && mapped.length === 0 && <EmptyRow>Not in a group</EmptyRow>}
        {member.map((g) => (
          <PropertyRow
            key={g.id}
            label={g.name}
            below={groupSubtitle(g, users.data ?? [])}
            action={readOnly ? undefined : <IconButton label={`Remove From ${g.name}`} icon="dash" onPress={() => void removeFromGroup(g)} />}
          />
        ))}
        {mapped.map((g) => (
          <PropertyRow key={`rule-${g.id}`} label={g.name} below={`${groupSubtitle(g, users.data ?? [])} · From a mapping rule`} />
        ))}
        {!readOnly && (
          <ActionRow icon="add" label="Add to Group…" onPress={() => setAdding(true)} isDisabled={others.length === 0} describedBy={others.length === 0 ? groupNote : undefined} />
        )}
      </BoxedGroup>

      <EffectiveAccess user={user} groups={groupList} onSessionExpired={onSessionExpired} />

      {!readOnly && (
        <BoxedGroup level={2}>
          <ActionRow label="Delete User…" destructive onPress={() => deleting.open(user, user.version)} isDisabled={own} reason={own ? OWN_USER_REASON.delete : undefined} />
        </BoxedGroup>
      )}

      {ruleEdit && (
        <PermissionRuleDialog
          subject={user.name}
          edit={ruleEdit.edit}
          onCancel={ruleDialog.close}
          onSessionExpired={onSessionExpired}
          onRemove={editedRule ? () => void removeRule(editedRule.origin.row, undefined, editedRule) : undefined}
          save={async (rule, ticks) => {
            const ed = ruleEdit.edit;
            const claim = ruleDialog.claim();
            if (ed) await saveRow(ruleWrite, ed, rule, ticks, (edit) => claim.set({ edit }));
            else {
              try {
                await saveRules(withRule(user.permissions, null, rule), holdRow(qc, 'user', user));
              } catch (e) {
                // The page read the user again; the next press adds the rule to the current rules.
                if (isStaleVersion(e)) throw new Error(`The rules of ${user.name} changed in another tab or by another admin, so nothing was saved. Press Add Rule again to save it with the current rules`, { cause: e });
                throw e;
              }
            }
            if (ed) await refresh();
            claim.close();
            toast({ title: ed ? 'Permission rule saved' : 'Permission rule added' });
          }}
          reread={async (draft) => {
            const ed = ruleEdit.edit;
            const claim = ruleDialog.claim();
            return ed ? readRowAgain(ruleWrite, ed, draft, (edit) => claim.set({ edit })) : null;
          }}
        />
      )}
      {adding && (
        <AddToGroupDialog
          title={`Add ${user.name} to a Group`}
          groups={others}
          users={users.data ?? []}
          note={() => ({ text: 'The user gets the rules of the group at once' })}
          onCancel={() => setAdding(false)}
          onAdd={(g) => addToGroup(g, true)}
        />
      )}
      <Dialog
        isOpen={rotating === 'confirm'}
        title={`Rotate Secret Key of ${user.name}?`}
        actionLabel="Rotate Secret Key"
        busyLabel="Rotating…"
        destructive
        target={{ kind: 'User', name: user.name }}
        onCancel={() => setRotating(null)}
        onAction={rotate}
      >
        <p>
          {standIn
            ? 'The user gets a new access key ID and a new secret key, because its current key signs nothing. Clients need both, which show one time'
            : 'The current secret key stops working at once. The access key ID stays. Clients that use it need the new secret key, which shows one time'}
        </p>
      </Dialog>
      {rotating !== null && typeof rotating === 'object' && (
        <SecretDialog title={rotating.newId ? 'Keys Rotated' : 'Secret Key Rotated'} keys={rotating} onClose={() => setRotating(null)} />
      )}
      <HeldDialog
        held={deleting}
        spec={userGoes.words}
        onAction={remove}
        options={{ gone: (message) => (invalidate(), leave(), toast(failureToast(message))), fail: (e) => failedText(e, 'The proxy did not delete the user', () => (deleting.close(), leave())) }}
      />
    </>
  );
}
