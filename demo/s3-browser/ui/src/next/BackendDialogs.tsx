import { useId, useState } from 'react';
import { useSubmit } from './rowDialog';
import { useQueryClient } from '@tanstack/react-query';
import { createBackend, type BackendInfo, type CreateBackendRequest } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { CONFIG_NAME_HELP, serverConfigNameText } from '../configName';
import { StorageAskCancelled } from '../confirmBroker';
import { failureText } from './errorText';
import { qk } from '../queries/keys';
import { ABSOLUTE_PATH_ERROR, isAbsolutePath } from '../utils';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow, RadioRows, SwitchRow } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { backendNameError, connectionErrors, CONNECTION_MERGE, connectionRowOf, entryConnection, type BackendEntry, type S3Connection } from './backendsView';
import { Callout, DialogStatus, MergeParts, Note } from './DialogParts';
import { useEditTicks } from './rowTicks';
import type { EditBase, Tick } from './settingWrite';

type ConnField = keyof S3Connection;
type Shown = (k: ConnField, error: string | undefined) => string | undefined;

/** A group caption: the first error the user may see, else the help text. */
function caption(error: string | undefined, help: string | undefined) {
  return error ? <StatusText tone="bad">{error}</StatusText> : help;
}

/** The S3 rows that are valid only together: the connection, then the keys. */
function S3Rows({ value, onChange, errors, shown, touch, secretHelp, secretRequired, autoFocus }: {
  value: S3Connection;
  onChange: (next: S3Connection) => void;
  errors: Partial<Record<ConnField, string>>;
  shown: Shown;
  touch: (k: ConnField) => void;
  secretHelp: string;
  secretRequired: boolean;
  autoFocus?: boolean;
}) {
  const set = <K extends ConnField>(k: K) => (v: S3Connection[K]) => {
    onChange({ ...value, [k]: v });
    touch(k);
  };
  const err = (k: ConnField) => shown(k, errors[k]);
  return (
    <>
      <BoxedGroup title="Connection">
        <EntryRow label="Endpoint" help={caption(err('endpoint'), 'An empty endpoint is Amazon S3')} mono autoFocus={autoFocus} placeholder="https://s3.example.com" value={value.endpoint} onChange={set('endpoint')} onBlur={() => touch('endpoint')} isInvalid={Boolean(err('endpoint'))} />
        <EntryRow label="Region" help={caption(err('region'), undefined)} mono isRequired placeholder="us-east-1" value={value.region} onChange={set('region')} onBlur={() => touch('region')} isInvalid={Boolean(err('region'))} />
        <SwitchRow title="Path-Style URLs" subtitle="On for MinIO, Ceph and Hetzner; off for Amazon S3" isSelected={value.forcePathStyle} onChange={set('forcePathStyle')} />
      </BoxedGroup>
      <BoxedGroup title="Credentials">
        <EntryRow label="Access Key ID" help={caption(err('accessKeyId'), undefined)} mono isRequired placeholder="AKIAIOSFODNN7EXAMPLE" value={value.accessKeyId} onChange={set('accessKeyId')} onBlur={() => touch('accessKeyId')} isInvalid={Boolean(err('accessKeyId'))} />
        <EntryRow
          label="Secret Access Key"
          help={caption(err('secretAccessKey'), secretHelp)}
          mono
          isRequired={secretRequired}
          password={{ showLabel: 'Show Secret Key', hideLabel: 'Hide Secret Key' }}
          value={value.secretAccessKey}
          onChange={set('secretAccessKey')}
          onBlur={() => touch('secretAccessKey')}
          isInvalid={Boolean(err('secretAccessKey'))}
        />
      </BoxedGroup>
    </>
  );
}

/**
 * Edit Connection: endpoint, region and keys change together, in one
 * storage-section write. The server probes the new connection before it
 * commits, and refuses a connection that fails (nothing changes then).
 */
