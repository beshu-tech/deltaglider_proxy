import { useState, useEffect, useMemo, useCallback, useId } from 'react';
import { showText } from '../displayText';
import { Button, Typography, Input, Divider, Checkbox } from 'antd';
import { message } from '../toast';
import { TeamOutlined, CopyOutlined } from '@ant-design/icons';
import { isStaleVersion, memberDelta, type IamGroup, type IamUser } from '../adminApi';
import { useIamMode } from '../queries/config';
import CloneNameModal from './CloneNameModal';
import { useHeldRow } from '../next/useHeldRow';
import { useQueryClient } from '@tanstack/react-query';
import { laneFor } from '../queries/rowWrites';
import { useGroups, useCreateGroup, useUpdateGroup, useDeleteGroup, useCloneGroup } from '../queries/groups';
import { useUsers } from '../queries/users';
import { useCardStyles } from './shared-styles';
import { useFormReload } from '../hooks/useFormReload';
import { qk } from '../queries/keys';
import StaleRowAlert from './StaleRowAlert';
import { useStaleRow } from './useStaleRow';
import FormField from './FormField';
import { EmptyState } from './StatePlaceholders';
import TruncatedName from './TruncatedName';
import { useColors } from '../ThemeContext';
import PermissionEditor from './PermissionEditor';
import { permissionsToRows, rowsToPermissions, freshPermissionRowId, type PermissionRow } from './permissionRows';
import { groupPermissionSummary, filterItems } from '../masterDetailFilter';
import MasterDetailPanel from './MasterDetailPanel';
import IamSourceBanner from './IamSourceBanner';
import HeldRowsNote from './HeldRowsNote';
import { ApiError, isSessionExpired } from '../errorHandling';
import { goneText, isGone } from '../adminFailure';
import { plainError, type PlainError } from '../plainError';
import PlainErrorAlert from './PlainErrorAlert';
import { focusFirstInvalid } from '../kit/focus';
import { IAM_NAME_HELP, iamNameError, serverNameErrorText } from '../userName';
import { useFieldValidation } from '../validation';
import { useNavigation } from '../NavigationContext';
import { buildViewUrl, parseAdminQuery } from '../urlState';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { IAM_DIRTY_KEYS, confirmDiscardEdits, useDirtyFlag, useFormBaseline } from '../useDirtyFlag';
import { useApplyHandler } from '../useDirtySection';
import { confirmDialog } from '../confirmDialog';
import { deleteGroupText } from '../next/groupsView';
import { memberCount } from '../next/usersView';
import { confirmCascade, type Confirmed } from '../queries/rowWrites';
import { numericCompare, quantity as plural } from '../utils';
import IconButton from './IconButton';

const { Text, Title } = Typography;

interface GroupsPanelProps {
  onSessionExpired?: () => void;
  onSavingChange?: (saving: boolean) => void;
  initialGroupId?: number | null;
  onGroupSelected?: () => void;
  /** Raw query string (with leading `?`) for the ?group=<id> deep-link. */
  search?: string;
}

