import { useEffect, useId, useRef, useState } from 'react';
import { useSubmit } from './rowDialog';
import { useEditTicks } from './rowTicks';
import type { EditBase, Tick } from './settingWrite';
import type { IamGroup, IamPermission, IamUser } from '../adminApi';
import { effectiveActions, isPrefixScoped, reconcileActionsForScope } from '../components/permissionActions';
import { getConditionArray, getConditionValue, otherConditions, setConditionArray, setConditionValue } from '../components/permissionConditions';
import { freshRowId, parseRowsArray, serializeRowsArray, type PrefixRow } from '../conditionPrefixRows';
import { unknownBucketWarnings } from '../components/permissionWarnings';
import { isSessionExpired } from '../errorHandling';
import { useLeaveGuard } from '../leaveGuard';
import { firstUserSwitchText } from '../firstUser';
import { failureSentence } from './errorText';
import { useBucketNames } from '../queries/backends';
import { IAM_NAME_HELP } from '../userName';
import { DEFAULT_PRESET } from '../userPresets';
import { useAdminConfig } from '../queries/config';
import { ActionDialog } from '../kit/ActionDialog';
import {
  ActionRow,
  BoxedGroup,
  Breakable,
  CheckRows,
  EntryRow,
  ExpanderRow,
  PropertyRow,
  RadioRows,
  SelectRow,
  SwitchRow,
} from '../kit/BoxedList';
import { IconButton } from '../kit/Button';
import { SegmentedControl } from '../kit/Field';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import {
  createUserRequest,
  fieldSentence,
  groupSubtitle,
  keysEnvText,
  keysFile,
  newUserErrors,
  ruleProblems,
  ruleSentence,
  secretCloseStep,
  type NewUserForm,
} from './usersView';
import { useCopy, useSaveText } from './useObjectActions';
import { Callout, DialogStatus, MergeParts, Note } from './DialogParts';
import { clientEndpoint, clientSnippets, maskedText, type ClientId } from './clientSnippets';

export interface CreatedKeys {
  user: string;
  accessKeyId: string;
  secret: string;
  /** The access the user got ("Engineering · 3 rules"), when known. */
  access?: string;
  /** One more fact of this create (the switch of sign-in, a failed group add). */
  notes: string[];
  /** The user typed the secret: it is not shown one time only, so nothing asks before close. */
  typed?: boolean;
}

const MASK = '••••••••••••••••';

/**
 * The keys, shown one time: the secret is masked until Show, and Copy, Copy
 * Both Keys and Download Keys mark it as saved. The secret is in the page
 * only while it is shown.
 */
function SecretKeys({ keys, onSaved }: { keys: CreatedKeys; onSaved: () => void }) {
  const copy = useCopy();
  const save = useSaveText();
  const [shown, setShown] = useState(false);
  const endpoint = clientEndpoint(useAdminConfig().data?.public_url, window.location.origin);
  const saved = (ok: boolean) => {
    if (ok) onSaved();
  };
  return (
    <>
      <BoxedGroup title={`Keys for ${keys.user}`} caption={keys.typed ? undefined : 'A lost secret key cannot be shown again. Rotate it on the user page to get a new one'}>
        <PropertyRow
          label="Access Key ID"
          mono
          below={<Breakable raw text={keys.accessKeyId} />}
          action={<IconButton label="Copy Access Key ID" icon="copy" onPress={() => void copy(keys.accessKeyId, 'Access key ID copied')} />}
        />
        <PropertyRow
          label="Secret Access Key"
          mono
          below={shown ? <Breakable raw text={keys.secret} /> : <><span aria-hidden="true">{MASK}</span><span className="kit-sr-only">Hidden</span></>}
          action={
            <>
              <IconButton
                label={shown ? 'Hide Secret Key' : 'Show Secret Key'}
                icon={shown ? 'eyeOff' : 'eye'}
                aria-pressed={shown}
                onPress={() => setShown((v) => !v)}
              />
              <IconButton label="Copy Secret Key" icon="copy" onPress={() => void copy(keys.secret, 'Secret key copied').then(saved)} />
            </>
          }
        />
        <ActionRow icon="copy" label="Copy Both Keys" onPress={() => void copy(keysEnvText(keys.accessKeyId, keys.secret), 'Both keys copied').then(saved)} />
        <ActionRow
          icon="download"
          label="Download Keys"
          onPress={() => {
            const file = keysFile(keys.user, keys.accessKeyId, keys.secret, endpoint);
            save(file.text, file.name);
            onSaved();
          }}
        />
      </BoxedGroup>
      <BoxedGroup title="Connection">
        <PropertyRow
          label="Endpoint"
          mono
          below={<Breakable raw text={endpoint} />}
          action={<IconButton label="Copy Endpoint" icon="copy" onPress={() => void copy(endpoint, 'Endpoint copied')} />}
        />
        {keys.access !== undefined && <PropertyRow label="Access" value={keys.access} />}
      </BoxedGroup>
      <ClientSetup keys={keys} endpoint={endpoint} onSaved={onSaved} />
    </>
  );
}

