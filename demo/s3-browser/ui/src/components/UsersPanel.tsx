import { useEffect, useMemo, useState, useCallback } from 'react';
import { Typography } from 'antd';
import { UserOutlined, CopyOutlined } from '@ant-design/icons';
import { useQueryClient } from '@tanstack/react-query';
import { getUsers } from '../adminApi';
import type { IamUser } from '../adminApi';
import { useColors } from '../ThemeContext';
import CloneNameModal from './CloneNameModal';
import { useUsers, useCloneUser } from '../queries/users';
import { useGroups } from '../queries/groups';
import { useCannedPolicies } from '../queries/cannedPolicies';
import { hasStandInKey, presetNameOf, STAND_IN_KEY_TEXT } from '../next/usersView';
import { userPresets } from '../userPresets';
import { useAdminConfig, useIamMode } from '../queries/config';
import { qk } from '../queries/keys';
import { laneFor } from '../queries/rowWrites';
import { userPermissionSummary, filterItems, DENIED_LABEL } from '../masterDetailFilter';
import MasterDetailPanel from './MasterDetailPanel';
import UserForm from './UserForm';
import { useFormReload } from '../hooks/useFormReload';
import { numericCompare } from '../utils';
import CredentialsModal from './CredentialsModal';
import IamSourceBanner from './IamSourceBanner';
import HeldRowsNote from './HeldRowsNote';
import { EmptyState } from './StatePlaceholders';
import TruncatedName from './TruncatedName';
import { isSessionExpired } from '../errorHandling';
import { plainError } from '../plainError';
import { useNavigation } from '../NavigationContext';
import { buildViewUrl, parseAdminQuery } from '../urlState';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { IAM_DIRTY_KEYS, confirmDiscardEdits } from '../useDirtyFlag';
import { tint } from '../themeVars';
import IconButton from './IconButton';
import { message } from '../toast';
import { useHeldRow } from '../next/useHeldRow';
import { useExternalIdentities } from '../queries/externalIdentities';
import { linklessUserIds, NO_LINK_TITLE } from '../signInLinks';

const { Text } = Typography;

interface UsersPanelProps {
  onSessionExpired?: () => void;
  onSavingChange?: (saving: boolean) => void;
  onNavigateToGroup?: (groupId: number) => void;
  /** Raw query string (with leading `?`) for the ?user=<id> deep-link. */
  search?: string;
}

/** The credentials dialog of the first IAM user (the switch is explained before the create). */
const FIRST_USER_CREATED_NOTE = 'You now sign in with an access key.';

