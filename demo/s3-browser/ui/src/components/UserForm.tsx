import { useState, useId } from 'react';
import { showText } from '../displayText';
import { Input, Switch, Button, Space, Divider, Typography } from 'antd';
import { message } from '../toast';
import { ThunderboltOutlined, CheckCircleFilled, CloseCircleFilled, MinusCircleFilled, CrownFilled } from '@ant-design/icons';
import { isStaleVersion, type IamUser, type IamPermission, type CreateUserRequest, type UpdateUserRequest } from '../adminApi';
import { useCreateUser, useUpdateUser, useDeleteUser } from '../queries/users';
import { useQueryClient } from '@tanstack/react-query';
import { confirmCascade, type Confirmed } from '../queries/rowWrites';
import { StorageAskCancelled } from '../confirmBroker';
import { useCannedPolicies } from '../queries/cannedPolicies';
import { useGroups } from '../queries/groups';
import { useSignedInKey } from '../queries/config';
import { isSignedInUser, OWN_USER_REASON } from '../signedInUser';
import { setCredentials, getCredentials } from '../s3client';
import { useCardStyles, SPACE } from './shared-styles';
import { useFieldValidation } from '../validation';
import { plainError, type PlainError } from '../plainError';
import StaleRowAlert from './StaleRowAlert';
import { useStaleRow } from './useStaleRow';
import { goneText, isGone } from '../adminFailure';
import PlainErrorAlert from './PlainErrorAlert';
import FormField from './FormField';
import MaskedSecretInput from './MaskedSecretInput';
import { useColors } from '../ThemeContext';
import PermissionEditor from './PermissionEditor';
import PermissionSummarySection from './PermissionSummarySection';
import {
  freshPermissionRowId,
  permissionsToRows,
  rowsToPermissions,
  type PermissionRow,
} from './permissionRows';
import CredentialsModal from './CredentialsModal';
import PillButton from './PillButton';
import { confirmDialog } from '../confirmDialog';
import { generateId, generateSecret, keyChangeText, typedCredentialError } from '../credentialGeneration';
import { ApiError } from '../errorHandling';
import { focusFirstInvalid } from '../kit/focus';
import { IAM_DIRTY_KEYS, useDirtyFlag, useFormBaseline } from '../useDirtyFlag';
import { IAM_NAME_HELP, iamNameError, serverNameErrorText } from '../userName';
import { firstUserSwitchText } from '../firstUser';
import { userPresets } from '../userPresets';
import { useApplyHandler } from '../useDirtySection';
import { tint } from '../themeVars';
import { hasStandInKey, STAND_IN_KEY_TEXT } from '../next/usersView';
import IconButton from './IconButton';

const { Text, Title } = Typography;

interface UserFormProps {
  user: IamUser | null; // null = create mode
  /**
   * Declarative IAM: render the form as a disabled, view-only snapshot of the
   * reconciled YAML state. All inputs are disabled and the Save/Delete action
   * row is hidden (the admin API would 403 anyway).
   */
  readOnly?: boolean;
  onSaved: () => void;
  onDeleted?: () => void;
  onCancel?: () => void;
  /** Called after a successful create with the new user's credentials */
  onCreated?: (ak: string, sk: string) => void;
  /** Notify parent when save/delete is in progress (prevents Escape close) */
  onSavingChange?: (saving: boolean) => void;
  /** Navigate to a group by ID (switches to Groups tab) */
  onNavigateToGroup?: (groupId: number) => void;
  /**
   * Create mode, no IAM user exists yet: this create switches the proxy to
   * IAM mode, so Create asks first. `bootstrapAccessKey` is the running
   * bootstrap key, which the server keeps as the user `legacy-admin`.
   */
  firstUser?: { bootstrapAccessKey?: string };
  /** Mounts the form again with the stored user (after a refused stale save). */
  onReload?: () => void;
}