/**
 * Config files for three S3 clients. The secret is masked in the page; Copy
 * puts the full text on the clipboard and counts as saved.
 */
function ClientSetup({ keys, endpoint, onSaved }: { keys: CreatedKeys; endpoint: string; onSaved: () => void }) {
  const copy = useCopy();
  const titleId = useId();
  const [client, setClient] = useState<ClientId>('aws');
  const snippets = clientSnippets({ user: keys.user, accessKeyId: keys.accessKeyId, secret: keys.secret, endpoint });
  const snippet = snippets.find((s) => s.id === client) ?? snippets[0];
  const copyFile = (text: string, done: string) => void copy(text, done).then((ok) => ok && text.includes(keys.secret) && onSaved());
  return (
    <section className="kit-group" aria-labelledby={titleId}>
      <h3 id={titleId} className="kit-group__title">Client Setup</h3>
      <SegmentedControl labelledBy={titleId} value={client} onChange={setClient} options={snippets.map((s) => ({ value: s.id, label: s.label }))} />
      <div className="kit-box">
        {snippet.files.map((f) => (
          <PropertyRow
            key={f.path}
            label={f.path}
            below={<span className="next-snippet kit-mono">{maskedText(f.text, keys.secret)}</span>}
            action={<IconButton label={`Copy ${f.path}`} icon="copy" onPress={() => copyFile(f.text, `${f.path} copied`)} />}
          />
        ))}
        <PropertyRow
          label="Command"
          below={<span className="next-snippet kit-mono">{snippet.run}</span>}
          action={<IconButton label="Copy Command" icon="copy" onPress={() => copyFile(snippet.run, 'Command copied')} />}
        />
      </div>
      <p className="kit-group__caption">{`${snippet.note}. The secret key shows masked; Copy copies the full text`}</p>
    </section>
  );
}

/**
 * The secret step of a dialog. Close and Esc always work: while the secret
 * was not copied or downloaded, the first request asks in place (no second
 * dialog), and Esc there goes back to the keys.
 */
export function SecretDialog({ title, keys, onClose }: { title: string; keys: CreatedKeys; onClose: () => void }) {
  const warnId = useId();
  const [saved, setSaved] = useState(Boolean(keys.typed));
  const [asking, setAsking] = useState(false);
  const [asked, setAsked] = useState(false);
  // A route change while the secret is unsaved waits for this question's answer.
  const leaving = useRef<((go: boolean) => void) | null>(null);
  const answerLeave = (go: boolean) => {
    leaving.current?.(go);
    leaving.current = null;
  };
  useEffect(() => () => answerLeave(false), []);
  useLeaveGuard(
    saved
      ? null
      : () =>
          new Promise<boolean>((resolve) => {
            answerLeave(false);
            leaving.current = resolve;
            setAsked(true);
            setAsking(true);
          }),
  );
  const requestClose = () => {
    if (secretCloseStep({ saved, asked }) === 'close') onClose();
    else {
      setAsked(true);
      setAsking(true);
    }
  };
  const stay = () => {
    answerLeave(false);
    setAsking(false);
  };
  const closeWithoutSaving = () => {
    answerLeave(true);
    onClose();
  };
  if (asking) {
    return (
      <ActionDialog
        title="Close Without the Secret Key?"
        target={{ kind: 'User', name: keys.user }}
        describedBy={warnId}
        onEscape={stay}
        cancel={{ label: 'Cancel', onPress: stay }}
        action={{ label: 'Close Without the Key', variant: 'destructive', onPress: closeWithoutSaving }}
      >
        <Callout id={warnId}>{`The secret key of ${keys.user} is not copied or downloaded. It cannot be shown again`}</Callout>
      </ActionDialog>
    );
  }
  return (
    <ActionDialog title={title} describedBy={keys.typed ? undefined : warnId} onEscape={requestClose} action={{ label: 'Close', variant: 'normal', onPress: requestClose }}>
      {!keys.typed && <Callout id={warnId}>The secret key shows only now. Store it before you close</Callout>}
      {keys.notes.map((n) => (
        <Note key={n}>{n}</Note>
      ))}
      <SecretKeys keys={keys} onSaved={() => setSaved(true)} />
    </ActionDialog>
  );
}

