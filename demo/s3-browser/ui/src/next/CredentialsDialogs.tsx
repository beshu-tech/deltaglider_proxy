import { useEffect, useId, useState, type ReactNode } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { changeAdminPassword, ConfigConflictError, getSectionVersioned, validateSection, whoami, type IamMode, type SectionApplyResponse } from '../adminApi';
import { applySection } from '../applySection';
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
import { answerNotes, type WriteAnswer } from './settingWrite';
import { fieldSentence } from './usersView';

const CONFLICT = 'The access settings changed in another tab or by another admin. Nothing is applied. Press Continue to check the change against the new version';

interface Staged {
  plan: SectionApplyResponse;
  version: string | null;
  patch: Record<string, unknown>;
}

/**
 * One access-section change in two steps: the form, then the server's dry
 * run with the exact effect and the verb. The write sends the version that
 * the dry run read (If-Match), so a change made elsewhere in between is refused.
 */
function AccessChangeDialog({ title, verb, destructive, patch, effect, onClose, onDone, onSessionExpired, children }: {
  title: string;
  verb: string;
  /** Red, and Enter does not run it. */
  destructive?: boolean;
  /** Null: nothing to send yet (the form is not valid, or nothing changes). */
  patch: Record<string, unknown> | null;
  effect: string;
  onClose: () => void;
  onDone: (answer: WriteAnswer) => void;
  onSessionExpired: () => void;
  children: ReactNode;
}) {
  const qc = useQueryClient();
  const effectId = useId();
  const [staged, setStaged] = useState<Staged | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fail = (e: unknown, fallback: string) => {
    if (isSessionExpired(e)) onSessionExpired();
    else if (e instanceof ConfigConflictError) {
      setStaged(null);
      setError(CONFLICT);
    } else setError(fieldSentence(failureText(e, fallback)));
  };
  const check = async () => {
    if (!patch || busy) return;
    setBusy(true);
    setError(null);
    try {
      const { version } = await getSectionVersioned('access');
      const plan = await validateSection('access', patch);
      if (plan.ok) setStaged({ plan, version, patch });
      else setError(fieldSentence(failureText(plan.error ?? '', 'The proxy refused the change')));
    } catch (e) {
      fail(e, 'The proxy did not check the change');
    } finally {
      setBusy(false);
    }
  };
  const apply = async () => {
    if (!staged || busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await applySection(qc, 'access', staged.patch, staged.version);
      if (!res.ok) setError(fieldSentence(failureText(res.error ?? '', 'The proxy refused the change')));
      else {
        onDone(res);
        return;
      }
    } catch (e) {
      fail(e, 'The proxy did not apply the change');
    }
    setBusy(false);
  };
  const back = () => {
    setStaged(null);
    setError(null);
  };
  return (
    <ActionDialog
      title={title}
      onEscape={staged && !busy ? back : onClose}
      describedBy={staged ? effectId : undefined}
      cancel={staged ? { label: 'Back', onPress: back } : { label: 'Cancel', onPress: onClose }}
      action={
        staged
          ? { label: verb, onPress: () => void apply(), isDisabled: false, isPending: busy, variant: destructive ? 'destructive' : 'suggested' }
          : { label: 'Continue', onPress: () => void check(), isDisabled: patch === null, isPending: busy }
      }
    >
      {staged ? (
        <>
          <Callout id={effectId}>{effect}</Callout>
          {answerNotes(staged.plan).map((n) => (
            <p key={n} className="next-dialog-note">{n}</p>
          ))}
        </>
      ) : (
        children
      )}
      <DialogStatus busy={busy} busyText={staged ? 'Applying the change…' : 'Checking the change…'} error={error} />
    </ActionDialog>
  );
}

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
    <AccessChangeDialog
      title="Change IAM Mode"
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
    </AccessChangeDialog>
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
    <AccessChangeDialog
      title="Change Authentication Mode"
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
    </AccessChangeDialog>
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
    <AccessChangeDialog
      title={running ? 'Change Bootstrap Credentials' : 'Set Bootstrap Credentials'}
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
        <EntryRow label="Access Key ID" mono autoFocus isRequired value={form.accessKeyId} onChange={set('accessKeyId')} onBlur={() => touch('accessKeyId')} describedBy={note} isInvalid={Boolean(shown('accessKeyId', errors.accessKeyId))} />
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
    </AccessChangeDialog>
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