export default function UserForm({ user, readOnly = false, onSaved, onDeleted, onCancel, onCreated, onSavingChange, onNavigateToGroup, firstUser, onReload }: UserFormProps) {
  const uid = useId();
  const isEdit = user !== null;
  const signedInKey = useSignedInKey();
  const own = user !== null && isSignedInUser(signedInKey, user);
  const { inputRadius } = useCardStyles();
  const colors = useColors();

  // Initialize from `user` once. The form is remounted with a `key` per user
  // (see render site), so a keyed remount resets all fields from these
  // initializers — no prop→state sync effect (which was a redundant mirror).
  const [name, setName] = useState(() => user?.name ?? '');
  const [accessKeyId, setAccessKeyId] = useState(() => user?.access_key_id ?? '');
  const [secretKey, setSecretKey] = useState('');
  // The lightning button made the secret; typing clears it.
  const [secretGenerated, setSecretGenerated] = useState(false);
  // The stored row the fields compare against: the save answer replaces it.
  const [stored, setStored] = useState<IamUser | null>(user);
  const staleRow = useStaleRow('user', user);
  // The version the fields came from: a list refetch must not move it under the edit.
  const [version, setVersion] = useState(() => user?.version ?? '');
  const [enabled, setEnabled] = useState(() => user?.enabled ?? true);
  const [initialPermissions] = useState<PermissionRow[]>(() =>
    user
      ? permissionsToRows(user.permissions)
      // Least privilege by default: a user saved without touching this
      // section used to be a full admin (every action on every bucket).
      // The bootstrap admin is migrated separately; nobody needs admin here
      // by accident. The presets above one-click to broader access.
      : [{ _uiId: freshPermissionRowId(), effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }],
  );
  const [permissions, setPermissions] = useState<PermissionRow[]>(initialPermissions);
  const [saving, setSavingState] = useState(false);
  const [deleting, setDeletingState] = useState(false);
  const [error, setError] = useState<PlainError | null>(null);
  // The server's refusal of the name (400), shown on the field.
  const [serverNameError, setServerNameError] = useState<string | null>(null);
  const [savedCredentials, setSavedCredentials] = useState<{ ak: string; sk: string } | null>(null);

  // Presets + groups are read from the shared query cache (no per-mount fetch
  // effect). `?? []` keeps the render paths below identical to the old state.
  const cannedPolicies = useCannedPolicies().data ?? [];
  const userGroups = useGroups().data ?? [];

  // Mutations close the cache loop: each invalidates qk.users.list() on success
  // so the panel list refreshes without a manual reload callback.
  const createUserMutation = useCreateUser();
  const updateUserMutation = useUpdateUser();
  const deleteUserMutation = useDeleteUser();
  const qc = useQueryClient();

  const setSaving = (v: boolean) => { setSavingState(v); onSavingChange?.(v); };
  const setDeleting = (v: boolean) => { setDeletingState(v); onSavingChange?.(v); };

  // Unsaved-edit tracking: compare the wire shape (rowsToPermissions drops the
  // per-row UI ids and blank rows) so only a real change lights the dot.
  const values = { name, accessKeyId, secretKey, enabled, permissions: rowsToPermissions(permissions) };
  const { isDirty, markClean } = useFormBaseline(values);
  useDirtyFlag(IAM_DIRTY_KEYS.users, isDirty && !readOnly);

  // The name error shows on blur or after the first submit, then follows
  // each keystroke: the same path as the group form (useFieldValidation).
  // A name that is not changed stays valid: an OAuth user keeps the display
  // name its identity provider gave it (the server accepts it unchanged).
  const form = useFieldValidation();
  const nameField = form.text(
    'name',
    name,
    (t) => { setName(t); setServerNameError(null); },
    (t) => (!stored || t.trim() !== stored.name ? iamNameError(t.trim()) : null),
  );
  const nameError = nameField.error ?? serverNameError;

  const handleSave = async () => {
    if (!form.submit()) return;
    setSaving(true);
    setError(null);
    setServerNameError(null);
    setSavedCredentials(null);
    try {
      if (stored) {
        const akChanged = accessKeyId.trim() && accessKeyId.trim() !== stored.access_key_id;
        const skChanged = secretKey.trim().length > 0;
        // ONE request for the whole edit: the keys ride on the same PUT, so a
        // refusal of any part (a key that another user has) applies none.
        const req: UpdateUserRequest = {
          name: name.trim(),
          enabled,
          permissions: rowsToPermissions(permissions),
          ...(akChanged ? { access_key_id: accessKeyId.trim() } : {}),
          ...(skChanged ? { secret_access_key: secretKey.trim() } : {}),
        };
        const rotated = await updateUserMutation.mutateAsync({ row: { id: stored.id, version }, patch: req });
        setVersion(rotated.version);
        staleRow.saved(rotated);
        if (akChanged || skChanged) {
          const browserAk = getCredentials().accessKeyId;
          // Compare against both old AK and new AK to avoid self-lockout when user changes their own AK
          if ((browserAk === stored.access_key_id || browserAk === accessKeyId.trim()) && rotated.secret_access_key) {
            setCredentials(rotated.access_key_id, rotated.secret_access_key);
          }
          setSavedCredentials({ ak: rotated.access_key_id, sk: rotated.secret_access_key ?? '' });
        }
        // The form shows the saved row (a stand-in key gets a new ID); a secret goes with one save.
        const { secret_access_key: _secret, ...row } = rotated;
        setStored(row);
        setName(row.name);
        setAccessKeyId(row.access_key_id);
        setSecretKey('');
        setSecretGenerated(false);
        markClean({ ...values, name: row.name, accessKeyId: row.access_key_id, secretKey: '' });
        message.success(`User "${name.trim()}" saved`);
        onSaved();
      } else {
        const req: CreateUserRequest = {
          name: name.trim(),
          enabled,
          permissions: rowsToPermissions(permissions),
          ...(accessKeyId.trim() ? { access_key_id: accessKeyId.trim() } : {}),
          ...(secretKey.trim() ? { secret_access_key: secretKey.trim() } : {}),
        };
        const created = await createUserMutation.mutateAsync(req);
        markClean();
        onSaved();
        onCreated?.(created.access_key_id, created.secret_access_key ?? '');
      }
    } catch (e) {
      // The server's name refusal (400 rule, 409 exists) belongs on the field.
      const fieldError = e instanceof ApiError ? serverNameErrorText('user', e.status, e.detail ?? '') : null;
      if (isGone(e)) {
        // The user left the list: the form closes, so the sentence goes where it stays.
        message.error(goneText('user'));
        onDeleted?.();
      } else if (isStaleVersion(e)) staleRow.refuse();
      else if (fieldError) {
        setServerNameError(fieldError);
        focusFirstInvalid();
      } else setError(plainError(e, isEdit ? 'The proxy could not save the user.' : 'The proxy could not create the user.'));
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async (confirmed: Confirmed) => {
    if (!user || deleting) return;
    setDeleting(true);
    try {
      await deleteUserMutation.mutateAsync({ id: user.id, version, confirmed });
      onDeleted?.();
    } catch (e) {
      if (e instanceof StorageAskCancelled) return;
      if (isGone(e)) {
        message.error(goneText('user'));
        onDeleted?.();
      } else if (isStaleVersion(e)) staleRow.refuse();
      else setError(plainError(e, 'The proxy could not delete the user.'));
    } finally {
      setDeleting(false);
    }
  };

  const busyText = isEdit ? 'Saving the user…' : 'Creating the user…';
  const presets = userPresets(cannedPolicies);
  // A preset asks before it replaces rules only when the rules hold work the
  // click would lose: not the default rule a new form starts with, and not
  // another preset (or no rules at all).
  const permissionsHandMade = (() => {
    const current = samePermissions(rowsToPermissions(permissions));
    if (current([])) return false;
    if (!isEdit && current(rowsToPermissions(initialPermissions))) return false;
    return !presets.some(p => current(rowsToPermissions(permissionsToRows(p.permissions))));
  })();

  const akTyped = !!stored && !!accessKeyId.trim() && accessKeyId.trim() !== stored.access_key_id;
  const standIn = !!stored && hasStandInKey(stored);
  const hasKeyChanges = isEdit && (akTyped || secretKey.trim().length > 0);

  // One entry point for the Save button and ⌘S: key changes need a confirm
  // because the new secret is shown only once.
  const submit = async () => {
    if (!isEdit && firstUser && !iamNameError(name.trim()) && !(await confirmDialog({
      title: 'Switch sign-in to IAM users?',
      content: `This is the first IAM user. ${firstUserSwitchText(firstUser.bootstrapAccessKey)}`,
      okText: 'Create user and switch',
    }))) return;
    // The rule shows before the confirm: the server would refuse the press after it.
    const keyRule = hasKeyChanges ? typedCredentialError(akTyped ? accessKeyId : '', secretKey) : null;
    if (keyRule) {
      setError({ text: keyRule });
      return;
    }
    if (hasKeyChanges && !(await confirmDialog({
      title: 'Update the credentials?',
      content: keyChangeText({ secret: !secretKey.trim() ? null : secretGenerated ? 'generated' : 'typed', newId: akTyped, standIn }),
      okText: 'Update credentials',
    }))) return;
    await handleSave();
  };
  useApplyHandler(IAM_DIRTY_KEYS.users, () => { if (!saving) void submit(); }, isDirty && !readOnly);
  const chipColor = !enabled ? colors.TEXT_MUTED : standIn ? colors.ACCENT_RED : colors.ACCENT_GREEN;

  return (
    <div className="dg-md-form" style={{ padding: `${SPACE.lg}px`, maxWidth: 600 }}>
      <div style={{ marginBottom: SPACE.lg }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: SPACE.xs, flexWrap: 'wrap' }}>
          {/* h3: the page title above is an h2 (TabHeader). */}
          <Title level={3} style={{ margin: 0, fontFamily: 'var(--font-ui)', fontSize: 16 }}>
            {isEdit ? `${readOnly ? 'View' : 'Edit'}: ${showText(user?.name ?? '')}` : 'New user'}
          </Title>
          {isEdit && (
            <>
              <span style={{
                display: 'inline-flex', alignItems: 'center', gap: 4,
                fontSize: 11, fontWeight: 600, padding: '2px 8px', borderRadius: 10,
                background: tint(chipColor, chipColor === colors.TEXT_MUTED ? 6 : 9),
                color: chipColor,
                border: `1px solid ${tint(chipColor, chipColor === colors.TEXT_MUTED ? 8 : 19)}`,
              }}>
                {!enabled
                  ? <><MinusCircleFilled style={{ fontSize: 10 }} /> Disabled</>
                  : standIn
                    ? <><CloseCircleFilled style={{ fontSize: 10 }} /> Key signs nothing</>
                    : <><CheckCircleFilled style={{ fontSize: 10 }} /> Active</>
                }
              </span>
              {user?.permissions.some(p => p.actions.includes('*') && p.resources.includes('*') && p.effect !== 'Deny') && (
                <span style={{
                  display: 'inline-flex', alignItems: 'center', gap: 4,
                  fontSize: 11, fontWeight: 600, padding: '2px 8px', borderRadius: 10,
                  background: tint(colors.ACCENT_AMBER, 9), color: colors.ACCENT_AMBER,
                  border: `1px solid ${tint(colors.ACCENT_AMBER, 19)}`,
                }}>
                  <CrownFilled style={{ fontSize: 10 }} /> Admin
                </span>
              )}
            </>
          )}
        </div>
        {stored?.access_key_id && (
          <Text style={{ fontSize: 12, fontFamily: 'var(--font-mono)', color: colors.TEXT_MUTED, marginTop: 4, display: 'block' }}>
            {stored.access_key_id}
          </Text>
        )}
      </div>

      {savedCredentials && (
        <CredentialsModal
          accessKey={savedCredentials.ak}
          secretKey={savedCredentials.sk}
          title="Credentials updated: save them now"
          onClose={() => setSavedCredentials(null)}
        />
      )}

      {staleRow.stale && <StaleRowAlert what="user" changed={staleRow.stale.changed} onReload={onReload} />}
      {error && <PlainErrorAlert error={error} style={{ marginBottom: SPACE.md }} />}

      <FormField
        label="Name"
        helpText={readOnly ? undefined : IAM_NAME_HELP}
        error={nameError ?? undefined}
        style={{ marginBottom: SPACE.lg }}
      >
        <Input
          data-testid="user-name"
          autoFocus={!isEdit}
          {...nameField.inputProps}
          placeholder="For example ci-bot"
          disabled={readOnly}
          style={{ ...inputRadius }}
        />
      </FormField>

      <FormField
        label="Access key ID"
        helpText={isEdit || readOnly ? undefined : 'Leave empty to generate one.'}
        error={standIn && !akTyped ? `${STAND_IN_KEY_TEXT}.` : undefined}
        controlId={`${uid}-akid`}
        style={{ marginBottom: SPACE.lg }}
      >
        <Space.Compact style={{ width: '100%' }}>
          <Input
            id={`${uid}-akid`}
            value={accessKeyId}
            onChange={e => setAccessKeyId(e.target.value)}
            placeholder={stored ? stored.access_key_id : 'For example AKCIUPLOADER01'}
            disabled={readOnly}
            style={{ ...inputRadius }}
          />
          {!isEdit && !readOnly && (
            <IconButton icon={<ThunderboltOutlined />} onClick={() => setAccessKeyId(generateId())} label="Generate random key" />
          )}
        </Space.Compact>
      </FormField>

      {!readOnly && (
        <FormField
          label="Secret access key"
          helpText={isEdit ? 'Leave empty to keep the current secret.' : 'Leave empty to generate one.'}
          controlId={`${uid}-secret`}
          style={{ marginBottom: SPACE.lg }}
        >
          <Space.Compact style={{ width: '100%' }}>
            <MaskedSecretInput
              id={`${uid}-secret`}
              mode={isEdit ? 'blank-keeps' : 'new'}
              value={secretKey}
              onChange={(v) => { setSecretKey(v); setSecretGenerated(false); }}
              placeholder={isEdit ? 'Unchanged' : 'Generated if empty'}
              style={{ ...inputRadius }}
            />
            <IconButton icon={<ThunderboltOutlined />} onClick={() => { setSecretKey(generateSecret()); setSecretGenerated(true); }} label="Generate random secret" />
          </Space.Compact>
        </FormField>
      )}

      <div style={{ marginBottom: SPACE.lg, display: 'flex', alignItems: 'center', gap: SPACE.sm }}>
        <label htmlFor={`${uid}-enabled`} style={{ fontSize: 14, fontWeight: 600, color: colors.TEXT_PRIMARY }}>Enabled</label>
        <Switch id={`${uid}-enabled`} checked={enabled} onChange={setEnabled} size="small" disabled={readOnly || (own && enabled)} />
        {own && enabled && <span style={{ fontSize: 12, color: colors.TEXT_MUTED }}>{OWN_USER_REASON.disable}</span>}
      </div>

      <Divider style={{ margin: `${SPACE.lg}px 0 ${SPACE.sm}px` }}>Permissions</Divider>

      {/* Presets as compact pill buttons (hidden in read-only — nothing to apply). */}
      {!readOnly && (
        <div style={{ marginBottom: SPACE.sm, display: 'flex', flexWrap: 'wrap', gap: SPACE.xs }}>
          {presets.map(policy => {
            return (
                <PillButton
                  key={policy.name}
                  title={policy.description || `Replace the permissions with the "${policy.name}" preset`}
                  onClick={async () => {
                    if (permissionsHandMade && !(await confirmDialog({ title: `Replace the permissions with "${policy.name}"?`, okText: 'Replace' }))) return;
                    setPermissions(permissionsToRows(policy.permissions));
                  }}
                >
                  {policy.name}
                </PillButton>
              );
            })}
        </div>
      )}

      {/* Native <fieldset disabled> disables every descendant form control; the
          pointer-events guard also neutralises AntD's non-form clickable spans
          (Segmented, Tag, the "Clear all"/"Add permission rule" buttons) so the whole
          editor is a true read-only snapshot without threading `disabled`
          through PermissionEditor's deep control tree. */}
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

      {isEdit && user && (
        <PermissionSummarySection
          user={user}
          permissions={permissions}
          userGroups={userGroups}
          onNavigateToGroup={onNavigateToGroup}
        />
      )}

      {/* Action row is hidden in read-only mode — the admin API would 403 and
          the IamSourceBanner already explains the YAML-apply workflow. */}
      {!readOnly && (
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <div>
            {isEdit && (
              <Button danger loading={deleting} disabled={deleting || own} title={own ? OWN_USER_REASON.delete : undefined} onClick={async () => {
                if (!user) return;
                // The confirm names the groups and sign-in links that the delete sends.
                const { lines, confirmed } = await confirmCascade(qc, 'user', user.id);
                if (!(await confirmDialog({ title: `Delete "${(stored ?? user).name}"?`, content: `${[...lines, 'This cannot be undone'].join('. ')}.`, okText: 'Delete', danger: true }))) return;
                await handleDelete(confirmed);
              }}>Delete user</Button>
            )}
            {own && <div style={{ marginTop: SPACE.xs, fontSize: 12, color: colors.TEXT_MUTED }}>{OWN_USER_REASON.delete}</div>}
            {!isEdit && onCancel && <Button onClick={onCancel}>Cancel</Button>}
          </div>
          <Button data-testid="user-save" aria-label={saving ? busyText : isEdit ? 'Save user' : 'Create user'} type="primary" onClick={submit} loading={saving} disabled={saving}>{saving ? busyText : isEdit ? 'Save' : 'Create user'}</Button>
        </div>
      )}
    </div>
  );
}

/**
 * `samePermissions(a)(b)`: the two rule lists grant the same thing (effect,
 * actions, resources and conditions of each rule, in order; ids ignored).
 */
function samePermissions(a: IamPermission[]) {
  const key = (rules: IamPermission[]) =>
    JSON.stringify(rules.map(r => [r.effect ?? 'Allow', [...r.actions].sort(), [...r.resources].sort(), r.conditions ?? null]));
  const mine = key(a);
  return (b: IamPermission[]) => key(b) === mine;
}