const KEY_CHOICES = [
  { value: 'generate', label: 'Generate keys', subtitle: 'The secret key shows one time, after the user is created' },
  { value: 'existing', label: 'Enter existing keys', subtitle: 'For a client that is already configured' },
] as const;

/**
 * New User: name, keys, group and starting rules, then the keys in the same
 * dialog. `create` sends the request and returns the keys to show.
 */
export function NewUserDialog({ users, groups, presets, firstUser, create, onClose, onSessionExpired }: {
  users: IamUser[];
  groups: IamGroup[];
  presets: Array<{ name: string; permissions: IamPermission[] }>;
  /** Set when no user exists: this create switches sign-in to IAM users. */
  firstUser?: { bootstrapAccessKey?: string };
  create: (req: ReturnType<typeof createUserRequest>, group: IamGroup | undefined) => Promise<CreatedKeys>;
  /** `created`: the name of the user this dialog made (focus goes to its row). */
  onClose: (created?: string) => void;
  onSessionExpired: () => void;
}) {
  const nameNote = useId();
  const [form, setForm] = useState<NewUserForm>({ name: '', keys: 'generate', accessKeyId: '', secretKey: '', groupId: '', preset: presets.some((p) => p.name === DEFAULT_PRESET) ? DEFAULT_PRESET : '' });
  const { touch, shown } = useTouched<keyof NewUserForm>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<CreatedKeys | null>(null);
  const set = <K extends keyof NewUserForm>(k: K) => (v: NewUserForm[K]) => {
    setForm((f) => ({ ...f, [k]: v }));
    touch(k);
    setError(null);
  };
  const errors = newUserErrors(form, users);
  const valid = Object.keys(errors).length === 0;
  const group = groups.find((g) => String(g.id) === form.groupId);

  if (created) return <SecretDialog title="User Created" keys={created} onClose={() => onClose(created.user)} />;

  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    try {
      setCreated(await create(createUserRequest(form, presets), group));
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(failureSentence(e, 'The proxy did not create the user'));
    } finally {
      setBusy(false);
    }
  };

  const nameError = shown('name', errors.name);
  return (
    <ActionDialog
      title="New User"
      onEscape={() => onClose()}
      cancel={{ label: 'Cancel', onPress: () => onClose() }}
      action={{ label: 'Create User', onPress: () => void submit(), isDisabled: !valid, isPending: busy }}
    >
      <BoxedGroup
        captionId={nameNote}
        caption={
          nameError ? (
            <StatusText tone="bad">{nameError}</StatusText>
          ) : shown('name', 'touched') ? (
            <StatusText tone="ok">Name is available</StatusText>
          ) : (
            fieldSentence(IAM_NAME_HELP)
          )
        }
      >
        <EntryRow label="Name" mono autoFocus isRequired placeholder="ci-bot" value={form.name} onChange={set('name')} onBlur={() => touch('name')} describedBy={nameNote} isInvalid={Boolean(nameError)} />
      </BoxedGroup>

      <section className="kit-group">
        <h3 className="kit-group__title">Access Keys</h3>
        <RadioRows label="Access Keys" value={form.keys} onChange={set('keys')} options={[...KEY_CHOICES]} />
      </section>
      {form.keys === 'existing' && (
        <BoxedGroup intro="The keys the client already uses">
          <EntryRow label="Access Key ID" help={shown('accessKeyId', errors.accessKeyId) ? <StatusText tone="bad">{shown('accessKeyId', errors.accessKeyId)}</StatusText> : undefined} mono isRequired placeholder="AKCIUPLOADER01" value={form.accessKeyId} onChange={set('accessKeyId')} onBlur={() => touch('accessKeyId')} isInvalid={Boolean(shown('accessKeyId', errors.accessKeyId))} />
          <EntryRow
            label="Secret Access Key"
            help={shown('secretKey', errors.secretKey) ? <StatusText tone="bad">{shown('secretKey', errors.secretKey)}</StatusText> : undefined}
            mono
            password={{ showLabel: 'Show Secret Key', hideLabel: 'Hide Secret Key' }}
            value={form.secretKey}
            onChange={set('secretKey')}
            isRequired
            onBlur={() => touch('secretKey')}
            isInvalid={Boolean(shown('secretKey', errors.secretKey))}
          />
        </BoxedGroup>
      )}

      <BoxedGroup
        title="Access"
        intro={`${group ? `${group.name} gives ${group.permissions.length === 1 ? '1 rule' : `${group.permissions.length} rules`}. ` : ''}The user starts enabled`}
      >
        {groups.length > 0 && (
          <SelectRow
            title="Group"
            subtitle="The user gets the rules of the group"
            value={form.groupId}
            onChange={set('groupId')}
            options={[{ value: '', label: 'None' }, ...groups.map((g) => ({ value: String(g.id), label: g.name }))]}
          />
        )}
        <SelectRow
          title="Own rules"
          subtitle={groups.length > 0 ? 'Added to the group rules' : 'Rules for every bucket'}
          value={form.preset}
          onChange={set('preset')}
          options={[{ value: '', label: 'None' }, ...presets.map((p) => ({ value: p.name, label: p.name }))]}
        />
      </BoxedGroup>
      {firstUser && <Callout>{fieldSentence(`This is the first user. ${firstUserSwitchText(firstUser.bootstrapAccessKey)}`)}</Callout>}
      <DialogStatus busy={busy} busyText="Creating the user…" error={error} />
    </ActionDialog>
  );
}