export function EditConnectionDialog({ edit, save, reread, onCancel, onSessionExpired }: {
  /** The backend's entry in the storage section: the read it opened with and the latest read. */
  edit: EditBase<BackendEntry, unknown>;
  save: (draft: BackendEntry, ticks: readonly Tick[]) => Promise<void>;
  reread: (draft: BackendEntry) => Promise<string | null>;
  onCancel: () => void;
  onSessionExpired: () => void;
}) {
  const name = edit.origin.row.name;
  const [conn, setConn] = useState(() => entryConnection(edit.from));
  const { touch, shown } = useTouched<ConnField>();
  const run = useSubmit();
  const busy = run.busy;
  const [error, setError] = useState<string | null>(null);
  const storedKeyId = String((edit.base ?? edit.origin).row.access_key_id ?? '');
  const errors = connectionErrors(conn, storedKeyId);
  const valid = Object.keys(errors).length === 0;
  const draft = connectionRowOf(conn, edit.from);
  // After a rebase: the form shows the entry that the save writes; a typed secret stays.
  const ticks = useEditTicks(edit, draft, CONNECTION_MERGE, (row) => setConn((c) => ({ ...entryConnection(row), secretAccessKey: c.secretAccessKey })));

  const submit = async () => {
    if (!valid) return;
    setError(null);
    await run.submit(
      () => save(draft, ticks.ticks),
      (e) => (isSessionExpired(e) ? onSessionExpired() : setError(failureText(e, 'The proxy did not save the connection'))),
    );
  };

  return (
    <ActionDialog
      title={`Edit Connection of ${name}`}
      onEscape={onCancel}
      cancel={{ label: 'Cancel', onPress: onCancel }}
      action={{ label: 'Save', onPress: () => void submit(), isDisabled: !valid || ticks.waits, isPending: busy }}
    >
      <Note>The proxy tests the new connection and saves it only when the test passes</Note>
      <S3Rows
        value={conn}
        onChange={(next) => {
          setConn(next);
          setError(null);
        }}
        errors={errors}
        shown={shown}
        touch={touch}
        autoFocus
        secretRequired={conn.accessKeyId.trim() !== storedKeyId}
        secretHelp="Empty keeps the stored secret of this access key ID"
      />
      <MergeParts ticks={ticks} reread={() => reread(draft)} onText={setError} />
      <DialogStatus busy={busy} busyText="Testing the connection…" error={error} />
    </ActionDialog>
  );
}

type Kind = 'filesystem' | 's3';
type AddField = 'name' | 'path' | ConnField;

const KIND_CHOICES = [
  { value: 'filesystem', label: 'Local filesystem', subtitle: 'A directory on the proxy host' },
  { value: 's3', label: 'S3-compatible', subtitle: 'Amazon S3, MinIO, Ceph, Hetzner and others' },
] as const;

