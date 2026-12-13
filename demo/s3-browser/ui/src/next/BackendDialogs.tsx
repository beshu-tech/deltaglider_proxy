import { useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { createBackend, getSectionVersioned, type BackendInfo, type CreateBackendRequest } from '../adminApi';
import { applySection, persistFailureText } from '../applySection';
import { isSessionExpired } from '../errorHandling';
import { plainError } from '../plainError';
import { qk } from '../queries/keys';
import { ABSOLUTE_PATH_ERROR, isAbsolutePath } from '../utils';
import { Checkbox } from '../kit/Checkbox';
import { Dialog } from '../kit/Dialog';
import { RadioGroup, TextField } from '../kit/Field';
import { backendNameError, connectionErrors, connectionOf, connectionSectionBody, type S3Connection } from './backendsView';

/** The busy line and the error of a form dialog: one place each, announced. */
function FormStatus({ busy, busyText, error }: { busy: boolean; busyText: string; error: string | null }) {
  if (busy) return <p role="status">{busyText}</p>;
  return error ? <p className="kit-dialog__error" role="alert">{error}</p> : null;
}

/** The S3 fields that are valid only together. */
function S3Fields({ value, onChange, errors, secretHelp }: {
  value: S3Connection;
  onChange: (next: S3Connection) => void;
  errors: Partial<Record<keyof S3Connection, string>>;
  secretHelp?: string;
}) {
  const set = <K extends keyof S3Connection>(k: K) => (v: S3Connection[K]) => onChange({ ...value, [k]: v });
  return (
    <>
      <TextField label="Endpoint" mono type="url" value={value.endpoint} onChange={set('endpoint')} errorMessage={errors.endpoint} description="Empty for Amazon S3" />
      <TextField label="Region" mono value={value.region} onChange={set('region')} errorMessage={errors.region} />
      <Checkbox isSelected={value.forcePathStyle} onChange={set('forcePathStyle')}>
        Use path-style URLs
      </Checkbox>
      <p className="kit-field__help">On for MinIO, Ceph and Hetzner; off for Amazon S3</p>
      <TextField label="Access Key ID" mono value={value.accessKeyId} onChange={set('accessKeyId')} errorMessage={errors.accessKeyId} />
      <TextField
        label="Secret Access Key"
        mono
        type="password"
        autoComplete="new-password"
        value={value.secretAccessKey}
        onChange={set('secretAccessKey')}
        errorMessage={errors.secretAccessKey}
        description={secretHelp}
      />
    </>
  );
}

/**
 * Edit Connection: endpoint, region and keys change together, in one
 * storage-section write. The server probes the new connection before it
 * commits, and refuses a connection that fails (nothing changes then).
 */
export function EditConnectionDialog({ backend, onCancel, onSaved, onSessionExpired }: {
  backend: BackendInfo;
  onCancel: () => void;
  /** Called after the write, with a note when the config file was not written. */
  onSaved: (note: string | null) => void;
  onSessionExpired: () => void;
}) {
  const qc = useQueryClient();
  const [conn, setConn] = useState(() => connectionOf(backend));
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const errors = connectionErrors(conn, backend.access_key_id ?? '');

  const save = async () => {
    setTried(true);
    if (Object.keys(errors).length > 0) return;
    setBusy(true);
    setError(null);
    try {
      const { body: storage, version } = await getSectionVersioned<{ backends?: Array<Record<string, unknown>> }>('storage');
      const res = await applySection(qc, 'storage', connectionSectionBody(backend.name, storage, conn), version);
      if (!res.ok) {
        setError(plainError(res.error ?? '', 'The proxy did not save the connection').text);
        return;
      }
      await qc.invalidateQueries({ queryKey: qk.backends.list() });
      onSaved(persistFailureText(res));
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(plainError(e, 'The proxy did not save the connection').text);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      isOpen
      role="dialog"
      title={`Edit Connection of ${backend.name}`}
      actionLabel="Save Connection"
      isActionDisabled={busy}
      onCancel={onCancel}
      onAction={() => void save()}
    >
      <p>The proxy tests the new connection and saves it only when the test passes</p>
      <S3Fields value={conn} onChange={setConn} errors={tried ? errors : {}} secretHelp="Empty keeps the stored secret of this access key ID" />
      <FormStatus busy={busy} busyText="Testing the connection…" error={error} />
    </Dialog>
  );
}

type Kind = 'filesystem' | 's3';

/** Add Backend: a new filesystem or S3 backend in one create request. */
export function AddBackendDialog({ existing, currentDefault, onCancel, onAdded, onSessionExpired }: {
  existing: string[];
  currentDefault: BackendInfo | undefined;
  onCancel: () => void;
  onAdded: (name: string) => void;
  onSessionExpired: () => void;
}) {
  const qc = useQueryClient();
  const [name, setName] = useState('');
  const [kind, setKind] = useState<Kind>('filesystem');
  const [path, setPath] = useState('');
  const [conn, setConn] = useState<S3Connection>({ endpoint: '', region: 'us-east-1', forcePathStyle: true, accessKeyId: '', secretAccessKey: '' });
  const [makeDefault, setMakeDefault] = useState(false);
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const nameError = backendNameError(name, existing);
  const pathError = kind === 'filesystem' && !isAbsolutePath(path) ? ABSOLUTE_PATH_ERROR.replace(/\.$/, '') : undefined;
  const s3Errors = kind === 's3' ? connectionErrors(conn, '') : {};
  if (kind === 's3' && !conn.secretAccessKey) s3Errors.secretAccessKey = 'Enter the secret access key';
  const valid = !nameError && !pathError && Object.keys(s3Errors).length === 0;
  // A new backend starts plaintext: as the default it changes where unrouted buckets write.
  const downgrade = makeDefault && currentDefault !== undefined && currentDefault.encryption.mode !== 'none';

  const add = async () => {
    setTried(true);
    if (!valid) return;
    setBusy(true);
    setError(null);
    const req: CreateBackendRequest = { name: name.trim(), type: kind, set_default: makeDefault };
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
        setError(plainError(res.error ?? '', 'The proxy did not add the backend').text);
        return;
      }
      await Promise.all([qc.invalidateQueries({ queryKey: qk.backends.list() }), qc.invalidateQueries({ queryKey: qk.config() })]);
      onAdded(req.name);
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(plainError(e, 'The proxy did not add the backend').text);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog isOpen role="dialog" title="Add Backend" actionLabel="Add Backend" isActionDisabled={busy} onCancel={onCancel} onAction={() => void add()}>
      <TextField label="Name" mono autoFocus value={name} onChange={setName} errorMessage={tried ? nameError : undefined} />
      <RadioGroup
        label="Type"
        value={kind}
        onChange={setKind}
        options={[
          { value: 'filesystem', label: 'Local filesystem' },
          { value: 's3', label: 'S3-compatible' },
        ]}
      />
      {kind === 'filesystem' ? (
        <TextField
          label="Data Directory"
          mono
          value={path}
          onChange={setPath}
          placeholder="/var/lib/deltaglider/data"
          errorMessage={tried || path.trim() ? pathError : undefined}
          description="An absolute path on the proxy host"
        />
      ) : (
        <S3Fields value={conn} onChange={setConn} errors={tried ? s3Errors : {}} />
      )}
      <Checkbox isSelected={makeDefault} onChange={setMakeDefault}>
        Make it the default backend
      </Checkbox>
      {downgrade && (
        <p>{`The default backend ${currentDefault.name} encrypts. This backend starts without encryption, so new writes to buckets without a backend of their own are stored as plaintext`}</p>
      )}
      {kind === 's3' && <p>The proxy tests the connection before it adds the backend</p>}
      <FormStatus busy={busy} busyText="Adding the backend…" error={error} />
    </Dialog>
  );
}