const ACTION_CHOICES = [
  { value: 'list', label: 'List', subtitle: 'See object names' },
  { value: 'read', label: 'Read', subtitle: 'Download objects' },
  { value: 'write', label: 'Write', subtitle: 'Upload and overwrite' },
  { value: 'delete', label: 'Delete', subtitle: 'Remove objects' },
  { value: 'admin', label: 'Admin', subtitle: 'Create and delete buckets' },
] as const;
type ActionValue = (typeof ACTION_CHOICES)[number]['value'];

/** The stored action list of a set of checked boxes: all five is `*`, as the classic editor saves it. */
function actionsOf(checked: string[]): string[] {
  const next = ACTION_CHOICES.map((c) => c.value).filter((a) => checked.includes(a));
  return next.length === ACTION_CHOICES.length ? ['*'] : next;
}

/**
 * Add or edit one permission rule: effect, resources, actions, a live
 * sentence of what it grants, and the conditions (collapsed). `save` writes
 * it; `onRemove` (edit only) removes it.
 */
export function PermissionRuleDialog({ subject, edit, save, reread, onCancel, onRemove, onSessionExpired }: {
  subject: string;
  /** The rule's edit; null: a new rule. */
  edit: EditBase<IamPermission, string | null> | null;
  save: (rule: IamPermission, ticks: readonly Tick[]) => Promise<void>;
  reread: (draft: IamPermission) => Promise<string | null>;
  onCancel: () => void;
  onRemove?: () => void;
  onSessionExpired: () => void;
}) {
  const effectLabel = useId();
  const actionsLabel = useId();
  const resNote = useId();
  const buckets = useBucketNames();
  const initial = edit?.from ?? null;
  const [effect, setEffect] = useState<'Allow' | 'Deny'>(initial?.effect === 'Deny' ? 'Deny' : 'Allow');
  const [resources, setResources] = useState<string[]>(initial && initial.resources.length > 0 ? initial.resources : ['']);
  const [actions, setActions] = useState<string[]>(initial?.actions ?? []);
  const [conditions, setConditions] = useState(initial?.conditions);
  const [ipText, setIpText] = useState(() => getConditionValue(initial?.conditions, 'IpAddress', 'aws:SourceIp'));
  // The classic editor's model: "" (list from the bucket root) is a switch, the other prefixes are rows.
  const [prefixes, setPrefixes] = useState(() => parseRowsArray(getConditionArray(initial?.conditions, 'StringLike', 's3:prefix')));
  // After a rebase: the form shows the rule that the save writes.
  const show = (r: IamPermission) => {
    setEffect(r.effect === 'Deny' ? 'Deny' : 'Allow');
    setResources(r.resources.length > 0 ? r.resources : ['']);
    setActions(r.actions);
    setConditions(r.conditions);
    setIpText(getConditionValue(r.conditions, 'IpAddress', 'aws:SourceIp'));
    setPrefixes(parseRowsArray(getConditionArray(r.conditions, 'StringLike', 's3:prefix')));
  };
  const run = useSubmit();
  const busy = run.busy;
  const [error, setError] = useState<string | null>(null);

  const scoped = isPrefixScoped(resources);
  const rule: IamPermission = { id: 0, effect, actions, resources, ...(conditions && Object.keys(conditions).length > 0 ? { conditions } : {}) };
  const ticks = useEditTicks(edit, rule, {}, show);
  const { patterns, complete } = ruleProblems(rule);
  const valid = complete && patterns.length === 0;
  const unknown = unknownBucketWarnings(resources, buckets);
  const conditionCount = Object.values(conditions ?? {}).reduce((n, block) => n + Object.keys(block).length, 0);

  const setResource = (i: number, value: string) => {
    const next = resources.map((r, j) => (j === i ? value : r));
    setResources(next);
    setActions((a) => reconcileActionsForScope(a, isPrefixScoped(next)));
    setError(null);
  };

  const setPrefixState = (rows: PrefixRow[], includeRoot: boolean) => {
    setPrefixes({ rows, includeRoot });
    setConditions((c) => setConditionArray(c, 'StringLike', 's3:prefix', serializeRowsArray(rows, includeRoot)));
  };

  const submit = async () => {
    if (!valid) return;
    setError(null);
    await run.submit(
      () => save(rule, ticks.ticks),
      (e) => (isSessionExpired(e) ? onSessionExpired() : setError(failureSentence(e, 'The proxy did not save the rule'))),
    );
  };

  const sentence = ruleSentence(subject, rule);
  return (
    <ActionDialog
      title={initial ? 'Edit Permission Rule' : 'Add Permission Rule'}
      onEscape={onCancel}
      cancel={{ label: 'Cancel', onPress: onCancel }}
      action={{ label: initial ? 'Save Rule' : 'Add Rule', onPress: () => void submit(), isDisabled: !valid || ticks.waits, isPending: busy }}
    >
      <BoxedGroup caption={effect === 'Deny' ? 'A deny rule wins over an allow rule' : undefined}>
        <div className="kit-row">
          <span id={effectLabel} className="kit-row__text kit-row__label">Effect</span>
          <SegmentedControl
            labelledBy={effectLabel}
            value={effect}
            onChange={(v) => {
              setEffect(v);
              setError(null);
            }}
            options={[
              { value: 'Allow', label: 'Allow' },
              { value: 'Deny', label: 'Deny' },
            ]}
          />
        </div>
      </BoxedGroup>

      <BoxedGroup
        title="Resources"
        captionId={resNote}
        caption={
          patterns.length > 0 ? (
            <StatusText tone="bad">{patterns[0]}</StatusText>
          ) : unknown.length > 0 ? (
            <StatusText tone="warn">
              {`No bucket is named ${unknown[0].bucket}${unknown[0].suggestion ? `: did you mean ${unknown[0].suggestion}?` : ', so the rule never matches'}`}
            </StatusText>
          ) : (
            'A bucket, or a bucket and prefix. End with /* to include all objects below a prefix'
          )
        }
      >
        {resources.map((r, i) => (
          <EntryRow
            key={i}
            label={i === 0 ? 'Bucket and Prefix' : `Bucket and Prefix ${i + 1}`}
            mono
            autoFocus={i === 0 && !initial}
            value={r}
            onChange={(v) => setResource(i, v)}
            describedBy={resNote}
            isInvalid={patterns.length > 0}
            placeholder="releases/*"
            end={
              resources.length > 1 ? (
                <IconButton
                  label={`Remove Resource ${i + 1}`}
                  icon="dash"
                  onPress={() => {
                    const next = resources.filter((_, j) => j !== i);
                    setResources(next);
                    setActions((a) => reconcileActionsForScope(a, isPrefixScoped(next)));
                  }}
                />
              ) : undefined
            }
          />
        ))}
        <ActionRow icon="add" label="Add Resource" adds onPress={() => setResources((rs) => [...rs, ''])} />
      </BoxedGroup>

      <section className="kit-group">
        <h3 id={actionsLabel} className="kit-group__title">Actions</h3>
        <CheckRows<ActionValue>
          labelledBy={actionsLabel}
          value={[...effectiveActions(actions)] as ActionValue[]}
          onChange={(v) => {
            setActions(actionsOf(v));
            setError(null);
          }}
          options={ACTION_CHOICES.map((c) => ({ ...c, isDisabled: c.value === 'admin' && scoped }))}
        />
        {scoped && <p className="kit-group__caption">Admin needs a whole bucket: it creates and deletes buckets</p>}
        <p className="kit-group__caption">{valid ? <StatusText tone="ok">{sentence}</StatusText> : sentence}</p>
      </section>

      <BoxedGroup>
        <ExpanderRow title="Conditions" value={conditionCount === 0 ? 'None' : String(conditionCount)}>
          <EntryRow
            label="Source Addresses"
            mono
            placeholder="10.0.0.0/8, 192.168.0.0/16"
            value={ipText}
            onChange={(v) => {
              setIpText(v);
              setConditions((c) => setConditionValue(c, 'IpAddress', 'aws:SourceIp', v));
            }}
          />
          <SwitchRow
            title="List the Bucket Root"
            subtitle="The empty prefix: listing starts at the top of the bucket"
            isSelected={prefixes.includeRoot}
            onChange={(on) => setPrefixState(prefixes.rows, on)}
          />
          {prefixes.rows.map((row, i) => (
            <EntryRow
              key={row.id}
              label={i === 0 ? 'List Prefix' : `List Prefix ${i + 1}`}
              mono
              placeholder="releases/"
              value={row.text}
              onChange={(v) => setPrefixState(prefixes.rows.map((r) => (r.id === row.id ? { ...r, text: v } : r)), prefixes.includeRoot)}
              end={
                prefixes.rows.length > 1 ? (
                  <IconButton
                    label={`Remove List Prefix ${i + 1}`}
                    icon="dash"
                    onPress={() => setPrefixState(prefixes.rows.filter((r) => r.id !== row.id), prefixes.includeRoot)}
                  />
                ) : undefined
              }
            />
          ))}
          <ActionRow icon="add" label="Add List Prefix" adds onPress={() => setPrefixes((p) => ({ ...p, rows: [...p.rows, { id: freshRowId(), text: '' }] }))} />
          {otherConditions(conditions).map((c) => (
            <PropertyRow key={`${c.operator}:${c.key}`} label={`${c.operator} on ${c.key}`} mono below={c.values.join(', ')} />
          ))}
        </ExpanderRow>
      </BoxedGroup>

      {initial && onRemove && (
        <BoxedGroup>
          <ActionRow label="Remove Rule" destructive onPress={onRemove} />
        </BoxedGroup>
      )}
      <MergeParts ticks={ticks} reread={() => reread(rule)} onText={setError} />
      <DialogStatus busy={busy} busyText="Saving the rule…" error={error} />
    </ActionDialog>
  );
}