/** Add Backend: a new filesystem or S3 backend in one create request. */
export function AddBackendDialog({ existing, currentDefault, onCancel, onAdded, onSessionExpired }: {
  existing: string[];
  currentDefault: BackendInfo | undefined;
  onCancel: () => void;
  onAdded: (name: string) => void;
  onSessionExpired: () => void;
}) {
  const qc = useQueryClient();
  const nameNote = useId();
  const pathNote = useId();
  const [name, setName] = useState('');
  const [kind, setKind] = useState<Kind>('filesystem');
  const [path, setPath] = useState('');
  const [conn, setConn] = useState<S3Connection>({ endpoint: '', region: 'us-east-1', forcePathStyle: true, accessKeyId: '', secretAccessKey: '' });
  const [makeDefault, setMakeDefault] = useState(false);
  const { touch, shown } = useTouched<AddField>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The server refused the name: its sentence stands at the name field until the name changes.
  const [refusedName, setRefusedName] = useState<string | null>(null);

  const nameError = backendNameError(name, existing);
  const pathError = kind === 'filesystem' && !isAbsolutePath(path) ? (path.trim() ? ABSOLUTE_PATH_ERROR.replace(/\.$/, '') : 'Enter the data directory') : undefined;
  const s3Errors = kind === 's3' ? connectionErrors(conn, '') : {};
  if (kind === 's3' && !conn.secretAccessKey) s3Errors.secretAccessKey = 'Enter the secret access key';
  const valid = !nameError && !pathError && Object.keys(s3Errors).length === 0;
  // A new backend starts plaintext: as the default it changes where unrouted buckets write.
  const downgrade = makeDefault && currentDefault !== undefined && currentDefault.encryption.mode !== 'none';
  const edited = <T,>(set: (v: T) => void, field: AddField) => (v: T) => {
    set(v);
    touch(field);
    if (field === 'name') setRefusedName(null);
    setError(null);
  };
  const refused = (text: string) => {
    const nameText = serverConfigNameText('backend', text);
    if (nameText) setRefusedName(nameText.replace(/\.$/, ''));
    else setError(text);
  };

  const add = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    const req: CreateBackendRequest = { name, type: kind, set_default: makeDefault };
    if (kind === 'filesystem') req.path = path.trim();
    else {
      req.endpoint = conn.endpoint.trim() || undefined;
      req.region = conn.region.trim();
      req.force_path_style = conn.forcePathStyle;
      req.access_key_id = conn.accessKeyId.trim();
      req.secret_access_key = conn.secretAccessKey;
    }
    try {
      const res = await createBackend(req, downgrade ? { routeDefault: true } : undefined);
      if (!res.success) {
        refused(failureText(res.error ?? '', 'The proxy did not add the backend'));
        return;
      }
      await Promise.all([qc.invalidateQueries({ queryKey: qk.backends.list() }), qc.invalidateQueries({ queryKey: qk.config() })]);
      onAdded(req.name);
    } catch (e) {
      if (e instanceof StorageAskCancelled) return;
      if (isSessionExpired(e)) onSessionExpired();
      else refused(failureText(e, 'The proxy did not add the backend'));
    } finally {
      setBusy(false);
    }
  };

  const nameShown = shown('name', nameError) ?? refusedName ?? undefined;
  const pathShown = shown('path', pathError);
  return (
    <ActionDialog
      title="Add Backend"
      onEscape={onCancel}
      cancel={{ label: 'Cancel', onPress: onCancel }}
      action={{ label: 'Add Backend', onPress: () => void add(), isDisabled: !valid, isPending: busy }}
    >
      <BoxedGroup captionId={nameNote} caption={caption(nameShown, CONFIG_NAME_HELP.replace(/\.$/, ''))}>
        <EntryRow label="Name" mono autoFocus isRequired placeholder="hetzner" value={name} onChange={edited(setName, 'name')} onBlur={() => touch('name')} describedBy={nameNote} isInvalid={Boolean(nameShown)} />
      </BoxedGroup>
      <section className="kit-group">
        <h3 className="kit-group__title">Type</h3>
        <RadioRows label="Type" value={kind} onChange={(k) => {
          setKind(k);
          setError(null);
        }} options={[...KIND_CHOICES]} />
      </section>
      {kind === 'filesystem' ? (
        <BoxedGroup captionId={pathNote} caption={caption(pathShown, 'An absolute path on the proxy host')}>
          <EntryRow
            label="Data Directory"
            mono
            isRequired
            placeholder="/var/lib/deltaglider/data"
            value={path}
            onChange={edited(setPath, 'path')}
            onBlur={() => touch('path')}
            describedBy={pathNote}
            isInvalid={Boolean(pathShown)}
          />
        </BoxedGroup>
      ) : (
        <S3Rows
          value={conn}
          onChange={(next) => {
            setConn(next);
            setError(null);
          }}
          errors={s3Errors}
          shown={shown}
          touch={touch}
          secretRequired
          secretHelp="The proxy tests the connection before it adds the backend"
        />
      )}
      <BoxedGroup title="Routing">
        <SwitchRow title="Default Backend" subtitle="New buckets are created here" isSelected={makeDefault} onChange={setMakeDefault} />
      </BoxedGroup>
      {downgrade && (
        <Callout>{`The default backend ${currentDefault.name} encrypts. This backend starts without encryption, so new writes to buckets without a backend of their own are stored as plaintext`}</Callout>
      )}
      <DialogStatus busy={busy} busyText="Adding the backend…" error={error} />
    </ActionDialog>
  );
}