export default function GroupsPanel({ onSessionExpired, onSavingChange, initialGroupId, onGroupSelected, search }: GroupsPanelProps) {
  const colors = useColors();
  const qc = useQueryClient();
  const { navigate } = useNavigation();
  // URL deep-link: ?group=<id> pre-selects a group on direct load and is kept
  // in sync on every selection change (replace, not push, to avoid history
  // spam). The local filter textbox is a separate piece of state.
  const queryParams = useMemo(() => parseAdminQuery(search ?? ''), [search]);
  const urlGroupId = queryParams.group && !Number.isNaN(Number(queryParams.group)) ? Number(queryParams.group) : null;
  const [selectedId, setSelectedId] = useState<number | null>(urlGroupId ?? initialGroupId ?? null);
  const [creating, setCreating] = useState(false);
  const [filterText, setFilterText] = useState('');

  // IAM mode for the source-of-truth banner (cached react-query read).
  const { iamMode, readOnly, loadError: iamLoadError } = useIamMode(onSessionExpired);
  // Declarative IAM: YAML owns group state; admin-API mutations 403. Render
  // read-only (no New / clone / delete / save) — same as UsersPanel.
  // An unknown mode (config still loading, or failed) is read-only too.

  // Groups + users are read from the shared query cache; the form's mutations
  // (create/update/delete/clone + membership add/remove) invalidate these keys
  // on success.
  const groupsQuery = useGroups();
  const usersQuery = useUsers();
  // Memoize so the `?? []` fallback doesn't hand a fresh array identity to the
  // selection effect's dep list on every render (which would re-run it needlessly).
  const groups = useMemo(() => groupsQuery.data ?? [], [groupsQuery.data]);
  const users = useMemo(() => usersQuery.data ?? [], [usersQuery.data]);
  const loading = groupsQuery.isLoading || usersQuery.isLoading;
  const rawError = groupsQuery.error ?? usersQuery.error;
  // An expired session goes to sign-in; it is not an error state here.
  const error = rawError && !isSessionExpired(rawError) ? rawError : null;
  /** Both lists loaded, without error: only then may the page say "no groups". */
  const loaded = !loading && !error && groupsQuery.data !== undefined;

  // Bubble a 401 up so the login screen can take over. Must run as an effect,
  // not in the render body: react-query keeps `error` populated across renders,
  // so a render-phase navigate would fire a setState during render.
  useSessionExpiredOn(rawError, onSessionExpired);

  // Navigate to a specific group when coming from UserForm. Only act once the
  // requested group is actually present in the loaded list — checking
  // groups.length alone would fire before the target row exists (and could
  // select a stale id). find() uses strict === so prop-reference churn alone
  // can't re-trigger a no-op selection.
  useEffect(() => {
    if (initialGroupId == null) return;
    const group = groups.find(g => g.id === initialGroupId);
    if (!group) return;
    setSelectedId(group.id);
    setCreating(false);
    onGroupSelected?.();
  }, [initialGroupId, groups, onGroupSelected]);

  // URL → state: when the query string changes (direct load, Back/Forward,
  // or a programmatic navigateToGroup that wrote ?group=), re-select that
  // group. Only acts when a ?group= param is present so local-only state
  // (e.g. the unsaved "creating" form) isn't clobbered by a param-less URL.
  useEffect(() => {
    if (urlGroupId == null) return;
    setSelectedId(urlGroupId);
    setCreating(false);
  }, [urlGroupId]);

  // Mutations used directly by the panel (the form gets its own). Each
  // invalidates qk.groups.list() (+ users) so the list refreshes automatically.
  const form = useFormReload(qk.groups.list());
  const cloneMutation = useCloneGroup();

  const selectedGroup = groups.find(g => g.id === selectedId) ?? null;
  const filtered = [...filterItems(groups, filterText, g => [g.name])].sort((a, b) => numericCompare(a.name, b.name));

  // Write ?group=<id> (or strip it) into the URL bar on every selection
  // change. `replace: true` swaps the current entry instead of pushing, so
  // row clicks don't spam browser history — Back still leaves the admin
  // section entirely, which is the desired behaviour.
  const writeSelectionUrl = useCallback(
    (id: number | null) => {
      const query = id != null ? { group: String(id) } : undefined;
      navigate(buildViewUrl('admin', 'access/groups', query), { replace: true });
    },
    [navigate],
  );

  const handleSelect = async (group: IamGroup) => {
    if (group.id === selectedId && !creating) return;
    if (!(await confirmDiscardEdits(IAM_DIRTY_KEYS.groups))) return;
    setCreating(false);
    setSelectedId(group.id);
    writeSelectionUrl(group.id);
  };

  const handleCreate = async () => {
    if (!(await confirmDiscardEdits(IAM_DIRTY_KEYS.groups))) return;
    setSelectedId(null);
    setCreating(true);
    writeSelectionUrl(null);
  };

  /**
   * Wave 11 fix (UX-1):
   * After a successful create, flip out of "creating" mode so the form
   * doesn't keep its stale fields visible. If the caller supplies the
   * new group's id, select it so the operator immediately lands on the
   * Edit view for the thing they just made. That pattern matches the
   * UsersPanel post-create flow.
   */
  // Mutations invalidate qk.groups.list() on success, so the list refetches
  // automatically — these handlers only manage local selection state.
  const handleSaved = (createdId?: number) => {
    if (creating) {
      setCreating(false);
      if (createdId !== undefined) {
        setSelectedId(createdId);
        writeSelectionUrl(createdId);
      }
    }
  };

  const handleDeleted = () => {
    setSelectedId(null);
    setCreating(false);
    writeSelectionUrl(null);
  };

  // The group the dialog holds: each press sends its version; a refusal holds the stored group.
  const cloning = useHeldRow<IamGroup>(laneFor(qc, 'group'));
  const askClone = async (group: IamGroup) => {
    if (await confirmDiscardEdits(IAM_DIRTY_KEYS.groups)) cloning.open(group, group.version);
  };
  // null when the copy was made; else the refusal line, which the open dialog shows with the typed name.
  const handleClone = async (name: string, copyMembers: boolean): Promise<string | null> => {
    onSavingChange?.(true);
    try {
      return await cloning.press(
        async (held) => {
          const cloned = await cloneMutation.mutateAsync({ group: held, name, copyMembers });
          // The clone becomes the selection, which unmounts the open form.
          setCreating(false);
          setSelectedId(cloned.id);
          writeSelectionUrl(cloned.id);
        },
        { gone: (text) => void message.error(text), fail: (err) => plainError(err, 'The proxy could not duplicate the group.').text },
      );
    } finally {
      onSavingChange?.(false);
    }
  };

  const detail = creating ? (
    <GroupForm
      key="new"
      group={null}
      users={users}
      onSaved={handleSaved}
      onCancel={() => { void confirmDiscardEdits(IAM_DIRTY_KEYS.groups).then((ok) => { if (ok) setCreating(false); }); }}
      onSavingChange={onSavingChange}
    />
  ) : selectedGroup ? (
    <GroupForm
      key={`${selectedGroup.id}:${form.round}`}
      onReload={() => void form.reload()}
      group={selectedGroup}
      users={users}
      readOnly={readOnly}
      onSaved={handleSaved}
      onDeleted={handleDeleted}
      onSavingChange={onSavingChange}
    />
  ) : (
    <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', height: '100%' }}>
      {!loaded ? null : groups.length === 0 ? (
        <EmptyState
          icon={<TeamOutlined />}
          title={iamMode === 'declarative' ? 'No groups declared' : 'Create the first group'}
          hint={iamMode === 'declarative'
            ? 'Your YAML config has no groups. Add them under access.iam_groups and apply.'
            : 'Click New group at the top right. Users inherit every permission of their groups.'}
        />
      ) : (
        <Text type="secondary" style={{ fontSize: 14 }}>
          {readOnly ? 'Select a group to view' : 'Select a group to edit, or create a new one'}
        </Text>
      )}
    </div>
  );

  return (
    <>
    <MasterDetailPanel<IamGroup>
      // IAM source-of-truth banner — same explainer as UsersPanel.
      banner={
        <>
          <IamSourceBanner iamMode={iamMode} loadError={iamLoadError} resource="groups" />
          <HeldRowsNote onSessionExpired={onSessionExpired} />
        </>
      }
      title="Groups"
      searchPlaceholder="Search groups..."
      items={filtered}
      getId={group => group.id}
      isSelected={group => group.id === selectedId && !creating}
      onSelect={handleSelect}
      rowPadding="10px 16px"
      onCreate={handleCreate}
      readOnly={readOnly}
      search={filterText}
      onSearchChange={setFilterText}
      loading={loading}
      error={error}
      onRetry={() => { void groupsQuery.refetch(); void usersQuery.refetch(); }}
      // ONE empty state: with no groups the detail pane explains, so the
      // list stays blank. It speaks only when the search hides every group.
      listEmptyState={groups.length > 0 ? (
        <EmptyState compact title="No groups match the search" hint="Clear the search to see every group." />
      ) : undefined}
      renderRowBody={group => (
        <>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <TeamOutlined style={{ color: colors.TEXT_MUTED, flexShrink: 0 }} />
            <div style={{ flex: 1, minWidth: 0 }}>
              <TruncatedName text={group.name} style={{ fontSize: 13, fontWeight: 600, color: colors.TEXT_PRIMARY }} />
            </div>
          </div>
          <div style={{ marginLeft: 24, marginTop: 2 }}>
            <Text type="secondary" style={{ fontSize: 11 }}>
              {plural(memberCount(group, users), 'member')}
              {' · '}
              {groupPermissionSummary(group)}
            </Text>
          </div>
        </>
      )}
      renderRowActions={readOnly ? undefined : group => (
        <IconButton
          type="text"
          size="small"
          icon={<CopyOutlined />}
          label={`Duplicate group ${group.name}`}
          onClick={() => void askClone(group)}
          className="dg-hover-reveal"
          style={{ padding: '2px 4px', minWidth: 0 }}
        />
      )}
      detailOpen={creating || selectedGroup !== null}
      detail={detail}
    />
    {cloning.state && (
      <CloneNameModal
        noun="group"
        source={cloning.state.held.row.name}
        existing={groups.map((g) => g.name)}
        members={cloning.state.held.row.member_ids.length}
        onConfirm={handleClone}
        onCancel={cloning.close}
      />
    )}
    </>
  );
}

