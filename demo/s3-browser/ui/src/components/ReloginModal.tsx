import { useEffect, useRef, useState } from 'react';
import { Input, Modal, Typography } from 'antd';
import { adminLogin, loginAs, whoami } from '../adminApi';
import type { WhoamiResponse } from '../adminApi';
import { getCredentials, setCredentials } from '../s3client';
import { signInChoices } from '../signInChoices';
import { plainError, type PlainError } from '../plainError';
import PlainErrorAlert from './PlainErrorAlert';
import MaskedSecretInput from './MaskedSecretInput';
import { registerReloginHandler, type ReloginAnswer } from '../sessionRelogin';

type Mode = WhoamiResponse['mode'];

/**
 * The "sign in again" prompt for an admin session that expired mid-edit
 * (see sessionRelogin.ts). The page, and every unsaved edit on it, stays
 * where it is; the request that got the 401 runs again after the sign-in.
 */
export default function ReloginModal() {
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<Mode>('bootstrap');
  const [password, setPassword] = useState('');
  const [accessKey, setAccessKey] = useState('');
  const [secretKey, setSecretKey] = useState('');
  const [error, setError] = useState<PlainError | null>(null);
  const [busy, setBusy] = useState(false);
  const resolveRef = useRef<((answer: ReloginAnswer) => void) | null>(null);

  useEffect(() => {
    const unregister = registerReloginHandler(
      () =>
        new Promise<ReloginAnswer>((resolve) => {
          resolveRef.current = resolve;
          setError(null);
          setPassword('');
          setSecretKey('');
          setOpen(true);
          void whoami().then((info) => setMode(info.mode));
        }),
    );
    return () => {
      unregister();
      // Unmounted mid-prompt (the admin left the page): answer, never hang.
      resolveRef.current?.(false);
      resolveRef.current = null;
    };
  }, []);

  const finish = (answer: ReloginAnswer) => {
    setOpen(false);
    resolveRef.current?.(answer);
    resolveRef.current = null;
  };

  const signIn = async () => {
    setBusy(true);
    setError(null);
    try {
      const keys = signInChoices(mode).primary === 'keys';
      const result = keys ? await loginAs(accessKey.trim(), secretKey) : await adminLogin(password);
      if (!result.ok) {
        setError(plainError(result.error ?? '', 'Sign-in failed. Check the credentials and try again.'));
        return;
      }
      // Another user empties what the first one read; the new session also needs the keys.
      const before = getCredentials().accessKeyId;
      if (keys) await setCredentials(accessKey.trim(), secretKey);
      finish(keys && before !== accessKey.trim() ? 'other-user' : true);
    } catch (e) {
      setError(plainError(e, 'Sign-in failed. Check the credentials and try again.'));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      title="Your session expired"
      okText="Sign in"
      cancelText="Cancel"
      onOk={() => void signIn()}
      onCancel={() => finish(false)}
      confirmLoading={busy}
      mask={{ closable: false }}
      destroyOnHidden
    >
      <Typography.Paragraph type="secondary" style={{ fontSize: 13 }}>
        Sign in again to continue. Your unsaved changes stay on the page, and the step you started runs again. If another user signs in, that step does not run.
      </Typography.Paragraph>
      <form onSubmit={(e) => { e.preventDefault(); void signIn(); }}>
        {signInChoices(mode).primary === 'keys' ? (
          <>
            <label htmlFor="relogin-ak" style={{ display: 'block', fontSize: 12, marginBottom: 4 }}>Access key ID</label>
            <Input id="relogin-ak" value={accessKey} onChange={(e) => setAccessKey(e.target.value)} autoComplete="username" style={{ marginBottom: 12 }} />
            <label htmlFor="relogin-sk" style={{ display: 'block', fontSize: 12, marginBottom: 4 }}>Secret access key</label>
            <MaskedSecretInput mode="new" placeholder="" id="relogin-sk" value={secretKey} onChange={setSecretKey} autoComplete="current-password" />
          </>
        ) : (
          <>
            <label htmlFor="relogin-pw" style={{ display: 'block', fontSize: 12, marginBottom: 4 }}>Admin password</label>
            <MaskedSecretInput mode="new" placeholder="" id="relogin-pw" value={password} onChange={setPassword} autoComplete="current-password" autoFocus />
          </>
        )}
        {/* Enter submits the form. */}
        <button type="submit" hidden aria-hidden="true" tabIndex={-1} />
      </form>
      {error && <PlainErrorAlert error={error} style={{ marginTop: 12 }} />}
    </Modal>
  );
}
