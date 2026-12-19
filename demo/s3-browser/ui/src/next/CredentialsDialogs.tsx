import { useEffect, useId, useState } from 'react';
import { changeAdminPassword, whoami, type IamMode } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow, RadioRows } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import {
  AUTH_MODE_OPTIONS,
  authModeEffect,
  authModePatch,
  bootstrapEffect,
  bootstrapErrors,
  bootstrapPatch,
  iamModeEffect,
  iamModeOptions,
  iamModePatch,
  passwordEffect,
  passwordErrors,
  type AccessFacts,
  type AuthMode,
  type BootstrapForm,
  type S3Facts,
  type SignedInAs,
} from './credentialsView';
import { Callout, DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import { SectionChangeDialog } from './SectionChangeDialog';
import type { WriteAnswer } from './settingWrite';
import { fieldSentence } from './usersView';

/** Whether this session is the admin password or a user; null until the answer (or on a failure). Not cached. */
function useSignedInAs(): SignedInAs {
  const [me, setMe] = useState<SignedInAs>(null);
  useEffect(() => {
    const ctl = new AbortController();
    whoami(ctl.signal).then(
      (w) => {
        if (w.auth_method === 'bootstrap' || w.auth_method === 'open') setMe({ kind: 'admin' });
        else if (w.auth_method && w.user) setMe({ kind: 'user', name: w.user.name });
      },
      () => undefined,
    );
    return () => ctl.abort();
  }, []);
  return me;
}

/** Change IAM Mode: GUI-managed or declarative (YAML). */
export function IamModeDialog({ facts, onClose, onDone, onSessionExpired }: {
  facts: AccessFacts;
  onClose: () => void;
  onDone: (answer: WriteAnswer, mode: IamMode) => void;
  onSessionExpired: () => void;
}) {
  const [mode, setMode] = useState<IamMode>(facts.iamMode);
  const me = useSignedInAs();
  const declarative = mode === 'declarative';
  return (
    <SectionChangeDialog
      section="access"
      title="Change IAM Mode"
      target={{ kind: 'Setting', name: 'IAM mode' }}
      verb={declarative ? 'Switch to Declarative' : 'Switch to GUI-Managed'}
      destructive={declarative}
      patch={mode === facts.iamMode ? null : iamModePatch(mode)}
      effect={iamModeEffect(mode, me)}
      onClose={onClose}
      onDone={(answer) => onDone(answer, mode)}
      onSessionExpired={onSessionExpired}
    >
      <section className="kit-group">
        <RadioRows label="IAM Mode" value={mode} onChange={setMode} options={iamModeOptions(facts.declaresIam, facts.iamMode)} autoFocus />
        <p className="kit-group__caption">Where users, groups, providers and mapping rules are managed</p>
      </section>
    </SectionChangeDialog>
  );
}

/** Change Authentication Mode: auto-detect or open access. */
export function AuthModeDialog({ current, s3, onClose, onDone, onSessionExpired }: {
  current: AuthMode;
  s3: S3Facts;
  onClose: () => void;
  onDone: (answer: WriteAnswer, mode: AuthMode) => void;
  onSessionExpired: () => void;
}) {
  const [mode, setMode] = useState<AuthMode>(current);
  const open = mode === 'none';
  return (
    <SectionChangeDialog
      section="access"
      title="Change Authentication Mode"
      target={{ kind: 'Setting', name: 'Authentication mode' }}
      verb={open ? 'Turn On Open Access' : 'Use Auto-Detect'}
      destructive={open}
      patch={mode === current ? null : authModePatch(mode)}
      effect={authModeEffect(mode, s3)}
      onClose={onClose}
      onDone={(answer) => onDone(answer, mode)}
      onSessionExpired={onSessionExpired}
    >
      <section className="kit-group">
        <RadioRows label="Authentication Mode" value={mode} onChange={setMode} options={AUTH_MODE_OPTIONS} autoFocus />
        <p className="kit-group__caption">Whether S3 clients must sign their requests</p>
      </section>
    </SectionChangeDialog>
  );
}

/** Set or change the bootstrap SigV4 pair. An empty secret keeps the stored one for the same key ID. */
export function BootstrapCredentialsDialog({ s3, onClose, onDone, onSessionExpired }: {
  s3: S3Facts;
  onClose: () => void;
  onDone: (answer: WriteAnswer) => void;
  onSessionExpired: () => void;
}) {
  const note = useId();
  const running = s3.pair;
  const [form, setForm] = useState<BootstrapForm>({ accessKeyId: running ?? '', secret: '' });
  const { touch, shown } = useTouched<keyof BootstrapForm>();
  const errors = bootstrapErrors(form, running);
  const valid = Object.keys(errors).length === 0;
  const set = (k: keyof BootstrapForm) => (value: string) => {
    setForm((f) => ({ ...f, [k]: value }));
    touch(k);
  };
  const shownError = shown('accessKeyId', errors.accessKeyId) ?? shown('secret', errors.secret);
  const sameKey = running !== null && form.accessKeyId.trim() === running;
  return (
    <SectionChangeDialog
      section="access"
      title={running ? 'Change Bootstrap Credentials' : 'Set Bootstrap Credentials'}
      target={{ kind: 'Setting', name: 'Bootstrap credentials' }}
      verb="Save Credentials"
      destructive={running !== null}
      patch={valid ? bootstrapPatch(form, running) : null}
      effect={bootstrapEffect(form, s3)}
      onClose={onClose}
      onDone={onDone}
      onSessionExpired={onSessionExpired}
    >
      <BoxedGroup
        captionId={note}
        caption={shownError ? <StatusText tone="bad">{shownError}</StatusText> : sameKey ? 'The stored secret is never shown. Leave it empty to keep it, or enter a new one' : 'S3 clients sign their requests with this pair'}
      >
        <EntryRow label="Access Key ID" mono autoFocus isRequired placeholder="AKIAIOSFODNN7EXAMPLE" value={form.accessKeyId} onChange={set('accessKeyId')} onBlur={() => touch('accessKeyId')} describedBy={note} isInvalid={Boolean(shown('accessKeyId', errors.accessKeyId))} />
        <EntryRow
          label="Secret Access Key"
          mono
          password={{ showLabel: 'Show Secret Access Key', hideLabel: 'Hide Secret Access Key' }}
          value={form.secret}
          onChange={set('secret')}
          onBlur={() => touch('secret')}
          placeholder={sameKey ? 'Unchanged' : undefined}
          describedBy={note}
          isInvalid={Boolean(shown('secret', errors.secret))}
        />
      </BoxedGroup>
    </SectionChangeDialog>
  );
}

/** Change Admin Password: the current one proves the caller; the other password sessions end, this one stays. */
export function AdminPasswordDialog({ multiInstance, onClose, onDone, onSessionExpired }: { multiInstance: boolean; onClose: () => void; onDone: () => void; onSessionExpired: () => void }) {
  const note = useId();
  const effectId = useId();
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const { touch, shown } = useTouched<'current' | 'next'>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const errors = passwordErrors(current, next);
  const valid = Object.keys(errors).length === 0;
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await changeAdminPassword(current, next);
      if (res.ok) {
        onDone();
        return;
      }
      setError(fieldSentence(failureText(res.error ?? '', 'The proxy refused the password change')));
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(fieldSentence(failureText(e, 'The proxy did not change the password')));
    }
    setBusy(false);
  };
  const shownError = shown('current', errors.current) ?? shown('next', errors.next);
  return (
    <ActionDialog
      title="Change Admin Password"
      onEscape={onClose}
      describedBy={effectId}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Change Password', onPress: () => void submit(), isDisabled: !valid, isPending: busy }}
    >
      <BoxedGroup captionId={note} caption={shownError ? <StatusText tone="bad">{shownError}</StatusText> : '12 to 128 characters'}>
        <EntryRow
          label="Current Password"
          autoFocus
          isRequired
          password={{ showLabel: 'Show Current Password', hideLabel: 'Hide Current Password', current: true }}
          value={current}
          onChange={(v) => {
            setCurrent(v);
            touch('current');
            setError(null);
          }}
          onBlur={() => touch('current')}
          describedBy={note}
          isInvalid={Boolean(shown('current', errors.current))}
        />
        <EntryRow
          label="New Password"
          isRequired
          password={{ showLabel: 'Show New Password', hideLabel: 'Hide New Password' }}
          value={next}
          onChange={(v) => {
            setNext(v);
            touch('next');
            setError(null);
          }}
          onBlur={() => touch('next')}
          describedBy={note}
          isInvalid={Boolean(shown('next', errors.next))}
        />
      </BoxedGroup>
      <Callout id={effectId}>{passwordEffect(multiInstance)}</Callout>
      <DialogStatus busy={busy} busyText="Changing the password…" error={error} />
    </ActionDialog>
  );
}