/** Add to Group: one group for one user or a selection. `note` says what the choice changes. */
export function AddToGroupDialog({ title, groups, note, onAdd, onCancel }: {
  title: string;
  groups: IamGroup[];
  /** The caption for the chosen group; a `blocked` note also turns the action off. */
  note: (group: IamGroup) => { text: string; blocked?: boolean };
  /** Adds; resolves to null when done (the caller closes the dialog), else to what went wrong. */
  onAdd: (group: IamGroup) => Promise<string | null>;
  onCancel: () => void;
}) {
  const [choice, setChoice] = useState(String(groups[0]?.id ?? ''));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const group = groups.find((g) => String(g.id) === choice);
  const caption = group ? note(group) : null;
  const add = async () => {
    if (!group || busy || caption?.blocked) return;
    setBusy(true);
    setError(null);
    const message = await onAdd(group);
    setBusy(false);
    setError(message);
  };
  return (
    <ActionDialog
      title={title}
      onEscape={onCancel}
      cancel={{ label: 'Cancel', onPress: onCancel }}
      action={{ label: 'Add to Group', isDisabled: !group || Boolean(caption?.blocked), isPending: busy, onPress: () => void add() }}
    >
      <section className="kit-group">
        <h3 className="kit-group__title">Group</h3>
        <RadioRows
          label="Group"
          value={choice}
          onChange={(v) => {
            setChoice(v);
            setError(null);
          }}
          autoFocus
          options={groups.map((g) => ({ value: String(g.id), label: g.name, subtitle: groupSubtitle(g) }))}
        />
        {caption && <p className="kit-group__caption" aria-live="polite">{caption.text}</p>}
      </section>
      <DialogStatus busy={busy} busyText="Adding to the group…" error={error} />
    </ActionDialog>
  );
}