// === Group Edit Form ===

interface GroupFormProps {
  group: IamGroup | null;
  users: IamUser[];
  /** Declarative IAM: disable all inputs, hide the Save/Delete row. */
  readOnly?: boolean;
  /** Invoked on successful save. The `createdId` is supplied only on
   *  create (not edit) so the parent can select the new row. */
  onSaved: (createdId?: number) => void;
  onDeleted?: () => void;
  onCancel?: () => void;
  onSavingChange?: (saving: boolean) => void;
  /** Mounts the form again with the stored group (after a refused stale save). */
  onReload?: () => void;
}

function GroupForm({ group, users, readOnly = false, onSaved, onDeleted, onCancel, onSavingChange, onReload }: GroupFormProps) {
  const uid = useId();
  const isEdit = group !== null;
  const { inputRadius } = useCardStyles();

  // Mutations close the cache loop: each invalidates qk.groups.list() (+ users)
  // on success, so the panel list refreshes without a manual reload callback.
  const createGroupMutation = useCreateGroup();
  const updateGroupMutation = useUpdateGroup();
  const deleteGroupMutation = useDeleteGroup();
  const qc = useQueryClient();
  // Initialize from `group` once. The edit form is remounted with
  // `key={selectedGroup.id}` (see render site), and the create form mounts
  // fresh — so a keyed remount resets all state from these initializers. No
  // prop→state sync effect needed (it was a redundant mirror of the prop).
  const [name, setName] = useState(() => group?.name ?? '');
  const [description, setDescription] = useState(() => group?.description ?? '');
  const [permissions, setPermissions] = useState<PermissionRow[]>(() =>
    // Seed the initial empty row WITH a `_uiId` so PermissionEditor receives an
    // id-bearing row and its adoption effect no-ops (match the fresh-row shape
    // its Add button emits).
    group ? permissionsToRows(group.permissions) : [{ _uiId: freshPermissionRowId(), effect: 'Allow', actions: [], resources: [] }],
  );
  const staleRow = useStaleRow('group', group);
  // The version the fields came from: a list refetch must not move it under the edit.
  const [version, setVersion] = useState(() => group?.version ?? '');
  // The members as the form read them: a save sends the change against this
  // set, never the whole list (see memberDelta).
  const [startMemberIds, setStartMemberIds] = useState<number[]>(() => group?.member_ids ?? []);
  const [memberIds, setMemberIds] = useState<Set<number>>(() => new Set(startMemberIds));
  const [saving, setSavingState] = useState(false);
  const [deleting, setDeletingState] = useState(false);
  const [error, setError] = useState<PlainError | null>(null);
  // The name error shows on blur or after the first submit, then follows
  // each keystroke (UX harvest D46: it was submit-only, unlike users).
  // The rule is THE IAM name rule (the same as for users, and the server's).
  // A name that is not changed stays valid: a group from declarative YAML or
  // from before the rule keeps its name (the server accepts it unchanged).
  const form = useFieldValidation();
  const [serverNameError, setServerNameError] = useState<string | null>(null);
  const nameField = form.text(
    'name',
    name,
    (t) => { setName(t); setServerNameError(null); },
    (t) => (!isEdit || t.trim() !== group.name ? iamNameError(t.trim()) : null),
  );
  const nameError = nameField.error ?? serverNameError ?? undefined;

  const setSaving = (v: boolean) => { setSavingState(v); onSavingChange?.(v); };
  const setDeleting = (v: boolean) => { setDeletingState(v); onSavingChange?.(v); };

  // Unsaved-edit tracking on the wire shape (see UserForm).
  const { isDirty, markClean } = useFormBaseline({
    name, description, permissions: rowsToPermissions(permissions), memberIds: [...memberIds].sort((a, b) => a - b),
  });
  useDirtyFlag(IAM_DIRTY_KEYS.groups, isDirty && !readOnly);

  const handleSave = async () => {
    if (deleting || !form.submit()) return;
    setSaving(true);
    setError(null);
    setServerNameError(null);
    try {
      if (isEdit) {
        // ONE request for the whole edit, the member changes included: the
        // server applies them in the same transaction, so a refusal of any
        // part applies none. Only the members the admin toggled go: other
        // writers (another admin, a peer node, an OIDC login) may have
        // changed the rest since the form opened.
        const saved = await updateGroupMutation.mutateAsync({
          row: { id: group.id, version },
          patch: {
            name: name.trim(),
            description: description.trim(),
            permissions: rowsToPermissions(permissions),
            ...memberDelta(startMemberIds, memberIds),
          },
        });
        setVersion(saved.version);
        staleRow.saved(saved);
        // The next save sends its member change against what this one stored.
        setStartMemberIds([...memberIds]);
        markClean();
        message.success(`Group "${name.trim()}" saved`);
      } else {
        const created = await createGroupMutation.mutateAsync({
          name: name.trim(),
          description: description.trim(),
          permissions: rowsToPermissions(permissions),
          member_ids: [...memberIds],
        });
        // The group exists now: leave Create mode at once, so a fix of a
        // missing member edits this group instead of re-creating it (which
        // hits the UNIQUE name constraint).
        onSaved(created.id);
        message.success(`Group "${created.name}" created`);
        // The create adds the members in the same request and leaves out a user it does not know.
        const failed = [...memberIds].filter((uid) => !created.member_ids.includes(uid)).map((uid) => users.find(u => u.id === uid)?.name ?? `user #${uid}`);
        if (failed.length > 0) {
          message.warning(`Group created, but adding these members failed: ${failed.join(', ')}. Add them again in the group's edit view.`);
        }
        return;
      }
      onSaved();
    } catch (e) {
      // The server's name refusal (400 rule, 409 exists) belongs on the field.
      const fieldError = e instanceof ApiError ? serverNameErrorText('group', e.status, e.detail ?? '') : null;
      if (isGone(e)) {
        // The group left the list: the form closes, so the sentence goes where it stays.
        message.error(goneText('group'));
        onDeleted?.();
      } else if (isStaleVersion(e)) staleRow.refuse();
      else if (fieldError) {
        setServerNameError(fieldError);
        focusFirstInvalid();
      } else setError(plainError(e, 'The proxy could not save the group.'));
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async (confirmed: Confirmed) => {
    if (!group || deleting || saving) return;
    setDeleting(true);
    try {
      await deleteGroupMutation.mutateAsync({ id: group.id, version, confirmed });
      onDeleted?.();
    } catch (e) {
      if (isGone(e)) {
        message.error(goneText('group'));
        onDeleted?.();
      } else if (isStaleVersion(e)) staleRow.refuse();
      else setError(plainError(e, 'The proxy could not delete the group.'));
    } finally {
      setDeleting(false);
    }
  };

  useApplyHandler(IAM_DIRTY_KEYS.groups, () => { if (!saving) void handleSave(); }, isDirty && !readOnly);

  const toggleMember = (userId: number) => {
    setMemberIds(prev => {
      const next = new Set(prev);
      if (next.has(userId)) next.delete(userId);
      else next.add(userId);
      return next;
    });
  };

  return (
    <div className="dg-md-form" style={{ padding: 24, maxWidth: 600 }}>
      {/* h3: the page title above is an h2 (TabHeader). */}
      <Title level={3} style={{ margin: '0 0 24px', fontFamily: 'var(--font-ui)', fontSize: 16 }}>
        {isEdit ? `${readOnly ? 'View' : 'Edit'}: ${showText(group?.name ?? '')}` : 'New group'}
      </Title>

      {staleRow.stale && <StaleRowAlert what="group" changed={staleRow.stale.changed} onReload={onReload} />}
      {error && <PlainErrorAlert error={error} style={{ marginBottom: 16 }} />}

      <FormField label="Name" helpText={readOnly ? undefined : IAM_NAME_HELP} error={nameError} style={{ marginBottom: 24 }}>
        <Input data-testid="group-name" autoFocus={!isEdit} {...nameField.inputProps} placeholder="For example developers" disabled={readOnly} style={{ ...inputRadius }} />
      </FormField>

      <FormField label="Description" style={{ marginBottom: 24 }}>
        <Input value={description} onChange={e => setDescription(e.target.value)} placeholder="Example: Development team access" disabled={readOnly} style={{ ...inputRadius }} />
      </FormField>

      <Divider style={{ margin: '16px 0 12px' }}>Permissions</Divider>

      {/* See UserForm: fieldset+pointer-events make the deep editor read-only
          without threading `disabled` through every inner control. */}
      <fieldset
        disabled={readOnly}
        style={{
          border: 'none',
          margin: 0,
          padding: 0,
          minInlineSize: 'auto',
          ...(readOnly ? { pointerEvents: 'none' as const, opacity: 0.85 } : {}),
        }}
      >
        <PermissionEditor permissions={permissions} onChange={setPermissions} />
      </fieldset>

      <Divider style={{ margin: '16px 0 12px' }}>Members</Divider>

      {users.length === 0 ? (
        <Text type="secondary" style={{ fontSize: 13, display: 'block', marginBottom: 16 }}>
          No IAM users exist yet. Create users first, then add them to this group.
        </Text>
      ) : (
        <div style={{ marginBottom: 24 }}>
          {users.map(user => (
            <div
              key={user.id}
              style={{
                display: 'flex',
                alignItems: 'center',
                gap: 12,
                padding: '8px 4px',
                borderRadius: 6,
                cursor: readOnly ? 'default' : 'pointer',
              }}
              onClick={() => { if (!readOnly) toggleMember(user.id); }}
            >
              <Checkbox checked={memberIds.has(user.id)} disabled={readOnly} aria-labelledby={`${uid}-member-${user.id}`} />
              <div style={{ flex: 1 }}>
                <Text id={`${uid}-member-${user.id}`} style={{ fontSize: 13 }}>{showText(user.name)}</Text>
                <Text type="secondary" style={{ fontSize: 11, marginLeft: 8, fontFamily: 'var(--font-mono)' }}>
                  {user.access_key_id}
                </Text>
              </div>
              {!user.enabled && (
                <Text type="secondary" style={{ fontSize: 11 }}>disabled</Text>
              )}
            </div>
          ))}
        </div>
      )}

      {!readOnly && (
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <div>
            {isEdit && (
              <Button danger loading={deleting} disabled={deleting || saving} onClick={async () => {
                if (!group) return;
                // The confirm names the sign-in mapping rules that the delete sends.
                const { lines, confirmed } = await confirmCascade(qc, 'group', group.id);
                if (!(await confirmDialog({ title: `Delete group "${group.name}"?`, content: `${deleteGroupText(group, lines, users.length > 0 ? users : undefined)}.`, okText: 'Delete', danger: true }))) return;
                await handleDelete(confirmed);
              }}>Delete group</Button>
            )}
            {!isEdit && onCancel && <Button onClick={onCancel}>Cancel</Button>}
          </div>
          <Button data-testid="group-save" aria-label={isEdit ? 'Save group' : 'Create group'} type="primary" onClick={handleSave} loading={saving} disabled={deleting}>{isEdit ? 'Save' : 'Create group'}</Button>
        </div>
      )}
    </div>
  );
}
