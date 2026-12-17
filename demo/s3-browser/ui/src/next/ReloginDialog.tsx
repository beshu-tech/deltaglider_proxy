import '../kit/kit.css';
import './next.css';
import { useEffect, useRef } from 'react';
import { RELOGIN_TEXT, useRelogin } from '../hooks/useRelogin';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow } from '../kit/BoxedList';
import { DialogStatus } from './DialogParts';

const PASSWORD = { showLabel: 'Show the password', hideLabel: 'Hide the password', current: true };
const SECRET = { showLabel: 'Show the secret access key', hideLabel: 'Hide the secret access key', current: true };

/** "Your session expired": sign in again without leaving the page; the step that got the 401 runs again. */
export default function ReloginDialog() {
  const r = useRelogin();
  const { form } = r;
  const fields = useRef<HTMLDivElement>(null);
  // R3-24: over another dialog the first field gets focus after that dialog gave it up, not before (the frame took it).
  useEffect(() => {
    if (!r.open) return;
    const id = window.setTimeout(() => fields.current?.querySelector('input')?.focus(), 50);
    return () => window.clearTimeout(id);
  }, [r.open, r.keys]);
  if (!r.open) return null;
  const filled = r.keys ? form.accessKey.trim() !== '' && form.secretKey !== '' : form.password !== '';
  return (
    <ActionDialog
      title="Session Expired"
      onEscape={r.cancel}
      escapeKeepsInput
      cancel={{ label: 'Cancel', onPress: r.cancel }}
      action={{ label: 'Sign In', onPress: () => void r.signIn(), isDisabled: !filled, isPending: r.busy }}
    >
      <p className="next-caption">{RELOGIN_TEXT.intro}</p>
      <div ref={fields}>
      <BoxedGroup>
        {r.keys ? (
          <>
            <EntryRow label="Access Key ID" value={form.accessKey} onChange={form.setAccessKey} mono autoFocus />
            <EntryRow label="Secret Access Key" value={form.secretKey} onChange={form.setSecretKey} mono password={SECRET} />
          </>
        ) : (
          <EntryRow label="Admin Password" value={form.password} onChange={form.setPassword} password={PASSWORD} autoFocus />
        )}
      </BoxedGroup>
      </div>
      <DialogStatus busy={r.busy} busyText="Signing in…" error={r.error?.text ?? null} />
    </ActionDialog>
  );
}