export default function UsersPanel({ onSessionExpired, onSavingChange, onNavigateToGroup, search }: UsersPanelProps) {
  const colors = useColors();
  const qc = useQueryClient();
  const { navigate } = useNavigation();
  // URL deep-link: ?user=<id> pre-selects a user on direct load and is kept
  // in sync on every selection change (replace, not push, to avoid history
  // spam). The local filter textbox is a separate piece of state.
  const queryParams = useMemo(() => parseAdminQuery(search ?? ''), [search]);
  const urlUserId = queryParams.user && !Number.isNaN(Number(queryParams.user)) ? Number(queryParams.user) : null;
  const [selectedId, setSelectedId] = useState<number | null>(urlUserId);
  const [creating, setCreating] = useState(false);
  const [filterText, setFilterText] = useState('');
  // `firstSwitch`: this create was the first IAM user, so the dialog also
  // says in one line that sign-in changed.
  const [newCreds, setNewCreds] = useState<{ ak: string; sk: string; firstSwitch?: boolean } | null>(null);

  // IAM mode banner: tells the operator where user state lives (DB in
  // `gui` mode vs YAML in `declarative`). Snapshot once via TanStack
  // Query — refetch is automatic if the mode flips elsewhere in the app.
  const { iamMode, readOnly, loadError: iamLoadError } = useIamMode(onSessionExpired);
  // Declarative IAM: YAML is the source of truth and every admin-API IAM
  // mutation returns 403. Render the whole panel read-only so operators browse
  // the reconciled state instead of filling out forms that 403 on save.
  // An unknown mode (config still loading, or failed) is read-only too.

  // Users list. Query handles loading/error/refetch automatically;
  // mutations on this resource invalidate this key (see queries/users.ts)
  // so we never have to manually call a refresh callback.
  const usersQuery = useUsers();
  const groupsQuery = useGroups();
  const linksQuery = useExternalIdentities({
    enabled: (usersQuery.data ?? []).some((u) => u.auth_source === 'external'),
  });
  const presets = userPresets(useCannedPolicies().data);
  const users = usersQuery.data ?? [];
  // Only once the links loaded: before that every SSO user would look link-less.
  const linkless = useMemo(
    () =>
      usersQuery.data && linksQuery.data
        ? linklessUserIds(usersQuery.data, linksQuery.data)
        : new Set<number>(),
    [usersQuery.data, linksQuery.data],
  );
  const loading = usersQuery.isLoading;
  const rawError = usersQuery.error;
  // An expired session goes to sign-in; it is not an error state here.
  const error = rawError && !isSessionExpired(rawError) ? rawError : null;
  /** The list loaded, without error: only then may the page say "no users". */
  const loaded = !loading && !error && usersQuery.data !== undefined;
  // The first create switches the proxy to IAM mode (UserForm confirms it).
  // Only when the list is known to be empty: a failed load says nothing.
  const isFirstUser = !loading && !rawError && usersQuery.data !== undefined && users.length === 0;
  const bootstrapAccessKey = useAdminConfig({ enabled: isFirstUser }).data?.access_key_id ?? undefined;

  // Bubble up 401 to the parent so the login screen can take over. Effect, not
  // render-body: react-query keeps `error` populated across renders, so calling
  // it in render would fire a setState (navigation) during render.
  useSessionExpiredOn(rawError, onSessionExpired);

  // URL → state: when the query string changes (direct load, Back/Forward),
  // re-select that user. Only acts when a ?user= param is present so local
  // state (e.g. the unsaved "creating" form) isn't clobbered by a param-less
  // URL. It must NOT clear `newCreds`: create and clone write ?user=<new id>,
  // and the secret they return is shown only once.
  useEffect(() => {
    if (urlUserId == null) return;
    setSelectedId(urlUserId);
    setCreating(false);
  }, [urlUserId]);

  const form = useFormReload(qk.users.list());
  const cloneMutation = useCloneUser();

  const selectedUser = users.find(u => u.id === selectedId) ?? null;
  const filtered = [...filterItems(users, filterText, u => [u.name, u.access_key_id])].sort((a, b) => numericCompare(a.name, b.name));

  // Write ?user=<id> (or strip it) into the URL bar on every selection change.
  // `replace: true` swaps the current entry instead of pushing, so row clicks
  // don't spam browser history — Back still leaves the admin section entirely.
  const writeSelectionUrl = useCallback(
    (id: number | null) => {
      const query = id != null ? { user: String(id) } : undefined;
      navigate(buildViewUrl('admin', 'access/users', query), { replace: true });
    },
    [navigate],
  );

  const handleSelect = async (user: IamUser) => {
    if (user.id === selectedId && !creating) return;
    if (!(await confirmDiscardEdits(IAM_DIRTY_KEYS.users))) return;
    setCreating(false);
    setSelectedId(user.id);
    setNewCreds(null);
    writeSelectionUrl(user.id);
  };

  const handleCreate = async () => {
    if (!(await confirmDiscardEdits(IAM_DIRTY_KEYS.users))) return;
    setSelectedId(null);
    setCreating(true);
    setNewCreds(null);
    writeSelectionUrl(null);
  };

  const handleSaved = () => {
    qc.invalidateQueries({ queryKey: qk.users.list() });
  };

  const handleCreated = async (ak: string, sk: string) => {
    const firstSwitch = isFirstUser;
    // Refetch synchronously to capture the new user's ID, then select it.
    const result = await qc.fetchQuery({ queryKey: qk.users.list(), queryFn: getUsers });
    const newUser = result.find(u => u.access_key_id === ak);
    if (newUser) {
      setSelectedId(newUser.id);
      writeSelectionUrl(newUser.id);
    }
    setCreating(false);
    setNewCreds({ ak, sk, firstSwitch });
  };

  // The user the dialog holds: each press sends its version; a refusal holds the stored user.
  const cloning = useHeldRow<IamUser>(laneFor(qc, 'user'));
  const askClone = async (user: IamUser) => {
    if (await confirmDiscardEdits(IAM_DIRTY_KEYS.users)) cloning.open(user, user.version);
  };
  // null when the copy was made; else the refusal line, which the open dialog shows with the typed name.
  const handleClone = async (name: string): Promise<string | null> => {
    onSavingChange?.(true);
    setNewCreds(null);
    try {
      return await cloning.press(
        async (held) => {
          // Clone via the mutation hook — it invalidates qk.users.list() on success.
          const cloned = await cloneMutation.mutateAsync({ user: held, name });
          // The clone becomes the selection, which unmounts the open form.
          setCreating(false);
          setSelectedId(cloned.id);
          writeSelectionUrl(cloned.id);
          setNewCreds({ ak: cloned.access_key_id, sk: cloned.secret_access_key ?? '' });
        },
        { gone: (text) => void message.error(text), fail: (err) => plainError(err, 'The proxy could not duplicate the user.').text },
      );
    } finally {
      onSavingChange?.(false);
    }
  };

  const handleDeleted = () => {
    setSelectedId(null);
    setCreating(false);
    setNewCreds(null);
    writeSelectionUrl(null);
    qc.invalidateQueries({ queryKey: qk.users.list() });
  };

  const detail = (
    <>
      {newCreds && (
        <CredentialsModal
          accessKey={newCreds.ak}
          secretKey={newCreds.sk}
          title="User created: save these credentials"
          // The create confirm explained the switch a moment ago: one line here.
          note={newCreds.firstSwitch ? FIRST_USER_CREATED_NOTE : undefined}
          onClose={() => setNewCreds(null)}
        />
      )}

      {creating ? (
        <UserForm
          key="new"
          user={null}
          onSaved={handleSaved}
          onCreated={handleCreated}
          onCancel={() => { void confirmDiscardEdits(IAM_DIRTY_KEYS.users).then((ok) => { if (ok) setCreating(false); }); }}
          onSavingChange={onSavingChange}
          onNavigateToGroup={onNavigateToGroup}
          firstUser={isFirstUser ? { bootstrapAccessKey } : undefined}
        />
      ) : selectedUser ? (
        <UserForm
          key={`${selectedUser.id}:${form.round}`}
          onReload={() => void form.reload()}
          user={selectedUser}
          readOnly={readOnly}
          onSaved={handleSaved}
          onDeleted={handleDeleted}
          onSavingChange={onSavingChange}
          onNavigateToGroup={onNavigateToGroup}
        />
      ) : (
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', height: '100%' }}>
          {!loaded ? null : users.length === 0 ? (
            <EmptyState
              icon={<UserOutlined />}
              title={iamMode === 'declarative' ? 'No users declared' : 'Create the first user'}
              hint={iamMode === 'declarative'
                ? 'Your YAML config has no users. Add them under access.iam_users and apply.'
                : 'Click New user at the top right. A user has its own credentials and permissions. The first user switches sign-in from the admin password to IAM users.'}
            />
          ) : (
            <Text type="secondary" style={{ fontSize: 14 }}>
              {readOnly ? 'Select a user to view' : 'Select a user to edit, or create a new one'}
            </Text>
          )}
        </div>
      )}
    </>
  );

  return (
    <>
    <MasterDetailPanel<IamUser>
      // "Where does this data live?" banner — IAM state is DB-backed in GUI
      // mode, YAML-authoritative in Declarative mode. Shows on every IAM panel
      // so operators never wonder why Copy YAML on Access shows `access: {}`
      // after adding a user.
      banner={
        <>
          <IamSourceBanner iamMode={iamMode} loadError={iamLoadError} resource="users" />
          <HeldRowsNote onSessionExpired={onSessionExpired} />
        </>
      }
      title="Users"
      searchPlaceholder="Search users..."
      items={filtered}
      getId={user => user.id}
      isSelected={user => user.id === selectedId && !creating}
      onSelect={handleSelect}
      rowPadding="12px 16px"
      rowClassName="user-list-item"
      onCreate={handleCreate}
      readOnly={readOnly}
      search={filterText}
      onSearchChange={setFilterText}
      loading={loading}
      error={error}
      onRetry={() => void usersQuery.refetch()}
      // ONE empty state: with no users the detail pane explains, so the list
      // stays blank. It speaks only when the search hides every user.
      listEmptyState={users.length > 0 ? (
        <EmptyState compact title="No users match the search" hint="Clear the search to see every user." />
      ) : undefined}
      renderRowBody={user => {
        const isExternal = user.auth_source === 'external';
        const inherited = (groupsQuery.data ?? []).filter(g => (user.group_ids ?? []).includes(g.id) || (user.mapped_group_ids ?? []).includes(g.id) || g.member_ids.includes(user.id)).flatMap(g => g.permissions);
        const summary = userPermissionSummary(user, inherited, presetNameOf(user.permissions, presets));
        return (
          <>
            {/* Row 1: status dot + name + badges; badges wrap below a name that needs the width */}
            <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              <div data-user-name="" style={{ display: 'flex', alignItems: 'center', gap: 8, flex: '1 1 auto', minWidth: 0, maxWidth: '100%' }}>
                <div aria-hidden="true" style={{
                  width: 8, height: 8, borderRadius: '50%',
                  background: user.enabled && !hasStandInKey(user) ? colors.ACCENT_GREEN : colors.TEXT_MUTED,
                  flexShrink: 0,
                }} />
                <div style={{ minWidth: 0 }}>
                  <TruncatedName text={user.name} style={{ fontSize: 14, fontWeight: 600, fontFamily: 'var(--font-ui)', color: colors.TEXT_PRIMARY }} />
                </div>
              </div>
              {!user.enabled && !user.needs_new_secret && (
                <span style={{
                  fontSize: 11, fontWeight: 600,
                  color: colors.TEXT_MUTED, background: tint(colors.TEXT_MUTED, 9),
                  padding: '0 4px', borderRadius: 4, fontFamily: 'var(--font-ui)',
                  flexShrink: 0,
                }}>Disabled</span>
              )}
              {user.needs_new_secret && (
                <span title="This user has no usable secret access key. Set a new secret, then enable the user." style={{
                  fontSize: 11, fontWeight: 600,
                  color: colors.ACCENT_RED, background: tint(colors.ACCENT_RED, 9),
                  padding: '0 4px', borderRadius: 4, fontFamily: 'var(--font-ui)',
                  flexShrink: 0,
                }}>Needs a new secret</span>
              )}
              {hasStandInKey(user) && !user.needs_new_secret && (
                <span title={`${STAND_IN_KEY_TEXT}.`} style={{
                  fontSize: 11, fontWeight: 600,
                  color: colors.ACCENT_RED, background: tint(colors.ACCENT_RED, 9),
                  padding: '0 4px', borderRadius: 4, fontFamily: 'var(--font-ui)',
                  flexShrink: 0,
                }}>Key signs nothing</span>
              )}
              {isExternal && (
                <span title="Signs in with an external provider" style={{
                  fontSize: 11, fontWeight: 600,
                  color: colors.ACCENT_PURPLE, background: tint(colors.ACCENT_PURPLE, 9),
                  padding: '0 4px', borderRadius: 4, fontFamily: 'var(--font-ui)',
                  flexShrink: 0,
                }}>SSO</span>
              )}
              {linkless.has(user.id) && (
                <span title={NO_LINK_TITLE} style={{
                  fontSize: 11, fontWeight: 600,
                  color: colors.ACCENT_AMBER, background: tint(colors.ACCENT_AMBER, 9),
                  padding: '0 4px', borderRadius: 4, fontFamily: 'var(--font-ui)',
                  flexShrink: 0,
                }}>No sign-in link</span>
              )}
            </div>
            {/* Row 2: permission summary (hidden for SSO users with group-only access) */}
            {summary && (
              <div style={{ marginLeft: 16, marginTop: 4 }}>
                <Text style={{
                  fontSize: 11, color: summary === 'Full admin' ? colors.ACCENT_GREEN : summary === 'No access' || summary === DENIED_LABEL ? colors.ACCENT_RED : colors.TEXT_MUTED,
                  fontFamily: 'var(--font-ui)', fontWeight: summary === 'Full admin' ? 600 : 400,
                }}>
                  {summary}
                </Text>
              </div>
            )}
          </>
        );
      }}
      renderRowActions={readOnly ? undefined : user => (
        <IconButton
          type="text"
          size="small"
          icon={<CopyOutlined />}
          label={`Duplicate ${user.name} with fresh credentials`}
          onClick={() => void askClone(user)}
          className="dg-hover-reveal"
          style={{ padding: '2px 4px', minWidth: 0, flexShrink: 0 }}
        />
      )}
      detailOpen={creating || selectedUser !== null}
      detail={detail}
    />
    {cloning.state && (
      <CloneNameModal noun="user" source={cloning.state.held.row.name} existing={users.map((u) => u.name)} onConfirm={handleClone} onCancel={cloning.close} />
    )}
    </>
  );
}
